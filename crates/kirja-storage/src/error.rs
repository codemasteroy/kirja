use chrono::NaiveDate;
use kirja_core::{format_fi_eur, BuyerVatIdIssue, DomainError, VatReason};
use rust_decimal::Decimal;
use thiserror::Error;

/// Storage, SQLite, and receipt vault errors.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error(transparent)]
    Domain(#[from] DomainError),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("database already exists at '{0}'")]
    AlreadyExists(String),

    #[error("record not found: {0}")]
    NotFound(String),

    #[error("'{given}' could mean several vouchers, so give the whole ID of the right one. Nothing was done:\n{}", .matches.join("\n"))]
    AmbiguousVoucher { given: String, matches: Vec<String> },

    #[error("Pankkitili puuttuu. Mitään ei kirjattu.")]
    BankAccountMissing,

    #[error("unknown voucher series '{0}'")]
    UnknownSeries(String),

    #[error("this ledger uses a single voucher series '{required}'; voucher requested series '{requested}' (omit the series or use '{required}', or switch the ledger to multi-series mode)")]
    SeriesNotAllowed { requested: String, required: String },

    #[error("corrupted stored data: {0}")]
    CorruptedData(String),

    #[error("receipt integrity failure for '{receipt_id}': expected SHA-256 {expected}, computed {actual}")]
    ReceiptHashMismatch {
        receipt_id: String,
        expected: String,
        actual: String,
    },

    #[error("VAT period {start}..={end} overlaps an existing locked VAT period")]
    OverlappingVatPeriod { start: String, end: String },

    #[error("fiscal year {start}..={end} overlaps the existing fiscal year '{existing_name}' ({existing_start}..={existing_end})")]
    OverlappingFiscalYear {
        start: NaiveDate,
        end: NaiveDate,
        existing_name: String,
        existing_start: NaiveDate,
        existing_end: NaiveDate,
    },

    #[error("no retained earnings account found for the previous year's result; choose the equity account that receives it")]
    NoRetainedEarningsAccount,

    #[error(
        "account '{0}' is not an equity account, so it cannot receive the previous year's result"
    )]
    RetainedEarningsNotEquity(String),

    #[error("account '{0}' has been renamed since it was chosen for the previous year's result")]
    RetainedEarningsRenamed(String),

    #[error(
        "draft '{0}' was created by a Tappio import and cannot be moved to another fiscal year"
    )]
    ImportedDraftYear(String),

    #[error("draft source '{0}' is reserved for kirja itself")]
    ReservedDraftSource(String),

    #[error("staged voucher '{0}' has already been committed and cannot be modified or deleted")]
    StagedVoucherAlreadyCommitted(String),

    #[error("staged voucher '{0}' has been changed since it was opened")]
    StagedVoucherChanged(String),

    #[error("the pending drafts have changed since they were checked; check them again")]
    StagedVouchersChanged,

    #[error("no open fiscal year contains the date {0}")]
    NoOpenFiscalYear(NaiveDate),

    #[error("draft '{0}' was created from a phone receipt and has no posting lines yet; add them before approving")]
    CaptureDraftWithoutLines(String),

    #[error("invoice '{0}' has already been finalized and cannot be modified or deleted; create a credit note instead")]
    InvoiceAlreadyFinalized(String),

    #[error("Laskuluonnos #{0} on muuttunut, eikä mitään tehty. Tarkista se ja yritä uudelleen.")]
    InvoiceDraftChanged(i64),

    #[error("{0}")]
    BuyerVatId(DomainError),

    /// Invalid details of the ledger's own organization.
    #[error("{0}")]
    BillingDetails(DomainError),

    #[error("Asiakkaan tiedot: {0} Jos asiakas on ulkomainen, valitse oikea maa.")]
    BuyerBusinessId(DomainError),

    #[error("Laskua ei voi viimeistellä, koska yrityksen laskutustiedoissa on virhe. {0} Korjaa se kohdassa Laskutus → Laskutustiedot tai komennolla kirja org update.")]
    SellerDetails(DomainError),

    #[error("Laskua ei voi viimeistellä. {}", buyer_vat_id_advice(.reason, .issue))]
    BuyerVatIdNeeded {
        reason: VatReason,
        issue: BuyerVatIdIssue,
    },

    #[error("Rivin {line_no} ALV-koodi {code} on ostoille. Valitse myynnin ALV-koodi.")]
    PurchaseVatCode { line_no: i64, code: String },

    #[error("Rivi {line_no}: {source}")]
    InvoiceLineVat {
        line_no: i64,
        #[source]
        source: DomainError,
    },

    #[error("Laskulla #{invoice_number} on ostojen ALV-koodi {code}, joten maksutositetta ei kirjattu. Hyvitä lasku ja tee uusi, tai merkitse se maksetuksi ilman tositetta.")]
    PaymentWithPurchaseVatCode { invoice_number: i64, code: String },

    #[error("Laskun #{invoice_number} myyntitosite {voucher} on peruttu, joten maksua ei voi kirjata: myynti ja sen ALV jäisivät pois kirjanpidosta. Mitään ei kirjattu. Jos myynti on voimassa, palauta se perumalla perumistosite Päiväkirjassa (F3) ja kirjaa maksu sitten. Jos olet kirjannut myynnin käsin, kirjaa myös maksu käsin ja merkitse lasku maksetuksi ilman maksutositetta.")]
    PaymentOfReversedSale {
        invoice_number: i64,
        voucher: String,
    },

    #[error("Luonnosta ei poistettu. Se kirjaa {document}, ja laskun #{invoice_number} maksu {payment} on jo kirjattu sen mukaan, joten ilman sitä myyntisaamiset jäisivät väärin. Hyväksy luonnos, tai peru ensin tosite {payment}.")]
    DraftNeededByPayment {
        /// In the genitive, such as "laskun #1001".
        document: String,
        invoice_number: i64,
        payment: String,
    },

    #[error("Hyvityslaskun voi viimeistellä vain viimeistellylle laskulle.")]
    CreditsUnfinishedInvoice,

    #[error("Lasku #{0} on jo hyvitetty kokonaan. Poista tämä hyvityslaskun luonnos.")]
    InvoiceFullyCredited(i64),

    #[error("Laskusta #{invoice_number} voi hyvittää enää {} €, mutta hyvityslaskun summa on {} € (sis. ALV). Muokkaa hyvityslaskun luonnosta.", format_fi_eur(*.left), format_fi_eur(*.credit))]
    CreditExceedsInvoice {
        invoice_number: i64,
        credit: Decimal,
        left: Decimal,
    },

    #[error("Laskusta #{invoice_number} voi hyvittää verokannalla {} % enää {} € + ALV {} €, mutta hyvityslaskulla on {} € + ALV {} €. Muokkaa hyvityslaskun luonnosta.", vat_rate.normalize().to_string().replace('.', ","), format_fi_eur(*.left_net), format_fi_eur(*.left_vat), format_fi_eur(*.credit_net), format_fi_eur(*.credit_vat))]
    CreditExceedsVatRate {
        invoice_number: i64,
        vat_rate: Decimal,
        credit_net: Decimal,
        credit_vat: Decimal,
        left_net: Decimal,
        left_vat: Decimal,
    },

    #[error("Laskusta #{invoice_number} on avoinna {} €, ei {} €. Mitään ei kirjattu. Tarkista summa tai lue tiliote uudelleen.", format_fi_eur(*.open), format_fi_eur(*.expected))]
    InvoiceOpenAmountChanged {
        invoice_number: i64,
        expected: Decimal,
        open: Decimal,
    },

    #[error("Laskun #{0} tai sen hyvityslaskun kirjaus on muuttunut sen jälkeen, kun tiliote luettiin, joten maksun tiliöinti ei ole enää oikea. Mitään ei kirjattu. Lue tiliote uudelleen.")]
    InvoicePostingsChanged(i64),

    #[error("Tositteen {voucher} peruminen kirjaisi hyvityslaskun #{credit_note} kahteen kertaan, koska se on mukana myös laskun #{invoice_number} maksussa {payment}. Mitään ei kirjattu. Jos maksu {payment} on voimassa, peru ensin se. Kirjaa maksu sitten uudelleen Laskutuksessa (F9).")]
    CreditBookedTwice {
        voucher: String,
        credit_note: i64,
        invoice_number: i64,
        payment: String,
    },

    #[error("Tositteen {voucher} peruminen palauttaisi laskun #{invoice_number} maksun, mutta laskun myyntitosite {sale} on peruttu: myynti ja sen ALV jäisivät pois kirjanpidosta. Mitään ei kirjattu. Jos myynti on voimassa, palauta ensin se perumalla sen perumistosite Päiväkirjassa (F3). Jos olet kirjannut myynnin käsin, kirjaa myös maksu käsin ja merkitse lasku maksetuksi ilman maksutositetta.")]
    RestoredPaymentLacksSale {
        voucher: String,
        invoice_number: i64,
        sale: String,
    },

    #[error("Tositteen {voucher} peruminen palauttaisi laskun #{invoice_number} maksun, mutta laskun myyntiä ei ole kirjattu, koska sen tositeluonnos on poistettu. Mitään ei kirjattu. Kirjaa maksu uudelleen Laskutuksessa (F9), niin myynti ja sen ALV tulevat mukaan. Jos olet kirjannut myynnin käsin, kirjaa myös maksu käsin ja merkitse lasku maksetuksi ilman maksutositetta.")]
    RestoredPaymentLacksUnbookedSale {
        voucher: String,
        invoice_number: i64,
    },

    #[error("Tositteen {voucher} peruminen palauttaisi laskun #{invoice_number} maksun, mutta sen hyvityslasku #{credit_note} ei ole enää kirjanpidossa. Mitään ei kirjattu. Palauta ensin hyvityslaskun tosite, tai kirjaa maksu uudelleen Laskutuksessa (F9), niin hyvitys tulee mukaan.")]
    RestoredPaymentLacksCredit {
        voucher: String,
        credit_note: i64,
        invoice_number: i64,
    },

    #[error("Tositteen {voucher} peruminen palauttaisi laskun #{invoice_number} maksun, mutta sen hyvityslaskua #{credit_note} ei ole kirjattu. Mitään ei kirjattu. Kirjaa maksu uudelleen Laskutuksessa (F9), niin hyvitys tulee mukaan.")]
    RestoredPaymentLacksUnbookedCredit {
        voucher: String,
        credit_note: i64,
        invoice_number: i64,
    },

    #[error("Tosite {voucher} kirjaa hyvityslaskun #{credit_note}, jonka jälkeen laskusta #{invoice_number} on maksettu loput tositteella {payment}. Mitään ei kirjattu. Peru ensin tosite {payment}. Kun hyvityslaskunkin tosite on peruttu, kirjaa maksu uudelleen Laskutuksessa (F9), niin hyvitys tulee mukaan.")]
    PaymentNeedsCredit {
        voucher: String,
        credit_note: i64,
        invoice_number: i64,
        payment: String,
    },

    #[error("Kirjanpito on päivitetty uudemmalla kirja-versiolla. Päivitä kirja (sovellus, komentorivi ja MCP-palvelin), niin voit avata sen.")]
    NewerLedger,

    #[error("Laskun numero {0} on jo käytössä. Valitse toinen numero.")]
    DuplicateInvoiceNumber(i64),

    #[error("Tositteen {0} palkkavelka on jo maksettu tai muuttunut, maksupäivä on liian kaukana tositteesta tai vanhempi samansuuruinen palkkavelka on vielä avoinna. Yhtään tapahtumaa ei kirjattu. Lue tiliote uudelleen tai valitse maksun tili itse.")]
    PayrollAlreadySettled(String),

    #[error("Tosite {voucher} on jo peruttu korjaustositteella {reversed_by}. Saman tositteen voi perua vain kerran. {}", reversal_advice(.last_in_chain))]
    AlreadyReversed {
        voucher: String,
        reversed_by: String,
        /// `None` when there are several reversals and no single voucher is the one to correct.
        last_in_chain: Option<String>,
    },

    #[error("Tositteen {voucher} peruminen palauttaisi laskun #{invoice_number} aiemman maksun, mutta lasku on jo maksettu uudelleen tositteella {payment}. Mitään ei kirjattu. Jos aiempi maksu on oikea, peru ensin tosite {payment}.")]
    InvoicePaidAgain {
        voucher: String,
        invoice_number: i64,
        payment: String,
    },

    #[error("Tositteen {voucher} peruu myös toinen luonnos ({other_draft}). Saman tositteen voi perua vain kerran, joten poista toinen luonnoksista.")]
    DraftsReverseSameVoucher {
        voucher: String,
        other_draft: String,
    },

    #[error("Korjaustositteen päivä {} on ennen perutun tositteen {voucher} päivää {}. Käytä samaa tai myöhempää päivää.", reversal_date.format("%-d.%-m.%Y"), voucher_date.format("%-d.%-m.%Y"))]
    ReversalBeforeOriginal {
        voucher: String,
        voucher_date: NaiveDate,
        reversal_date: NaiveDate,
    },

    #[error("Päivä {} on lukitulla tilikaudella {fiscal_year}. Korjaustositetta ei voi kirjata sille.", date.format("%-d.%-m.%Y"))]
    ReversalInLockedFiscalYear {
        date: NaiveDate,
        fiscal_year: String,
    },

    #[error("Päivä {} on lukitulla ALV-kaudella {}–{}. Korjaustositetta ei voi kirjata sille.", date.format("%-d.%-m.%Y"), start.format("%-d.%-m.%Y"), end.format("%-d.%-m.%Y"))]
    ReversalInLockedVatPeriod {
        date: NaiveDate,
        start: NaiveDate,
        end: NaiveDate,
    },

    #[error("Päivä {} ei ole millään tilikaudella. Korjaustositetta ei voi kirjata sille.", .0.format("%-d.%-m.%Y"))]
    ReversalOutsideFiscalYears(NaiveDate),

    #[error("Tilinavaus vastaa jo edellisen tilikauden loppusaldoja. Luonnosta ei tehty.")]
    NoOpeningDifference,

    #[error("{0}")]
    OpeningDifferenceBlocked(String),

    #[error("Luonnos ei vastaa tilinavauksen nykyistä erotusta. Tee luonnos uudelleen Tarkistus-näkymässä (F7). Jos haluat kirjata muuta kuin erotuksen, tee siitä oma tosite.")]
    OpeningDifferenceChanged,

    #[error("Tilinavauksen erotus kirjataan vain taseen tileille, mutta luonnoksessa on tilejä tuloslaskelmalta. Poista niiden rivit tai tee luonnos uudelleen Tarkistus-näkymässä (F7).")]
    OpeningDifferenceIncomeAccount,

    #[error("Tilinavauksessa ei ole enää erotusta, jonka tämä luonnos kirjaisi. Poista luonnos.")]
    OpeningDifferenceGone,

    #[error("Tositetta {index} ({label}) ei voi kirjata. {source}")]
    BatchVoucherValidation {
        index: usize,
        label: String,
        #[source]
        source: Box<StorageError>,
    },
}

fn buyer_vat_id_advice(reason: &VatReason, issue: &BuyerVatIdIssue) -> String {
    let sale = match reason {
        VatReason::EuService => "EU-palvelumyynnissä (käännetty verovelvollisuus)",
        VatReason::EuGoods => "EU-tavaramyynnissä (yhteisömyynti)",
        VatReason::Construction => "Rakentamispalvelun myynnissä (käännetty verovelvollisuus)",
        VatReason::ScrapMetal => "Metalliromun myynnissä (käännetty verovelvollisuus)",
    };
    let is_domestic = matches!(reason, VatReason::Construction | VatReason::ScrapMetal);
    let advice = match issue {
        BuyerVatIdIssue::NoVatId if is_domestic => {
            "laskulla on oltava ostajan Y-tunnus tai ALV-tunnus. Lisää se laskuluonnokseen."
        }
        BuyerVatIdIssue::NoVatId => {
            "laskulla on oltava ostajan ALV-tunnus. Lisää se laskuluonnokseen."
        }
        BuyerVatIdIssue::NotFinnish => {
            "ostajalla on oltava suomalainen Y-tunnus tai ALV-tunnus. Myynnille toiseen EU-maahan on ALV-koodi EU-TAV0."
        }
        BuyerVatIdIssue::VatIdNotFromOtherEuCountry if *reason == VatReason::EuGoods => {
            "ostajan ALV-tunnuksen on oltava toisesta EU-maasta. Myynnille Suomeen ja EU:n ulkopuolelle on oma ALV-koodi."
        }
        BuyerVatIdIssue::VatIdNotFromOtherEuCountry => {
            "ostajan ALV-tunnuksen on oltava toisesta EU-maasta. Suomeen ja EU:n ulkopuolelle, myös Pohjois-Irlantiin (XI), myydyt palvelut kuuluvat toiselle myyntitilille ja ALV-koodille."
        }
        BuyerVatIdIssue::BuyerCountry => {
            "ostajan maa ei voi olla Suomi tai puuttua. Korjaa se laskuluonnokseen."
        }
    };
    format!("{sale} {advice}")
}

fn reversal_advice(last_in_chain: &Option<String>) -> String {
    match last_in_chain {
        Some(last) => {
            format!("Jos kirjanpito on silti väärin, korjaa ketjun viimeinen tosite {last}.")
        }
        None => {
            "Peruutuksia on useita. Tarkista ne kaikki ennen kuin kirjaat uusia korjauksia.".into()
        }
    }
}
