use chrono::NaiveDate;
use rust_decimal::Decimal;
use thiserror::Error;

use crate::money::format_fi_eur;
use crate::vat::format_vat_rate;

/// Domain-level validation and accounting invariant errors.
///
/// The desktop app, the CLI and the MCP server show the texts to the user as they are, so they are
/// in Finnish and name the field.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    #[error("Tositteen selite puuttuu.")]
    EmptyDescription,

    #[error(
        "Tositesarja '{0}' ei kelpaa. Siinä voi olla enintään 8 kirjainta tai numeroa, esim. MU."
    )]
    InvalidSeriesCode(String),

    #[error("Tositteella on oltava vähintään kaksi riviä, tai ei yhtään. Nyt rivejä on {0}.")]
    InsufficientLines(usize),

    #[error("Tositteella on liikaa rivejä ({0}). Rivejä voi olla enintään {max}.", max = crate::MAX_VOUCHER_LINES)]
    TooManyLines(usize),

    #[error("{field} on liian pitkä. Siinä voi olla enintään {max_chars} merkkiä.")]
    VoucherTextTooLong {
        field: &'static str,
        max_chars: usize,
    },

    #[error("Rivin {line_no} summa on {amount}. Summan on oltava suurempi kuin nolla.")]
    NonPositiveAmount { line_no: usize, amount: Decimal },

    #[error("Tosite ei täsmää: debet {} €, kredit {} €, erotus {} €.", format_fi_eur(*.total_debit), format_fi_eur(*.total_credit), format_fi_eur(*.difference))]
    UnbalancedVoucher {
        total_debit: Decimal,
        total_credit: Decimal,
        difference: Decimal,
    },

    #[error("Tiliä '{0}' ei ole tilikartassa.")]
    UnknownAccount(String),

    #[error("Tili '{0}' on otsikko, joten sille ei voi kirjata.")]
    HeadingAccountNotPostable(String),

    #[error("Tili '{0}' ei ole käytössä, joten sille ei voi kirjata.")]
    InactiveAccount(String),

    #[error("ALV-koodia '{0}' ei ole.")]
    UnknownVatCode(String),

    #[error("ALV-koodi '{0}' ei ole käytössä, joten sillä ei voi kirjata.")]
    InactiveVatCode(String),

    #[error("Verokannalle {} % ei ole ALV-koodia. Mahdolliset verokannat: {valid}.", format_vat_rate(*.rate))]
    NoVatCodeForRate { rate: Decimal, valid: String },

    #[error("Verokannalla {} % on useita ALV-koodeja: {codes}. Valitse niistä yksi.", format_vat_rate(*.rate))]
    AmbiguousVatRate { rate: Decimal, codes: String },

    #[error("Koodilla {0} ei ole arvonlisäveroa, joten ALV-riviä ei tarvita.")]
    NoVatToPost(String),

    #[error("ALV-koodilla {0} ei ole ALV-tiliä. Lisää ALV-rivi itse.")]
    VatCodeWithoutAccount(String),

    #[error(
        "Käännetyn verovelvollisuuden vähennykselle ei löydy ALV-tiliä. Lisää ALV-rivit itse."
    )]
    NoDeductionAccount,

    #[error("ALV {} € ei sovi rivin summaan {} €. Tarkista ALV-määrä.", format_fi_eur(*.vat_amount), format_fi_eur(*.amount))]
    VatNotBelowAmount {
        vat_amount: Decimal,
        amount: Decimal,
    },

    #[error("Tämä ALV on jo kirjattu ALV-tilille.")]
    VatAlreadyPosted,

    #[error("0 %:n myynnille on valittava ALV-koodi. Vaihtoehdot: {codes}.")]
    ZeroRateWithoutVatCode { codes: String },

    #[error("ALV-koodin {code} verokanta on {} %, ei {} %. Valitse ALV-koodi uudelleen.", format_vat_rate(*.code_rate), format_vat_rate(*.rate))]
    VatRateNotOfCode {
        code: String,
        code_rate: Decimal,
        rate: Decimal,
    },

    #[error("Summa on liian suuri laskettavaksi.")]
    ArithmeticOverflow,

    #[error("Tilikausi '{name}' on lukittu, joten sille ei voi kirjata.")]
    ClosedFiscalYear { name: String },

    #[error("Päivä {} ei ole tilikaudella {}–{}.", entry_date.format("%-d.%-m.%Y"), start_date.format("%-d.%-m.%Y"), end_date.format("%-d.%-m.%Y"))]
    DateOutsideFiscalYear {
        entry_date: NaiveDate,
        start_date: NaiveDate,
        end_date: NaiveDate,
    },

    #[error("Päivä {} on lukitulla ALV-kaudella {}–{}, joten sille ei voi kirjata.", entry_date.format("%-d.%-m.%Y"), period_start.format("%-d.%-m.%Y"), period_end.format("%-d.%-m.%Y"))]
    DateInLockedVatPeriod {
        entry_date: NaiveDate,
        period_start: NaiveDate,
        period_end: NaiveDate,
    },

    #[error("Alkupäivä {} on loppupäivän {} jälkeen.", start_date.format("%-d.%-m.%Y"), end_date.format("%-d.%-m.%Y"))]
    InvalidDateRange {
        start_date: NaiveDate,
        end_date: NaiveDate,
    },

    #[error("Tilikausi voi olla enintään 18 kuukautta. Tällä alkupäivällä se voi päättyä viimeistään {}.", latest_end.format("%-d.%-m.%Y"))]
    FiscalYearTooLong {
        start_date: NaiveDate,
        end_date: NaiveDate,
        latest_end: NaiveDate,
    },

    #[error("Summa '{0}' ei kelpaa. Kirjoita se muodossa 12,50.")]
    InvalidMoney(String),

    #[error("Summassa {0} on yli kaksi desimaalia.")]
    ExcessivePrecision(Decimal),

    #[error("Summa {0} on liian suuri. Suurin summa on 999 999 999 999,99 €.")]
    AmountOutOfRange(Decimal),

    #[error("Tiedosto '{0}' ei kelpaa kuitiksi. Vain PDF-, JPEG- ja PNG-tiedostot käyvät.")]
    UnsupportedReceiptMimeType(String),

    #[error(
        "Kuitin tiedostonimessä '{0}' on merkkejä, jotka eivät kelpaa. Nimeä tiedosto uudelleen."
    )]
    InvalidReceiptFilename(String),

    #[error("Kuitin '{filename}' sisältö ei ole sen tiedostotyypin mukainen ({expected_mime}).")]
    InvalidReceiptContent {
        filename: String,
        expected_mime: String,
    },

    #[error("Kuitti '{filename}' on liian suuri ({byte_size} tavua, enintään {max_bytes} tavua).")]
    ReceiptTooLarge {
        filename: String,
        byte_size: usize,
        max_bytes: usize,
    },

    #[error("Tilinumero '{0}' ei kelpaa. Siinä voi olla 1–16 kirjainta (a–z), numeroa, väliviivaa tai alaviivaa.")]
    InvalidAccountCode(String),

    #[error("Tilin nimi puuttuu.")]
    EmptyAccountName,

    #[error("Tili '{0}' on jo tilikartassa.")]
    DuplicateAccountCode(String),

    #[error("Tili '{0}' ei voi olla oma ylätilinsä.")]
    SelfParentAccount(String),

    #[error("Tili '{0}' on otsikko, joten sillä ei voi olla ALV-koodia.")]
    HeadingAccountDefaultVat(String),

    #[error("Otsikon '{0}' alla on tilejä, joten sitä ei voi muuttaa tavalliseksi tiliksi. Siirrä tilit ensin toisen otsikon alle.")]
    HeadingWithAccounts(String),

    #[error("Raporttiryhmä '{report_group}' ei sovi tilityypille '{account_type}'.")]
    IncompatibleReportGroup {
        account_type: String,
        report_group: String,
    },

    #[error("Viitenumero tai sen perusosa '{0}' ei kelpaa. Perusosassa on 3–19 numeroa, ja viitenumeron lopussa on lisäksi tarkistusnumero.")]
    InvalidFinnishReference(String),

    #[error("RF-viite '{0}' ei kelpaa. Siinä on RF, kaksi tarkistusnumeroa ja viitenumero.")]
    InvalidRfReference(String),

    #[error("IBAN-tilinumero '{0}' ei kelpaa. Suomalaisessa tilinumerossa on FI ja 16 numeroa, esim. FI21 1234 5600 0007 85. Tarkista numerot.")]
    InvalidFinnishIban(String),

    #[error("Virtuaaliviivakoodia ei voi tehdä: {0}")]
    InvalidVirtualBarcode(String),

    #[error("Viivakoodia ei voi tehdä: {0}")]
    InvalidBarcodeData(String),

    #[error("palkkamaksun täsmäytys: {0}")]
    InvalidPayrollMatch(String),

    #[error("ALV-tunnus '{0}' ei ala tunnetulla maatunnuksella. Kirjoita se maatunnuksen kanssa, esim. FI12345671.")]
    UnknownVatIdCountry(String),

    #[error("ALV-tunnus '{vat_id}' ei ole oikeaa muotoa. Oikea muoto: {expected}.")]
    InvalidVatId { vat_id: String, expected: String },

    #[error("ALV-tunnuksen '{0}' tarkistusnumero on väärä. Suomalaisessa ALV-tunnuksessa on FI ja Y-tunnuksen numerot, esim. FI12345671.")]
    VatIdCheckDigit(String),

    #[error("Y-tunnus '{0}' ei ole oikeaa muotoa. Oikea muoto on seitsemän numeroa, väliviiva ja tarkistusnumero, esim. 1234567-1.")]
    InvalidBusinessId(String),

    #[error("Y-tunnuksen '{0}' tarkistusnumero on väärä. Tarkista numerot.")]
    BusinessIdCheckDigit(String),

    #[error("BIC-koodi '{0}' ei kelpaa. Siinä on 8 tai 11 merkkiä ja maatunnus, esim. NDEAFIHH.")]
    InvalidBic(String),

    #[error("Viivästyskorko '{0}' ei kelpaa. Kirjoita korko prosentteina väliltä 0–100, esim. 10 tai 10,5. Jos jätät sen tyhjäksi, laskussa lukee, että viivästyskorko on korkolain mukainen.")]
    InvalidLateInterest(String),

    /// A whole sentence for the user.
    #[error("{0}")]
    InvalidInvoice(String),

    /// A whole sentence for the user.
    #[error("{0}")]
    InvalidReportTemplate(String),

    /// A whole sentence for the user. Never repeats texts from the claim, which may come from a
    /// receipt package.
    #[error("{0}")]
    InvalidTravelClaim(String),
}
