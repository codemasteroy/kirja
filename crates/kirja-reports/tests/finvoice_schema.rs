//! Finvoice files against the rules of the official schema `Finvoice3.0.xsd`: element order,
//! lengths, required elements and value formats. The schema has no licence that would allow a copy
//! here, so `SCHEMA` repeats the part that kirja writes.
//!
//! To validate the same files with the real schema:
//! `KIRJA_FINVOICE_SAMPLES=<dir> cargo test -p kirja-reports --test finvoice_schema`, then
//! `xmllint --noout --schema Finvoice3.0.xsd <dir>/*.xml`.

use chrono::NaiveDate;
use kirja_core::{
    ContactInput, Invoice, InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLanguage,
    InvoiceLineInput, OrganizationBillingUpdate, ReferenceFormat, TemplateKind,
};
use kirja_reports::{generate_invoice_finvoice_xml, FinvoiceMissing, ReportError};
use kirja_storage::{InitLedgerParams, LedgerStore};
use quick_xml::events::Event;
use rust_decimal::Decimal;

/// One element per line, indented under its parent, in the order of the schema: how many times it
/// may occur, name, and for a value its type. `text` and `token` (letters and digits) have a
/// minimum and maximum length, `amount` a maximum number of decimals.
const SCHEMA: &str = "
1..1 Finvoice
 0..1 MessageTransmissionDetails
  1..1 MessageSenderDetails
   1..1 FromIdentifier text 2 35
   1..1 FromIntermediator text 2 35
  1..1 MessageReceiverDetails
   1..1 ToIdentifier text 2 35
   1..1 ToIntermediator text 2 35
  1..1 MessageDetails
   1..1 MessageIdentifier text 2 48
   1..1 MessageTimeStamp text 19 25
   0..1 ImplementationCode text 0 4
 1..1 SellerPartyDetails
  0..1 SellerPartyIdentifier text 0 35
  1..n SellerOrganisationName text 2 70
  0..1 SellerOrganisationTaxCode text 0 35
  0..1 SellerPostalAddressDetails
   1..3 SellerStreetName text 2 35
   1..1 SellerTownName text 2 35
   1..1 SellerPostCodeIdentifier text 2 35
   0..1 CountryCode token 2 2
   0..1 CountryName text 0 35
 0..1 SellerCommunicationDetails
  0..1 SellerPhoneNumberIdentifier text 0 35
  0..1 SellerEmailaddressIdentifier text 0 70
 0..1 SellerInformationDetails
  0..n SellerAccountDetails
   1..1 SellerAccountID token 2 35
   1..1 SellerBic token 8 11
 1..1 BuyerPartyDetails
  0..1 BuyerPartyIdentifier text 0 35
  1..n BuyerOrganisationName text 2 70
  0..1 BuyerOrganisationTaxCode text 0 35
  0..1 BuyerPostalAddressDetails
   1..3 BuyerStreetName text 2 35
   1..1 BuyerTownName text 2 35
   1..1 BuyerPostCodeIdentifier text 2 35
   0..1 CountryCode token 2 2
   0..1 CountryName text 0 35
 0..1 DeliveryDetails
  0..1 DeliveryDate date
 1..1 InvoiceDetails
  1..1 InvoiceTypeCode token 5 5
  1..1 InvoiceTypeText text 1 35
  1..1 OriginCode token 4 8
  1..1 InvoiceNumber text 1 20
  1..1 InvoiceDate date
  0..1 OriginalInvoiceNumber text 1 20
  0..1 OriginalInvoiceDate date
  0..1 SellerReferenceIdentifier text 0 70
  0..1 BuyerReferenceIdentifier text 0 70
  0..1 InvoiceTotalVatExcludedAmount amount 5
  0..1 InvoiceTotalVatAmount amount 5
  1..1 InvoiceTotalVatIncludedAmount amount 5
  0..n VatSpecificationDetails
   0..1 VatBaseAmount amount 5
   0..1 VatRatePercent percent
   0..1 VatCode token 1 3
   0..1 VatRateAmount amount 5
   0..3 VatFreeText text 0 70
  0..n InvoiceFreeText text 0 512
  0..n PaymentTermsDetails
   0..2 PaymentTermsFreeText text 0 70
   0..1 InvoiceDueDate date
   0..1 PaymentOverDueFineDetails
    0..3 PaymentOverDueFineFreeText text 0 70
    0..1 PaymentOverDueFinePercent percent
 1..n InvoiceRow
  0..1 ArticleName text 0 100
  0..n InvoicedQuantity text 0 14
  0..1 UnitPriceAmount amount 5
  0..1 RowPositionIdentifier text 0 35
  0..n RowFreeText text 0 512
  0..1 RowVatRatePercent percent
  0..1 RowVatCode token 1 3
  0..1 RowVatAmount amount 5
  0..1 RowVatExcludedAmount amount 5
  0..1 RowAmount amount 5
 1..1 EpiDetails
  1..1 EpiIdentificationDetails
   1..1 EpiDate date
   1..1 EpiReference token 0 35
  1..1 EpiPartyDetails
   1..1 EpiBfiPartyDetails
    0..1 EpiBfiIdentifier token 8 11
   1..1 EpiBeneficiaryPartyDetails
    0..1 EpiNameAddressDetails text 2 35
    1..1 EpiAccountID token 1 34
  1..1 EpiPaymentInstructionDetails
   0..1 EpiRemittanceInfoIdentifier token 2 25
   1..1 EpiInstructedAmount amount 2
   1..1 EpiCharge text 0 0
   1..1 EpiDateOptionDate date
";

struct Rule {
    name: &'static str,
    min: usize,
    max: usize,
    value: Vec<&'static str>,
    children: Vec<Rule>,
}

/// Rules from `lines` at this depth, with their children.
fn rules(lines: &mut std::iter::Peekable<std::str::Lines<'static>>, depth: usize) -> Vec<Rule> {
    let mut out = Vec::new();
    while let Some(line) = lines.next_if(|l| l.len() - l.trim_start().len() == depth) {
        let mut words = line.split_whitespace();
        let (min, max) = words.next().unwrap().split_once("..").unwrap();
        out.push(Rule {
            name: words.next().unwrap(),
            min: min.parse().unwrap(),
            max: max.parse().unwrap_or(usize::MAX),
            value: words.collect(),
            children: rules(lines, depth + 1),
        });
    }
    out
}

#[derive(Debug, Default)]
struct Element {
    name: String,
    text: String,
    children: Vec<Element>,
}

impl Element {
    fn parse(xml: &str) -> Self {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut stack = vec![Element::default()];
        let named = |name: &str| Element {
            name: name.into(),
            ..Default::default()
        };
        loop {
            match reader.read_event().expect("well-formed XML") {
                Event::Start(e) => stack.push(named(e.name().as_ref())),
                Event::Empty(e) => {
                    let child = named(e.name().as_ref());
                    stack.last_mut().unwrap().children.push(child);
                }
                Event::End(_) => {
                    let done = stack.pop().unwrap();
                    stack.last_mut().unwrap().children.push(done);
                }
                Event::Text(t) => {
                    stack.last_mut().unwrap().text += &t;
                }
                Event::GeneralRef(r) => {
                    let text = &mut stack.last_mut().unwrap().text;
                    text.push(match &*r {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => panic!("unexpected reference {other}"),
                    });
                }
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(stack.len(), 1);
        stack.pop().unwrap().children.pop().unwrap()
    }

    /// The texts of all elements with this name, in order.
    fn all(&self, name: &str) -> Vec<&str> {
        let own = (self.name == name).then_some(self.text.as_str());
        own.into_iter()
            .chain(self.children.iter().flat_map(|c| c.all(name)))
            .collect()
    }

    fn check(&self, rule: &Rule) {
        let (name, text) = (&self.name, self.text.as_str());
        let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
        let number = |n: usize| rule.value[n].parse::<usize>().unwrap();
        // Digits, and after a comma this many decimals.
        let decimal = |t: &str, whole_max: usize, min: usize, max: usize| {
            let (whole, decimals) = t.split_once(',').unwrap_or((t, "00"));
            (1..=whole_max).contains(&whole.len())
                && (min..=max).contains(&decimals.len())
                && digits(whole)
                && digits(decimals)
        };
        let ok = match rule.value.first() {
            None => {
                let mut rest = self.children.iter().peekable();
                for child in &rule.children {
                    let mut count = 0;
                    while let Some(e) = rest.next_if(|e| e.name == child.name) {
                        e.check(child);
                        count += 1;
                    }
                    assert!(
                        (child.min..=child.max).contains(&count),
                        "<{name}> has {count} <{}>",
                        child.name
                    );
                }
                if let Some(e) = rest.next() {
                    panic!("<{}> is unknown or misplaced in <{name}>", e.name);
                }
                true
            }
            Some(&"text") => (number(1)..=number(2)).contains(&text.chars().count()),
            Some(&"token") => {
                (number(1)..=number(2)).contains(&text.len())
                    && text.bytes().all(|b| b.is_ascii_alphanumeric())
            }
            Some(&"date") => text.len() == 8 && digits(text),
            Some(&"amount") => decimal(text.strip_prefix('-').unwrap_or(text), 15, 2, number(1)),
            Some(&"percent") => decimal(text, 3, 1, 3),
            Some(other) => panic!("unknown type {other}"),
        };
        assert!(ok, "<{name}> has an invalid value {text:?}");
    }
}

fn day(m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, m, d).unwrap()
}

fn line(description: &str, quantity: &str, price: &str, rate: &str) -> InvoiceLineInput {
    let dec = |s: &str| s.parse::<Decimal>().unwrap();
    InvoiceLineInput {
        description: description.into(),
        quantity: dec(quantity),
        unit: "kpl".into(),
        unit_price_net: dec(price),
        vat_code: (rate == "0").then(|| "ALV0".into()),
        vat_rate: dec(rate),
        account_code: "3000".into(),
    }
}

fn contact(name: &str) -> ContactInput {
    ContactInput {
        name: name.into(),
        business_id: None,
        street_address: None,
        postal_code: None,
        city: None,
        country: None,
        email: None,
        phone: None,
        reference_note: None,
        payment_terms_days: None,
        einvoice_address: Some("003712345678".into()),
        einvoice_operator: Some("003721291126".into()),
        vat_id: None,
    }
}

struct Ledger {
    store: LedgerStore,
    fy: String,
}

impl Ledger {
    /// Without billing details.
    fn empty() -> Self {
        let store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Koodipaja Oy".into(),
            business_id: Some("2345678-0".into()),
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: day(1, 1),
            fiscal_year_end: day(12, 31),
        })
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        Self { store, fy }
    }

    /// With only what a Finvoice file needs from the seller.
    fn new() -> Self {
        let mut ledger = Self::empty();
        ledger.add_seller_details();
        ledger
    }

    fn add_seller_details(&mut self) {
        self.seller(OrganizationBillingUpdate {
            street_address: Some("Esimerkkikatu 12 A".into()),
            postal_code: Some("00100".into()),
            city: Some("Helsinki".into()),
            iban: Some("FI21 1234 5600 0007 85".into()),
            einvoice_address: Some("0037 2345 6789".into()),
            einvoice_operator: Some("003721291126".into()),
            ..Default::default()
        });
    }

    fn seller(&mut self, update: OrganizationBillingUpdate) {
        self.store.update_organization(&update).unwrap();
    }

    /// Linked to the saved customer with the same name, if there is one.
    fn input(&self, buyer: &str, lines: Vec<InvoiceLineInput>) -> InvoiceInput {
        let contacts = self.store.list_contacts().unwrap();
        let linked = contacts.into_iter().find(|c| c.name == buyer);
        InvoiceInput {
            fiscal_year_id: self.fy.clone(),
            invoice_number: None,
            kind: InvoiceKind::Invoice,
            language: InvoiceLanguage::Fi,
            credits_invoice_id: None,
            contact_id: linked.map(|c| c.id),
            buyer_name: buyer.into(),
            buyer_business_id: None,
            buyer_vat_id: None,
            buyer_address: None,
            buyer_postal_code: None,
            buyer_city: None,
            buyer_country: None,
            buyer_email: None,
            issue_date: day(5, 1),
            due_date: day(5, 15),
            delivery_date: None,
            payment_terms_days: 14,
            late_interest_pct: None,
            our_reference: None,
            your_reference: None,
            reference_format: ReferenceFormat::Finnish,
            reference_number: None,
            receivable_account_code: "1701".into(),
            notes: None,
            lines,
        }
    }

    fn finalize(&mut self, id: &str) -> Invoice {
        kirja_reports::finalize_invoice_with_pdf(
            &mut self.store,
            id,
            InvoiceBookingMode::CommitVoucher,
        )
        .unwrap()
        .0
        .invoice
    }

    fn missing(&self, id: &str) -> FinvoiceMissing {
        match generate_invoice_finvoice_xml(&self.store, id) {
            Err(ReportError::FinvoiceMissing(missing)) => missing,
            other => panic!("expected missing details, got {other:?}"),
        }
    }

    /// Export, check against `SCHEMA`, and save for the real schema if asked to.
    fn export(&self, sample: &str, id: &str) -> Element {
        let xml = generate_invoice_finvoice_xml(&self.store, id).unwrap();
        if let Ok(dir) = std::env::var("KIRJA_FINVOICE_SAMPLES") {
            std::fs::write(format!("{dir}/{sample}.xml"), &xml).unwrap();
        }
        let root = Element::parse(&xml);
        let schema = rules(&mut SCHEMA.trim_start().lines().peekable(), 0);
        assert_eq!(root.name, schema[0].name);
        root.check(&schema[0]);
        root
    }
}

#[test]
fn minimal_and_full_invoices_in_every_language() {
    let mut l = Ledger::new();
    l.store.create_contact(&contact("Asiakas Oy")).unwrap();
    let id = l
        .store
        .create_invoice(&l.input("Asiakas Oy", vec![line("Työ", "1", "10", "25.5")]))
        .unwrap()
        .id;
    let xml = l.export("minimal", &id);
    assert_eq!(xml.all("FromIdentifier"), ["003723456789"]);
    assert_eq!(xml.all("ToIdentifier"), ["003712345678"]);
    assert_eq!(xml.all("ToIntermediator"), ["003721291126"]);
    assert_eq!(xml.all("EpiAccountID"), ["FI2112345600000785"]);
    // No address or bank code: the elements are left out instead of being empty.
    for name in ["ImplementationCode", "BuyerStreetName", "SellerBic"] {
        assert!(xml.all(name).is_empty(), "{name}");
    }

    l.seller(OrganizationBillingUpdate {
        bic: Some("ndeafihh".into()),
        email: Some("laskutus@koodipaja.fi".into()),
        phone: Some("+358 40 123 4567".into()),
        invoice_footer: Some("Kiitos!".into()),
        ..Default::default()
    });
    for (sample, language) in [
        ("full-fi", InvoiceLanguage::Fi),
        ("full-en", InvoiceLanguage::En),
        ("full-sv", InvoiceLanguage::Sv),
    ] {
        let lines = vec![
            line("Työ", "12.5", "95.12345", "25.5"),
            line("Kirja", "1", "20", "13.5"),
            line("Lehti", "1", "5", "10"),
            line("Vienti", "2", "7", "0"),
        ];
        let input = InvoiceInput {
            language,
            contact_id: None,
            buyer_business_id: Some("1234567-1".into()),
            buyer_vat_id: Some("FI12345671".into()),
            buyer_address: Some("Keskuskatu 5".into()),
            buyer_postal_code: Some("33100".into()),
            buyer_city: Some("Tampere".into()),
            buyer_country: Some("FI".into()),
            delivery_date: Some(day(4, 30)),
            late_interest_pct: Some("11,5 %".into()),
            our_reference: Some("Matti".into()),
            your_reference: Some("PO-42".into()),
            reference_format: ReferenceFormat::Rf,
            notes: Some("Ensimmäinen rivi\nToinen rivi".into()),
            ..l.input("Asiakas Oy", lines)
        };
        let id = l.store.create_invoice(&input).unwrap().id;
        let missing = l.missing(&id).buyer.unwrap();
        assert!(missing.contains("samalla Y-tunnuksella 1234567-1"));
        let saved = ContactInput {
            business_id: Some("1234567-1".into()),
            ..contact("Asiakas Oy")
        };
        let saved = l.store.create_contact(&saved).unwrap().id;
        let xml = l.export(sample, &id);
        l.store.delete_contact(&saved).unwrap();
        assert_eq!(xml.all("VatRatePercent").len(), 4);
        assert_eq!(xml.all("UnitPriceAmount")[0], "95,12345");
        assert_eq!(xml.all("PaymentOverDueFinePercent"), ["11,5"]);
        assert_eq!(xml.all("EpiBfiIdentifier"), ["NDEAFIHH"]);
        assert_eq!(
            xml.all("SellerEmailaddressIdentifier"),
            ["laskutus@koodipaja.fi"]
        );
        assert_eq!(
            xml.all("InvoiceFreeText"),
            ["Ensimmäinen rivi\nToinen rivi", "Kiitos!"]
        );
    }
}

#[test]
fn foreign_buyer_needs_the_bank_code() {
    let mut l = Ledger::new();
    let german = ContactInput {
        country: Some("DE".into()),
        ..contact("Kunde GmbH")
    };
    l.store.create_contact(&german).unwrap();
    let mut work = line("Beratung", "1", "500", "0");
    work.account_code = "3300".into();
    let input = InvoiceInput {
        buyer_vat_id: Some("DE123456789".into()),
        buyer_country: Some("DE".into()),
        ..l.input("Kunde GmbH", vec![work])
    };
    let id = l.store.create_invoice(&input).unwrap().id;
    assert_eq!(l.missing(&id).seller, ["BIC (8 tai 11 merkkiä)"]);
    l.seller(OrganizationBillingUpdate {
        bic: Some("NDEAFIHHXXX".into()),
        ..Default::default()
    });
    let xml = l.export("reverse-charge", &id);
    assert_eq!(xml.all("VatCode"), ["AE"]);
    assert_eq!(xml.all("EpiBfiIdentifier"), ["NDEAFIHHXXX"]);
    // An incomplete address is told as text, because the schema wants all of it or nothing.
    assert_eq!(
        xml.all("InvoiceFreeText"),
        ["Käännetty verovelvollisuus", "Kunde GmbH, Saksa"]
    );
}

#[test]
fn credit_notes_name_the_invoice_and_have_no_negative_zero() {
    let mut l = Ledger::new();
    l.store.create_contact(&contact("Asiakas Oy")).unwrap();
    let lines = vec![
        line("Työ", "2", "50", "0"),
        line("Tarvike", "3", "9.99", "25.5"),
    ];
    let id = l
        .store
        .create_invoice(&l.input("Asiakas Oy", lines))
        .unwrap()
        .id;
    let invoice = l.finalize(&id);
    let draft = l
        .store
        .create_credit_note_draft(&id, day(5, 2), None)
        .unwrap();
    let part = InvoiceInput {
        kind: InvoiceKind::CreditNote,
        credits_invoice_id: Some(id.clone()),
        issue_date: day(5, 2),
        ..l.input("Asiakas Oy", vec![line("Työ", "1", "50", "0")])
    };
    l.store.update_invoice(&draft.id, &part).unwrap();
    l.finalize(&draft.id);
    let xml = l.export("credit-note-part", &draft.id);
    assert_eq!(xml.all("InvoiceTypeCode"), ["INV02"]);
    assert_eq!(
        xml.all("OriginalInvoiceNumber"),
        [invoice.invoice_number.to_string()]
    );
    assert_eq!(xml.all("OriginalInvoiceDate"), ["20260501"]);
    assert_eq!(xml.all("InvoiceTotalVatAmount"), ["0,00"]);
    assert_eq!(xml.all("EpiInstructedAmount"), ["-50,00"]);

    // The credit note is a message of its own, so the invoice keeps its amounts.
    let xml = l.export("partly-credited-invoice", &id);
    assert_eq!(xml.all("EpiInstructedAmount"), ["137,61"]);

    let rest = l
        .store
        .create_credit_note_draft(&id, day(5, 3), None)
        .unwrap();
    l.finalize(&rest.id);
    let xml = l.export("credit-note-rest", &rest.id);
    assert_eq!(xml.all("EpiInstructedAmount"), ["-87,61"]);
}

#[test]
fn long_and_special_texts_fit_and_nothing_is_lost() {
    let mut l = Ledger::new();
    let long = |word: &str, n: usize| vec![word; n].join(" ");
    let buyer = format!("{} & <Pojat> \"Öy\"", long("Pitkänimi", 12));
    let street = long("Kauniskatu", 14);
    let footer = long("alatunniste", 100);
    let (phone, email) = ("0".repeat(40), format!("{}@esimerkki.fi", "a".repeat(80)));
    l.seller(OrganizationBillingUpdate {
        name: Some(long("Yhtiö", 30)),
        street_address: Some(street.clone()),
        city: Some("Å".into()),
        phone: Some(phone.clone()),
        email: Some(email.clone()),
        invoice_footer: Some(footer.clone()),
        ..Default::default()
    });
    l.store.create_contact(&contact(&buyer)).unwrap();
    let description = long("Kuvaus]]>", 100);
    let mut lines = vec![
        line(&description, "1", "10", "25.5"),
        line(&"X".repeat(300), "0.333333333333333", "10", "25.5"),
        line("Sähkö\u{1}\u{FFFF}", "1", "0.1234567", "25.5"),
    ];
    lines.extend((0..500).map(|n| line(&format!("Rivi {n}"), "1", "1", "25.5")));
    let input = InvoiceInput {
        our_reference: Some("o".repeat(100)),
        your_reference: Some("y".repeat(70)),
        notes: Some("n".repeat(2000)),
        ..l.input(&buyer, lines)
    };
    let id = l.store.create_invoice(&input).unwrap().id;
    let xml = l.export("long", &id);
    assert_eq!(xml.all("InvoiceRow").len(), 503);
    assert_eq!(xml.all("BuyerOrganisationName").join(" "), buyer);
    let texts = xml.all("InvoiceFreeText").concat();
    let (our_reference, notes) = ("o".repeat(100), "n".repeat(2000));
    for text in [&street, &footer, &phone, &email, &our_reference, &notes] {
        assert!(texts.contains(text.as_str()), "{text}");
    }
    let row_texts = xml.all("RowFreeText").concat();
    assert!(row_texts.contains(&description));
    assert!(row_texts.contains("0,333333333333333 kpl × 10,00 EUR"));
    assert!(row_texts.contains("1 kpl × 0,1234567 EUR"));
}

#[test]
fn nothing_is_made_up_and_finalized_invoices_can_be_exported_later() {
    let mut l = Ledger::empty();
    let input = InvoiceInput {
        buyer_business_id: Some("1234567-1".into()),
        ..l.input("Asiakas Oy", vec![line("Työ", "1", "10", "25.5")])
    };
    let id = l.store.create_invoice(&input).unwrap().id;
    l.finalize(&id);
    let missing = l.missing(&id);
    assert_eq!(missing.seller.len(), 6, "{missing}");
    assert!(missing.to_string().contains("IBAN-tilinumero"));
    l.add_seller_details();

    // A customer saved after finalizing, first without the operator.
    let mut saved = ContactInput {
        business_id: Some("12345671".into()),
        einvoice_operator: None,
        ..contact("Asiakas Oy (uusi nimi)")
    };
    let contact_id = l.store.create_contact(&saved).unwrap().id;
    let missing = l.missing(&id);
    assert!(missing.seller.is_empty());
    let buyer = missing.buyer.unwrap();
    assert!(buyer.contains("välittäjätunnus") && !buyer.contains("verkkolaskuosoite"));
    saved.einvoice_operator = Some("NDEAFIHH".into());
    l.store.update_contact(&contact_id, &saved).unwrap();
    let xml = l.export("added-later", &id);
    assert_eq!(xml.all("ToIntermediator"), ["NDEAFIHH"]);

    // Two customers with the same ID and different addresses: kirja can't choose.
    saved.einvoice_address = Some("003712345678002".into());
    l.store.create_contact(&saved).unwrap();
    assert!(l.missing(&id).buyer.unwrap().contains("usea"));
}

#[test]
fn the_same_business_id_in_another_country_is_another_buyer() {
    let mut l = Ledger::new();
    let finnish = ContactInput {
        business_id: Some("1234567-1".into()),
        vat_id: Some("FI12345671".into()),
        ..contact("Asiakas Oy")
    };
    l.store.create_contact(&finnish).unwrap();
    l.seller(OrganizationBillingUpdate {
        bic: Some("NDEAFIHH".into()),
        ..Default::default()
    });
    for (country, vat_id) in [("DE", Some("DE123456789")), ("DE", None), ("AT", None)] {
        let input = InvoiceInput {
            buyer_business_id: Some("12345671".into()),
            buyer_vat_id: vat_id.map(Into::into),
            buyer_country: Some(country.into()),
            ..l.input("Kunde GmbH", vec![line("Työ", "1", "10", "25.5")])
        };
        let id = l.store.create_invoice(&input).unwrap().id;
        let buyer = l.missing(&id).buyer.unwrap();
        assert!(buyer.contains("Tallenna ”Kunde GmbH”"), "{buyer}");
        assert!(buyer.contains("(maa: "), "{buyer}");
    }
    let german = ContactInput {
        business_id: Some("12345671".into()),
        country: Some("DE".into()),
        vat_id: None,
        einvoice_operator: Some("DEUTDEFF".into()),
        ..contact("Kunde GmbH")
    };
    l.store.create_contact(&german).unwrap();
    let input = InvoiceInput {
        buyer_business_id: Some("1234567-1".into()),
        buyer_country: Some("DE".into()),
        ..l.input("Kunde GmbH", vec![line("Työ", "1", "10", "25.5")])
    };
    let id = l.store.create_invoice(&input).unwrap().id;
    let xml = l.export("same-id-abroad", &id);
    assert_eq!(xml.all("ToIntermediator"), ["DEUTDEFF"]);
}

#[test]
fn a_customer_with_the_same_name_in_another_country_is_another_buyer() {
    let mut l = Ledger::new();
    l.seller(OrganizationBillingUpdate {
        bic: Some("NDEAFIHH".into()),
        ..Default::default()
    });
    let saved = ContactInput {
        street_address: Some("Storgatan 1".into()),
        ..contact("Nordic AB")
    };
    l.store.create_contact(&saved).unwrap();
    // Without a country, the VAT number tells it, and without that the buyer is Finnish.
    for (country, vat_id, is_found) in [
        (Some("DE"), Some("DE123456789"), false),
        (Some("DE"), None, false),
        (None, Some("DE123456789"), false),
        (Some("FI"), None, true),
        (None, None, true),
    ] {
        let input = InvoiceInput {
            contact_id: None,
            buyer_address: Some("Storgatan 1".into()),
            buyer_vat_id: vat_id.map(Into::into),
            buyer_country: country.map(Into::into),
            ..l.input("Nordic AB", vec![line("Työ", "1", "10", "25.5")])
        };
        let id = l.store.create_invoice(&input).unwrap().id;
        let made = generate_invoice_finvoice_xml(&l.store, &id);
        assert_eq!(made.is_ok(), is_found, "{country:?} {vat_id:?}");
        if !is_found {
            let buyer = l.missing(&id).buyer.unwrap();
            assert!(buyer.contains("(maa: Saksa)"), "{buyer}");
        }
    }
}

#[test]
fn a_name_alone_does_not_identify_the_buyer() {
    let mut l = Ledger::new();
    l.store.create_contact(&contact("Asiakas Oy")).unwrap();
    let linked = l.input("Asiakas Oy", vec![line("Työ", "1", "10", "25.5")]);
    let id = l.store.create_invoice(&linked).unwrap().id;
    l.export("linked", &id);
    let unlinked = InvoiceInput {
        contact_id: None,
        ..linked
    };
    let id = l.store.create_invoice(&unlinked).unwrap().id;
    let buyer = l.missing(&id).buyer.unwrap();
    assert!(buyer.contains("Valitse asiakas laskulle"), "{buyer}");
}

#[test]
fn a_vat_rate_with_too_many_decimals_is_refused_and_not_rounded() {
    let mut l = Ledger::new();
    l.store.create_contact(&contact("Asiakas Oy")).unwrap();
    for (rate, written) in [
        ("25.5", Some("25,50")),
        ("0.125", Some("0,125")),
        ("0.0001", None),
        ("25.4999", None),
    ] {
        // Only a draft of an earlier version can have a rate without a VAT code.
        let input = l.input("Asiakas Oy", vec![line("Työ", "1", "10000", "25.5")]);
        let id = l.store.create_invoice(&input).unwrap().id;
        l.store
            .connection()
            .execute(
                "UPDATE invoice_lines SET vat_rate = ?1 WHERE invoice_id = ?2",
                [rate, id.as_str()],
            )
            .unwrap();
        match written {
            Some(text) => {
                let xml = l.export("vat-rate", &id);
                assert_eq!(xml.all("VatRatePercent"), [text]);
                assert_eq!(xml.all("RowVatRatePercent"), [text]);
            }
            None => {
                let err = generate_invoice_finvoice_xml(&l.store, &id).unwrap_err();
                assert!(matches!(err, ReportError::FinvoiceVatRate(_)), "{err}");
                assert!(err.to_string().contains(&rate.replace('.', ",")), "{err}");
            }
        }
    }
}

#[test]
fn a_linked_customer_is_not_used_for_another_buyer() {
    let mut l = Ledger::new();
    let linked = l.store.create_contact(&contact("Asiakas Oy")).unwrap().id;
    let input = InvoiceInput {
        contact_id: Some(linked),
        buyer_address: Some("Keskuskatu 5".into()),
        ..l.input("Toinen Oy", vec![line("Työ", "1", "10", "25.5")])
    };
    let id = l.store.create_invoice(&input).unwrap().id;
    let buyer = l.missing(&id).buyer.unwrap();
    assert!(buyer.contains("Tallenna ”Toinen Oy” asiakkaaksi"));
}

#[test]
fn late_interest_is_a_rate_or_a_reference_to_the_interest_act() {
    let mut l = Ledger::new();
    l.store.create_contact(&contact("Asiakas Oy")).unwrap();
    let cases = [
        (
            InvoiceLanguage::Fi,
            None,
            "Korkolain mukainen viivästyskorko",
        ),
        (
            InvoiceLanguage::En,
            None,
            "Late payment interest under the Finnish Interest Act",
        ),
        (
            InvoiceLanguage::Sv,
            None,
            "Dröjsmålsränta enligt räntelagen",
        ),
        (InvoiceLanguage::Fi, Some("0"), "Viivästyskorko 0 %"),
        (InvoiceLanguage::Fi, Some("10.5"), "Viivästyskorko 10,5 %"),
        (
            InvoiceLanguage::En,
            Some("10.5"),
            "Late payment interest 10.5%",
        ),
        (InvoiceLanguage::Sv, Some("10.5"), "Dröjsmålsränta 10,5 %"),
    ];
    for (n, (language, rate, text)) in cases.into_iter().enumerate() {
        let input = InvoiceInput {
            language,
            late_interest_pct: rate.map(Into::into),
            ..l.input("Asiakas Oy", vec![line("Työ", "1", "10", "25.5")])
        };
        let id = l.store.create_invoice(&input).unwrap().id;
        l.finalize(&id);
        let xml = l.export(&format!("late-interest-{n}"), &id);
        assert_eq!(xml.all("PaymentOverDueFineFreeText"), [text]);
        assert_eq!(
            xml.all("PaymentOverDueFinePercent").len(),
            rate.iter().len()
        );
    }
}

#[test]
fn texts_follow_the_language_of_the_invoice() {
    let mut l = Ledger::new();
    l.store.create_contact(&contact("Asiakas Oy")).unwrap();
    let cases = [
        (
            InvoiceLanguage::Fi,
            ["LASKU", "HYVITYSLASKU"],
            ["14 pv netto", "Heti"],
            "Suomi",
        ),
        (
            InvoiceLanguage::En,
            ["INVOICE", "CREDIT NOTE"],
            ["14 days net", "Immediate"],
            "Finland",
        ),
        (
            InvoiceLanguage::Sv,
            ["FAKTURA", "KREDITFAKTURA"],
            ["14 dagar netto", "Genast"],
            "Finland",
        ),
    ];
    for (language, [invoice, credit_note], terms, country) in cases {
        for (days, terms) in [14, 0].into_iter().zip(terms) {
            let input = InvoiceInput {
                language,
                payment_terms_days: days,
                ..l.input("Asiakas Oy", vec![line("Työ", "1", "10", "25.5")])
            };
            let id = l.store.create_invoice(&input).unwrap().id;
            l.finalize(&id);
            let xml = l.export(&format!("language-{}-{days}", language.as_str()), &id);
            assert_eq!(xml.all("InvoiceTypeText"), [invoice]);
            assert_eq!(xml.all("PaymentTermsFreeText"), [terms]);
            assert_eq!(xml.all("CountryName"), [country]);

            let date = input.issue_date;
            let credit = l.store.create_credit_note_draft(&id, date, None).unwrap();
            let xml = l.export(
                &format!("language-credit-{}-{days}", language.as_str()),
                &credit.id,
            );
            assert_eq!(xml.all("InvoiceTypeText"), [credit_note]);
        }
    }
}
