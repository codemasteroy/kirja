use kirja_core::{Account, AccountType, ReportGroup};

fn h(code: &str, name: &str, ty: AccountType, parent: Option<&str>, rg: ReportGroup) -> Account {
    Account {
        code: code.into(),
        name: name.into(),
        account_type: ty,
        parent_code: parent.map(Into::into),
        is_heading: true,
        default_vat_code: None,
        report_group: rg,
        is_active: true,
    }
}

fn a(
    code: &str,
    name: &str,
    ty: AccountType,
    parent: &str,
    vat: Option<&str>,
    rg: ReportGroup,
) -> Account {
    Account {
        code: code.into(),
        name: name.into(),
        account_type: ty,
        parent_code: Some(parent.into()),
        is_heading: false,
        default_vat_code: vat.map(Into::into),
        report_group: rg,
        is_active: true,
    }
}

/// Finnish registered association (*Rekisteröity yhdistys ry*) chart of accounts.
pub fn accounts() -> Vec<Account> {
    use AccountType::{Asset, Equity, Expense, Liability, Revenue};
    use ReportGroup::{
        CashAndBank, Depreciation, FinancialIncomeAndExpenses, FixedAssets, MaterialsAndServices,
        OtherOperatingExpenses, OtherOperatingIncome, PersonnelExpenses, Receivables,
        ShortTermLiabilities,
    };
    vec![
        // 1000 VASTAAVAA
        h("1000", "VASTAAVAA", Asset, None, FixedAssets),
        h("1100", "Pysyvät vastaavat", Asset, Some("1000"), FixedAssets),
        a("1160", "Kalusto ja laitteet", Asset, "1100", None, FixedAssets),
        h("1700", "Saamiset", Asset, Some("1000"), Receivables),
        a("1701", "Jäsenmaksu- ja osallistumissaamiset", Asset, "1700", None, Receivables),
        a("1763", "Arvonlisäverosaaminen", Asset, "1700", None, Receivables),
        a("1810", "Siirtosaamiset", Asset, "1700", None, Receivables),
        h("1900", "Rahat ja pankkisaamiset", Asset, Some("1000"), CashAndBank),
        a("1901", "Käteiskassa", Asset, "1900", None, CashAndBank),
        a("1910", "Yhdistyksen pankkitili", Asset, "1900", None, CashAndBank),

        // 2000 VASTATTAVAA
        h("2000", "VASTATTAVAA", Equity, None, ReportGroup::Equity),
        a("2010", "Oma pääoma / Edellisten tilikausien ylijäämä (alijäämä)", Equity, "2000", None, ReportGroup::Equity),
        a("2370", "Tilikauden ylijäämä (alijäämä)", Equity, "2000", None, ReportGroup::Equity),
        h("2800", "Lyhytaikainen vieras pääoma", Liability, Some("2000"), ShortTermLiabilities),
        a("2871", "Ostovelat", Liability, "2800", None, ShortTermLiabilities),
        a("2939", "Arvonlisäverovelka", Liability, "2800", None, ShortTermLiabilities),
        a("2960", "Siirtovelat", Liability, "2800", None, ShortTermLiabilities),
        a("2990", "Selvittelytili", Liability, "2800", None, ShortTermLiabilities),

        // 3000 VARSINAISEN TOIMINNAN TUOTOT
        h("3000H", "VARSINAINEN TOIMINTA — TUOTOT", Revenue, None, ReportGroup::Revenue),
        a("3000", "Osallistumis- ja kurssimaksut", Revenue, "3000H", Some("VEROTON"), ReportGroup::Revenue),
        a("3100", "Tapahtumatuotot ja lipunmyynti", Revenue, "3000H", Some("VEROTON"), ReportGroup::Revenue),
        a("3200", "Julkaisu- ja materiaalimyynnit", Revenue, "3000H", Some("VEROTON"), ReportGroup::Revenue),

        // 3500 VARAINHANKINTA & AVUSTUKSET
        h("3500H", "VARAINHANKINTA JA YLEISAVUSTUKSET", Revenue, None, OtherOperatingIncome),
        a("3500", "Jäsenmaksut", Revenue, "3500H", Some("VEROTON"), OtherOperatingIncome),
        a("3600", "Lahjoitukset ja sponsorointi", Revenue, "3500H", Some("VEROTON"), OtherOperatingIncome),
        a("3700", "Yleisavustukset (kunta / valtio / säätiöt)", Revenue, "3500H", Some("VEROTON"), OtherOperatingIncome),

        // 4000 VARSINAISEN TOIMINNAN KULUT
        h("4000H", "VARSINAINEN TOIMINTA — KULUT", Expense, None, MaterialsAndServices),
        a("4000", "Tapahtuma- ja toimintakulut", Expense, "4000H", Some("VEROTON"), MaterialsAndServices),
        a("4100", "Tarvikkeet ja tarjoilut", Expense, "4000H", Some("VEROTON"), MaterialsAndServices),
        a("4200", "Tilavuokrat (tapahtumat ja kokoukset)", Expense, "4000H", Some("VEROTON"), MaterialsAndServices),

        // 5000 HENKILÖSTÖ- JA PALKKIOKULUT
        h("5000H", "HENKILÖSTÖ- JA PALKKIOKULUT", Expense, None, PersonnelExpenses),
        a("5000", "Palkat ja luennoitsijapalkkiot", Expense, "5000H", Some("VEROTON"), PersonnelExpenses),
        a("5100", "Henkilösivukulut", Expense, "5000H", Some("VEROTON"), PersonnelExpenses),

        // 6800 POISTOT
        h("6800H", "POISTOT", Expense, None, Depreciation),
        a("6850", "Kalustopoistot", Expense, "6800H", Some("VEROTON"), Depreciation),

        // 7000 HALLINTO- JA MUUT KULUT
        h("7000H", "HALLINTO- JA MUUT KULUT", Expense, None, OtherOperatingExpenses),
        a("7100", "Kokous- ja hallintokulut", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),
        a("7200", "Viestintä, verkkosivut ja IT-kulut", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),
        a("7300", "Pankki- ja maksuliikennemaksut", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),
        a("7400", "Vakuutukset ja jäsenmaksut kattojärjestöille", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),
        a("7500", "Matkakorvaukset ja kulukorvaukset", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),
        a("7900", "Muut kulut", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),

        // 9000 RAHOITUSTUOTOT JA -KULUT
        h("9000H", "SIJOITUS- JA RAHOITUSTOIMINTA", Expense, None, FinancialIncomeAndExpenses),
        a("9050", "Korko- ja sijoitustuotot", Revenue, "9000H", Some("VEROTON"), FinancialIncomeAndExpenses),
        a("9500", "Korko- ja rahoituskulut", Expense, "9000H", Some("VEROTON"), FinancialIncomeAndExpenses),
    ]
}
