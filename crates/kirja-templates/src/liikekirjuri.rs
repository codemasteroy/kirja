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

/// Finnish *Liikekirjuri*-inspired chart of accounts for limited companies (*Oy*) and sole proprietors (*Tmi*).
pub fn accounts() -> Vec<Account> {
    use AccountType::{Asset, Equity, Expense, Liability, Revenue};
    use ReportGroup::{
        CashAndBank, Depreciation, FinancialIncomeAndExpenses, FixedAssets, IncomeTaxes, Inventory,
        LongTermLiabilities, MaterialsAndServices, OtherOperatingExpenses, OtherOperatingIncome,
        PersonnelExpenses, Receivables, ShortTermLiabilities,
    };
    vec![
        // 1000 VASTAAVAA (Assets)
        h("1000", "VASTAAVAA", Asset, None, FixedAssets),
        h("1100", "Pysyvät vastaavat", Asset, Some("1000"), FixedAssets),
        a("1120", "Aineettomat oikeudet ja ohjelmistot", Asset, "1100", None, FixedAssets),
        a("1160", "Koneet ja kalusto", Asset, "1100", None, FixedAssets),
        a("1210", "Osakkeet ja osuudet", Asset, "1100", None, FixedAssets),

        h("1500", "Vaihto-omaisuus", Asset, Some("1000"), Inventory),
        a("1510", "Tavarat ja varasto", Asset, "1500", None, Inventory),

        h("1700", "Saamiset", Asset, Some("1000"), Receivables),
        a("1701", "Myyntisaamiset", Asset, "1700", None, Receivables),
        a("1763", "Arvonlisäverosaaminen", Asset, "1700", None, Receivables),
        a("1810", "Siirtosaamiset", Asset, "1700", None, Receivables),

        h("1900", "Rahat ja pankkisaamiset", Asset, Some("1000"), CashAndBank),
        a("1901", "Kassa", Asset, "1900", None, CashAndBank),
        a("1910", "Pankkitili", Asset, "1900", None, CashAndBank),
        a("1920", "Pankkitili 2 / Säästötili", Asset, "1900", None, CashAndBank),

        // 2000 VASTATTAVAA (Equity & Liabilities)
        h("2000", "VASTATTAVAA", Equity, None, ReportGroup::Equity),
        a("2001", "Osakepääoma", Equity, "2000", None, ReportGroup::Equity),
        a("2250", "Sijoitetun vapaan oman pääoman rahasto (SVOP)", Equity, "2000", None, ReportGroup::Equity),
        a("2280", "Edellisten tilikausien voitto (tappio)", Equity, "2000", None, ReportGroup::Equity),
        a("2360", "Yksityissijoitukset rahana (Tmi)", Equity, "2000", None, ReportGroup::Equity),
        a("2365", "Yksityisnostot rahana (Tmi)", Equity, "2000", None, ReportGroup::Equity),
        a("2370", "Tilikauden voitto (tappio)", Equity, "2000", None, ReportGroup::Equity),

        h("2600", "Pitkäaikainen vieras pääoma", Liability, Some("2000"), LongTermLiabilities),
        a("2620", "Lainat rahoituslaitoksilta", Liability, "2600", None, LongTermLiabilities),

        h("2800", "Lyhytaikainen vieras pääoma", Liability, Some("2000"), ShortTermLiabilities),
        a("2871", "Ostovelat", Liability, "2800", None, ShortTermLiabilities),
        a("2921", "Ennakonpidätysvelka", Liability, "2800", None, ShortTermLiabilities),
        a("2922", "Sairausvakuutusmaksuvelka", Liability, "2800", None, ShortTermLiabilities),
        a("2939", "Arvonlisäverovelka", Liability, "2800", None, ShortTermLiabilities),
        a("2940", "Tilitettävä arvonlisävero (Verotili)", Liability, "2800", None, ShortTermLiabilities),
        a("2960", "Siirtovelat", Liability, "2800", None, ShortTermLiabilities),
        a("2990", "Selvittelytili", Liability, "2800", None, ShortTermLiabilities),

        // 3000 LIIKEVAIHTO JA TUOTOT (Revenue)
        h("3000H", "LIIKEVAIHTO JA TUOTOT", Revenue, None, ReportGroup::Revenue),
        a("3000", "Myynti 25,5 %", Revenue, "3000H", Some("ALV255"), ReportGroup::Revenue),
        a("3010", "Myynti 14 %", Revenue, "3000H", Some("ALV14"), ReportGroup::Revenue),
        a("3020", "Myynti 10 %", Revenue, "3000H", Some("ALV10"), ReportGroup::Revenue),
        a("3100", "Veroton myynti 0 %", Revenue, "3000H", Some("ALV0"), ReportGroup::Revenue),
        a("3300", "EU-palvelumyynti (käännetty ALV)", Revenue, "3000H", Some("ALV0"), ReportGroup::Revenue),
        a("3900", "Liiketoiminnan muut tuotot", Revenue, "3000H", Some("VEROTON"), OtherOperatingIncome),

        // 4000 MATERIAALIT JA PALVELUT (Materials & Services)
        h("4000H", "MATERIAALIT JA PALVELUT", Expense, None, MaterialsAndServices),
        a("4000", "Ostot 25,5 %", Expense, "4000H", Some("OSTO255"), MaterialsAndServices),
        a("4010", "Ostot 14 %", Expense, "4000H", Some("OSTO14"), MaterialsAndServices),
        a("4020", "Ostot 10 %", Expense, "4000H", Some("OSTO10"), MaterialsAndServices),
        a("4100", "EU-palvelu- ja tavaraostot (käännetty ALV)", Expense, "4000H", Some("EU-OSTO255"), MaterialsAndServices),
        a("4450", "Ulkopuoliset palvelut / Alihankinta", Expense, "4000H", Some("OSTO255"), MaterialsAndServices),

        // 5000 HENKILÖSTÖKULUT (Personnel)
        h("5000H", "HENKILÖSTÖKULUT", Expense, None, PersonnelExpenses),
        a("5000", "Palkat ja palkkiot", Expense, "5000H", Some("VEROTON"), PersonnelExpenses),
        a("6130", "Eläkevakuutusmaksut (TyEL / YEL)", Expense, "5000H", Some("VEROTON"), PersonnelExpenses),
        a("6300", "Muut henkilösivukulut", Expense, "5000H", Some("VEROTON"), PersonnelExpenses),

        // 6800 POISTOT (Depreciation)
        h("6800H", "POISTOT JA ARVONALENTUMISET", Expense, None, Depreciation),
        a("6850", "Poistot koneista ja kalustosta", Expense, "6800H", Some("VEROTON"), Depreciation),

        // 7000 LIIKETOIMINNAN MUUT KULUT (Other Operating Expenses)
        h("7000H", "LIIKETOIMINNAN MUUT KULUT", Expense, None, OtherOperatingExpenses),
        a("7230", "Toimitilavuokrat", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("7410", "Sähkö, vesi ja lämmitys", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("7650", "Pienhankinnat ja työvälineet", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("7750", "IT-laitteet ja ohjelmistopalvelut (SaaS)", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("7800", "Matkakulut ja päivärahat", Expense, "7000H", Some("OSTO10"), OtherOperatingExpenses),
        a("8000", "Markkinointi ja mainonta", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("8300", "Taloushallinto- ja tilintarkastuspalvelut", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("8420", "Pankki- ja maksuliikennemaksut", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),
        a("8520", "Vakuutusmaksut", Expense, "7000H", Some("VEROTON"), OtherOperatingExpenses),
        a("8560", "Puhelin- ja tietoliikennekulut", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("8600", "Toimistotarvikkeet ja posti", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),
        a("8790", "Muut liiketoiminnan kulut", Expense, "7000H", Some("OSTO255"), OtherOperatingExpenses),

        // 9000 RAHOITUSTUOTOT JA -KULUT (Financial items)
        h("9000H", "RAHOITUSTUOTOT JA -KULUT", Expense, None, FinancialIncomeAndExpenses),
        a("9050", "Korkotuotot", Revenue, "9000H", Some("VEROTON"), FinancialIncomeAndExpenses),
        a("9500", "Korkokulut ja muut rahoituskulut", Expense, "9000H", Some("VEROTON"), FinancialIncomeAndExpenses),

        // 9900 TULOVEROT (Income taxes)
        h("9900H", "TULOVEROT", Expense, None, IncomeTaxes),
        a("9910", "Tilikauden tuloverot", Expense, "9900H", Some("VEROTON"), IncomeTaxes),
    ]
}
