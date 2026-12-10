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

/// Finnish housing company (*Asunto-osakeyhtiö*) chart of accounts.
pub fn accounts() -> Vec<Account> {
    use AccountType::{Asset, Equity, Expense, Liability, Revenue};
    use ReportGroup::{
        CashAndBank, Depreciation, FinancialIncomeAndExpenses, FixedAssets, LongTermLiabilities,
        MaterialsAndServices, OtherOperatingExpenses, OtherOperatingIncome, PersonnelExpenses,
        Receivables, ShortTermLiabilities,
    };
    vec![
        // 1000 VASTAAVAA
        h("1000", "VASTAAVAA", Asset, None, FixedAssets),
        h("1100", "Pysyvät vastaavat", Asset, Some("1000"), FixedAssets),
        a("1110", "Maa- ja vesialueet (Tontti)", Asset, "1100", None, FixedAssets),
        a("1120", "Rakennukset ja rakennelmat", Asset, "1100", None, FixedAssets),
        a("1160", "Koneet ja kalusto", Asset, "1100", None, FixedAssets),

        h("1700", "Saamiset", Asset, Some("1000"), Receivables),
        a("1701", "Vastikesaamiset", Asset, "1700", None, Receivables),
        a("1705", "Vuokrasaamiset ja käyttökorvaussaamiset", Asset, "1700", None, Receivables),
        a("1763", "Arvonlisäverosaaminen", Asset, "1700", None, Receivables),
        a("1810", "Siirtosaamiset", Asset, "1700", None, Receivables),

        h("1900", "Rahat ja pankkisaamiset", Asset, Some("1000"), CashAndBank),
        a("1910", "Hoitotili (Pankkitili)", Asset, "1900", None, CashAndBank),
        a("1920", "Korjaus- / Säästötili", Asset, "1900", None, CashAndBank),

        // 2000 VASTATTAVAA
        h("2000", "VASTATTAVAA", Equity, None, ReportGroup::Equity),
        a("2001", "Osakepääoma", Equity, "2000", None, ReportGroup::Equity),
        a("2110", "Rakennusrahasto", Equity, "2000", None, ReportGroup::Equity),
        a("2120", "Lainalyhennysrahasto", Equity, "2000", None, ReportGroup::Equity),
        a("2280", "Edellisten tilikausien voitto (tappio)", Equity, "2000", None, ReportGroup::Equity),
        a("2370", "Tilikauden voitto (tappio)", Equity, "2000", None, ReportGroup::Equity),

        h("2600", "Pitkäaikainen vieras pääoma", Liability, Some("2000"), LongTermLiabilities),
        a("2620", "Taloyhtiölainat rahoituslaitoksilta", Liability, "2600", None, LongTermLiabilities),

        h("2800", "Lyhytaikainen vieras pääoma", Liability, Some("2000"), ShortTermLiabilities),
        a("2871", "Ostovelat", Liability, "2800", None, ShortTermLiabilities),
        a("2880", "Ennakkovastikkeet", Liability, "2800", None, ShortTermLiabilities),
        a("2939", "Arvonlisäverovelka", Liability, "2800", None, ShortTermLiabilities),
        a("2960", "Siirtovelat", Liability, "2800", None, ShortTermLiabilities),
        a("2990", "Selvittelytili", Liability, "2800", None, ShortTermLiabilities),

        // 3000 KIINTEISTÖN TUOTOT
        h("3000H", "KIINTEISTÖN TUOTOT", Revenue, None, ReportGroup::Revenue),
        a("3000", "Hoitovastikkeet", Revenue, "3000H", Some("VEROTON"), ReportGroup::Revenue),
        a("3010", "Rahoitusvastikkeet (Pääomavastikkeet)", Revenue, "3000H", Some("VEROTON"), ReportGroup::Revenue),
        a("3020", "Vesimaksut", Revenue, "3000H", Some("VEROTON"), ReportGroup::Revenue),
        a("3030", "Sauna-, pesutupa- ja autopaikkamaksut", Revenue, "3000H", Some("VEROTON"), ReportGroup::Revenue),
        a("3100", "Vuokratuotot (liikehuoneistot / asunnot)", Revenue, "3000H", Some("VEROTON"), OtherOperatingIncome),
        a("3200", "Muut kiinteistön tuotot", Revenue, "3000H", Some("VEROTON"), OtherOperatingIncome),

        // 4000 KIINTEISTÖN HOITOKULUT
        h("4000H", "KIINTEISTÖN HOITOKULUT", Expense, None, OtherOperatingExpenses),
        a("4000", "Hallinto ja isännöinti", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4100", "Kiinteistönhoito, huolto ja siivous", Expense, "4000H", Some("VEROTON"), MaterialsAndServices),
        a("4200", "Lämmitys (kaukolämpö / maalämpö)", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4300", "Vesi ja jätevesi", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4400", "Kiinteistösähkö", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4500", "Jätehuolto", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4600", "Vahinkovakuutukset", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4700", "Tonttivuokra", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4800", "Kiinteistövero", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),
        a("4900", "Korjaukset ja kunnossapito", Expense, "4000H", Some("VEROTON"), MaterialsAndServices),
        a("4950", "Muut hoitokulut ja pankkimaksut", Expense, "4000H", Some("VEROTON"), OtherOperatingExpenses),

        // 5000 HENKILÖSTÖ- JA HALLITUSPALKKIOT
        h("5000H", "HENKILÖSTÖKULUT JA PALKKIOT", Expense, None, PersonnelExpenses),
        a("5000", "Hallituksen ja toiminnantarkastajan palkkiot", Expense, "5000H", Some("VEROTON"), PersonnelExpenses),

        // 6800 POISTOT
        h("6800H", "POISTOT", Expense, None, Depreciation),
        a("6810", "Rakennusten poistot", Expense, "6800H", Some("VEROTON"), Depreciation),

        // 9000 RAHOITUSTUOTOT JA -KULUT
        h("9000H", "RAHOITUSTUOTOT JA -KULUT", Expense, None, FinancialIncomeAndExpenses),
        a("9050", "Korkotuotot", Revenue, "9000H", Some("VEROTON"), FinancialIncomeAndExpenses),
        a("9500", "Taloyhtiölainojen korot ja rahoituskulut", Expense, "9000H", Some("VEROTON"), FinancialIncomeAndExpenses),
    ]
}
