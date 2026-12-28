use chrono::NaiveDate;
use kirja_core::{format_fi_eur, BuyerVatIdIssue, DomainError, VatReason};
use rust_decimal::Decimal;
use thiserror::Error;

/// Storage, SQLite, and receipt vault errors.
///
/// The desktop app, the CLI and the MCP server show the texts to the user as they are, so they are
/// in Finnish and say what to do.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error(transparent)]
    Domain(#[from] DomainError),

    #[error("{}", sqlite_error_text(.0))]
    Sqlite(#[from] rusqlite::Error),

    #[error("Tiedosto '{0}' on jo olemassa. Valitse toinen nimi.")]
    AlreadyExists(String),

    /// What was looked for, in the partitive, such as "Tositetta 'v-1'".
    #[error("{0} ei löydy. Se on ehkä poistettu, tai tunnus on väärä.")]
    NotFound(String),

    #[error("'{given}' voi tarkoittaa useaa tositetta. Anna oikean tositteen koko tunnus. Mitään ei tehty:\n{}", .matches.join("\n"))]
    AmbiguousVoucher { given: String, matches: Vec<String> },

    #[error("Toinen ohjelma muutti kirjanpitoa samalla hetkellä. Mitään ei kirjattu. Esikatsele tiliote uudelleen.")]
    LedgerChangedMeanwhile,

    #[error("Pankkitili puuttuu. Mitään ei kirjattu.")]
    BankAccountMissing,

    #[error("Kirjanpidon tiedostoa '{0}' ei löydy. Se on ehkä siirretty tai poistettu.")]
    LedgerFileNotFound(String),

    #[error("Tiedosto ei ole kirjan kirjanpito (.kirja). Valitse toinen tiedosto.")]
    NotALedger,

    /// Why, as a whole sentence.
    #[error("Kirjanpitoa ei voitu luoda. {0}")]
    LedgerNotCreated(String),

    /// What kind of account is missing, in the partitive.
    #[error("Tilikartassa ei ole {0}, joka on käytössä. Lisää sellainen.")]
    NoSuitableAccount(&'static str),

    #[error("Tositesarjaa '{0}' ei ole tässä kirjanpidossa. Valitse toinen sarja.")]
    UnknownSeries(String),

    #[error("Tässä kirjanpidossa on vain tositesarja '{required}', joten sarjaa '{requested}' ei voi käyttää. Käytä sarjaa '{required}', tai ota kirjanpidon asetuksissa käyttöön useita sarjoja.")]
    SeriesNotAllowed { requested: String, required: String },

    #[error("Kirjanpidon tiedosto on vioittunut, tai sitä on muutettu muulla ohjelmalla. Palauta se varmuuskopiosta. Tekninen syy: {0}")]
    CorruptedData(String),

    #[error("Kuitti '{filename}' on muuttunut tallentamisen jälkeen, joten sitä ei voi käyttää. Palauta kirjanpito varmuuskopiosta. SHA-256-tarkiste on {actual}, vaikka sen pitäisi olla {expected}.")]
    ReceiptHashMismatch {
        filename: String,
        expected: String,
        actual: String,
    },

    /// The dates are those of the locked period.
    #[error("ALV-kautta ei lukittu, koska se menee päällekkäin lukitun ALV-kauden {}–{} kanssa. Tarkista päivät.", start.format("%-d.%-m.%Y"), end.format("%-d.%-m.%Y"))]
    OverlappingVatPeriod { start: NaiveDate, end: NaiveDate },

    #[error("Tilikausi {}–{} menee päällekkäin tilikauden '{existing_name}' ({}–{}) kanssa. Tarkista päivät.", start.format("%-d.%-m.%Y"), end.format("%-d.%-m.%Y"), existing_start.format("%-d.%-m.%Y"), existing_end.format("%-d.%-m.%Y"))]
    OverlappingFiscalYear {
        start: NaiveDate,
        end: NaiveDate,
        existing_name: String,
        existing_start: NaiveDate,
        existing_end: NaiveDate,
    },

    #[error("Uuden tilikauden on alettava {}, koska tilikausi '{name}' päättyy {}. Tarkista päivät.", end.succ_opt().unwrap_or(*end).format("%-d.%-m.%Y"), end.format("%-d.%-m.%Y"))]
    FiscalYearGapAfter { name: String, end: NaiveDate },

    #[error("Uuden tilikauden on päätyttävä {}, koska tilikausi '{name}' alkaa {}. Tarkista päivät.", start.pred_opt().unwrap_or(*start).format("%-d.%-m.%Y"), start.format("%-d.%-m.%Y"))]
    FiscalYearGapBefore { name: String, start: NaiveDate },

    #[error("Tilikauden '{name}' saldoja ei voi siirtää {} alkavalle tilikaudelle, koska '{name}' päättyy {}. Saldot siirretään vain edellisenä päivänä päättyneeltä tilikaudelta.", start.format("%-d.%-m.%Y"), end.format("%-d.%-m.%Y"))]
    BalancesFromOtherYear {
        name: String,
        end: NaiveDate,
        start: NaiveDate,
    },

    #[error("Edellisen tilikauden tulokselle ei löytynyt tiliä. Valitse oman pääoman tili, jolle tulos kirjataan.")]
    NoRetainedEarningsAccount,

    #[error("Tili '{0}' ei ole oman pääoman tili, joten edellisen tilikauden tulosta ei voi kirjata sille. Valitse toinen tili.")]
    RetainedEarningsNotEquity(String),

    #[error("Tilin '{0}' nimi on muuttunut sen jälkeen, kun valitsit sen edellisen tilikauden tulokselle. Tarkista tili ja valitse se uudelleen.")]
    RetainedEarningsRenamed(String),

    #[error("Tappiosta tuotua luonnosta ei voi siirtää toiselle tilikaudelle. Käytä luonnoksen tilikautta, tai poista luonnos ja kirjaa tapahtuma uudelleen oikealle tilikaudelle.")]
    ImportedDraftYear(String),

    #[error("Luonnoksen lähde '{0}' on varattu kirjan omaan käyttöön. Anna toinen lähde.")]
    ReservedDraftSource(String),

    #[error("Luonnos on jo kirjattu, joten sitä ei voi muuttaa tai poistaa. Jos tositteessa on virhe, tee korjaustosite.")]
    StagedVoucherAlreadyCommitted(String),

    #[error("Luonnosta on muutettu muualla sen jälkeen, kun avasit sen. Avaa se uudelleen ja tarkista muutokset.")]
    StagedVoucherChanged(String),

    #[error("the pending drafts have changed since they were checked; check them again")]
    StagedVouchersChanged,

    #[error("Päivälle {} ei ole avointa tilikautta. Tarkista päivä tai avaa uusi tilikausi.", .0.format("%-d.%-m.%Y"))]
    NoOpenFiscalYear(NaiveDate),

    #[error("Luonnos on tehty puhelimen kuitista, eikä siinä ole vielä tiliöintiä. Lisää viennit ennen hyväksymistä.")]
    CaptureDraftWithoutLines(String),

    #[error("Lasku on jo viimeistelty, joten sitä ei voi muuttaa tai poistaa. Jos siinä on virhe, tee hyvityslasku.")]
    InvoiceAlreadyFinalized(String),

    #[error("Laskuluonnos #{0} on muuttunut, eikä mitään tehty. Tarkista se ja yritä uudelleen.")]
    InvoiceDraftChanged(i64),

    #[error("Laskun #{0} myyntitositetta ei voi päivätä toimituspäivälle. Se on mahdollista vain, kun laskusta tehdään tosite, toimituspäivä on laskun päivää aiemmalla tilikaudella ja sekä tilikausi että toimituspäivän ALV-kausi ovat avoimia. EU-tavaramyynnille se ei ole mahdollista.")]
    DeliveryDateNotForVoucher(i64),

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

    #[error("Luonnosta ei poistettu. Se kirjaa laskun #{invoice_number} myynnin, joka on hyvitetty hyvityslaskulla #{credit_note}, joten ilman sitä kirjanpitoon jäisi vain hyvitys. Hyväksy luonnos.")]
    DraftNeededByCreditNote {
        invoice_number: i64,
        credit_note: i64,
    },

    #[error("Hyvityslaskun päivä {} on ennen laskun #{invoice_number} päivää {}. Käytä samaa tai myöhempää päivää.", date.format("%-d.%-m.%Y"), invoice_date.format("%-d.%-m.%Y"))]
    CreditBeforeInvoice {
        invoice_number: i64,
        invoice_date: NaiveDate,
        date: NaiveDate,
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

    #[error("Tositteen {voucher} peruminen palauttaisi laskun #{invoice_number} myynnin, mutta sen hyvityslaskua H-{credit_note} ei ole kirjattu, koska myynti oli silloin peruttu. Mitään ei kirjattu. Laskusta ei ole enää mitään avoinna. Jos haluat myynnin takaisin kirjanpitoon, kirjaa myynti ja hyvitys käsin.")]
    RestoredSaleLacksCredit {
        voucher: String,
        invoice_number: i64,
        credit_note: i64,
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

    #[error("Tiedosto ei ole raporttipohja, tai se on vioittunut. Tekninen syy: {0}")]
    NotAReportTemplate(String),

    #[error(
        "Raporttipohja on tehty uudemmalla kirja-versiolla. Päivitä kirja, niin voit käyttää sitä."
    )]
    NewerReportTemplate,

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

    #[error("Laskusta #{invoice_number} on kirjattu osasuoritus, ja hyvitys on suurempi kuin maksamatta oleva osa, joten kirja ei voi tehdä hyvityslaskun tositetta. Viimeistele hyvityslasku ilman tositetta ja kirjaa asiakkaalle palautettava osuus itse.")]
    CreditOfPartlyPaidSale { invoice_number: i64 },

    #[error("Hyvityslasku H-{credit_note} on kirjattu, mutta laskun #{invoice_number} myynti ei ole kirjanpidossa, eikä sitä enää kirjata, kun koko lasku on hyvitetty. Peru ensin hyvityslaskun H-{credit_note} tosite tai poista sen luonnos, ja viimeistele sitten tämä hyvityslasku.")]
    EarlierCreditBooked {
        invoice_number: i64,
        credit_note: i64,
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

fn sqlite_error_text(error: &rusqlite::Error) -> String {
    use rusqlite::ErrorCode;
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
            "Toinen ohjelma käyttää kirjanpitoa juuri nyt. Yritä hetken kuluttua uudelleen.".into()
        }
        Some(ErrorCode::NotADatabase) => StorageError::NotALedger.to_string(),
        // Reading a ledger needs its `-shm` file, so a folder without write permission stops that
        // too. `immutable=1` would open the file, but leave out what is only in the `-wal` file.
        Some(ErrorCode::ReadOnly) => "Kirjanpidon kansio tai tiedosto on kirjoitussuojattu, joten kirjanpitoa ei voi käyttää siellä. Sulje kirjanpito ensin kaikista ohjelmista ja kopioi tiedosto sitten kansioon, johon voit tallentaa. Jos sen vieressä on samanniminen tiedosto, jonka lopussa on -wal, kopioi myös se.".into(),
        Some(ErrorCode::CannotOpen) => format!("Kirjanpidon tiedostoa ei voi avata. Tarkista, että sinulla on oikeus tiedostoon ja lupa tallentaa sen kansioon. Tekninen syy: {error}"),
        Some(ErrorCode::DiskFull) => "Levy on täynnä. Vapauta tilaa ja yritä uudelleen.".into(),
        _ => format!("Kirjanpidon tiedoston käsittely epäonnistui. Tekninen syy: {error}"),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_in_finnish_and_say_what_to_do() {
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        for (error, expected) in [
            (
                StorageError::NoOpenFiscalYear(day("2030-01-01")),
                "Päivälle 1.1.2030 ei ole avointa tilikautta. Tarkista päivä tai avaa uusi tilikausi.",
            ),
            (
                StorageError::OverlappingFiscalYear {
                    start: day("2026-07-01"),
                    end: day("2027-06-30"),
                    existing_name: "2026".into(),
                    existing_start: day("2026-01-01"),
                    existing_end: day("2026-12-31"),
                },
                "Tilikausi 1.7.2026–30.6.2027 menee päällekkäin tilikauden '2026' (1.1.2026–31.12.2026) kanssa. Tarkista päivät.",
            ),
            (
                StorageError::NotFound("Tositetta 'v-1'".into()),
                "Tositetta 'v-1' ei löydy. Se on ehkä poistettu, tai tunnus on väärä.",
            ),
        ] {
            assert_eq!(error.to_string(), expected);
        }
        let busy = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY);
        let busy = StorageError::from(rusqlite::Error::SqliteFailure(busy, None));
        assert!(busy.to_string().starts_with("Toinen ohjelma käyttää"));
    }
}
