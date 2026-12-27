//! Countries of buyers: ISO 3166-1 codes, names in the invoice languages, and EU membership.

use crate::InvoiceLanguage;

/// A country with its ISO 3166-1 alpha-2 code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Country {
    pub code: &'static str,
    pub name_fi: &'static str,
    pub name_en: &'static str,
    pub name_sv: &'static str,
}

impl Country {
    pub fn name(&self, language: InvoiceLanguage) -> &'static str {
        match language {
            InvoiceLanguage::Fi => self.name_fi,
            InvoiceLanguage::En => self.name_en,
            InvoiceLanguage::Sv => self.name_sv,
        }
    }

    /// Member state of the European Union.
    pub fn is_eu(&self) -> bool {
        EU_CODES.contains(&self.code)
    }
}

const EU_CODES: &[&str] = &[
    "AT", "BE", "BG", "CY", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GR", "HR", "HU", "IE", "IT",
    "LT", "LU", "LV", "MT", "NL", "PL", "PT", "RO", "SE", "SI", "SK",
];

/// Other names that people write, in lower case.
const ALIASES: &[(&str, &str)] = &[
    ("eesti", "EE"),
    ("deutschland", "DE"),
    ("holland", "NL"),
    ("hollanti", "NL"),
    ("czech republic", "CZ"),
    ("el", "GR"),
    ("uk", "GB"),
    ("great britain", "GB"),
    ("englanti", "GB"),
    ("usa", "US"),
    ("united states of america", "US"),
    ("turkey", "TR"),
];

/// Find a country by its ISO code or its name in Finnish, English or Swedish.
///
/// `None` means that the text is not recognized. Never treat that as Finland.
pub fn find_country(text: &str) -> Option<&'static Country> {
    let wanted = text.trim().to_lowercase();
    let code = ALIASES.iter().find(|(name, _)| *name == wanted);
    COUNTRIES.iter().find(|c| match code {
        Some((_, code)) => c.code == *code,
        None => [c.code, c.name_fi, c.name_en, c.name_sv]
            .iter()
            .any(|name| name.to_lowercase() == wanted),
    })
}

const fn c(
    code: &'static str,
    name_fi: &'static str,
    name_en: &'static str,
    name_sv: &'static str,
) -> Country {
    Country {
        code,
        name_fi,
        name_en,
        name_sv,
    }
}

/// All ISO 3166-1 countries by code. The names are from Unicode CLDR.
#[rustfmt::skip]
pub const COUNTRIES: &[Country] = &[
    c("AD", "Andorra", "Andorra", "Andorra"),
    c("AE", "Arabiemiirikunnat", "United Arab Emirates", "Förenade Arabemiraten"),
    c("AF", "Afganistan", "Afghanistan", "Afghanistan"),
    c("AG", "Antigua ja Barbuda", "Antigua & Barbuda", "Antigua och Barbuda"),
    c("AI", "Anguilla", "Anguilla", "Anguilla"),
    c("AL", "Albania", "Albania", "Albanien"),
    c("AM", "Armenia", "Armenia", "Armenien"),
    c("AO", "Angola", "Angola", "Angola"),
    c("AQ", "Antarktis", "Antarctica", "Antarktis"),
    c("AR", "Argentiina", "Argentina", "Argentina"),
    c("AS", "Amerikan Samoa", "American Samoa", "Amerikanska Samoa"),
    c("AT", "Itävalta", "Austria", "Österrike"),
    c("AU", "Australia", "Australia", "Australien"),
    c("AW", "Aruba", "Aruba", "Aruba"),
    c("AX", "Ahvenanmaa", "Åland Islands", "Åland"),
    c("AZ", "Azerbaidžan", "Azerbaijan", "Azerbajdzjan"),
    c("BA", "Bosnia ja Hertsegovina", "Bosnia & Herzegovina", "Bosnien och Hercegovina"),
    c("BB", "Barbados", "Barbados", "Barbados"),
    c("BD", "Bangladesh", "Bangladesh", "Bangladesh"),
    c("BE", "Belgia", "Belgium", "Belgien"),
    c("BF", "Burkina Faso", "Burkina Faso", "Burkina Faso"),
    c("BG", "Bulgaria", "Bulgaria", "Bulgarien"),
    c("BH", "Bahrain", "Bahrain", "Bahrain"),
    c("BI", "Burundi", "Burundi", "Burundi"),
    c("BJ", "Benin", "Benin", "Benin"),
    c("BL", "Saint-Barthélemy", "St. Barthélemy", "S:t Barthélemy"),
    c("BM", "Bermuda", "Bermuda", "Bermuda"),
    c("BN", "Brunei", "Brunei", "Brunei"),
    c("BO", "Bolivia", "Bolivia", "Bolivia"),
    c("BQ", "Karibian Alankomaat", "Caribbean Netherlands", "Karibiska Nederländerna"),
    c("BR", "Brasilia", "Brazil", "Brasilien"),
    c("BS", "Bahama", "Bahamas", "Bahamas"),
    c("BT", "Bhutan", "Bhutan", "Bhutan"),
    c("BV", "Bouvet'nsaari", "Bouvet Island", "Bouvetön"),
    c("BW", "Botswana", "Botswana", "Botswana"),
    c("BY", "Valko-Venäjä", "Belarus", "Belarus"),
    c("BZ", "Belize", "Belize", "Belize"),
    c("CA", "Kanada", "Canada", "Kanada"),
    c("CC", "Kookossaaret (Keelingsaaret)", "Cocos (Keeling) Islands", "Kokosöarna"),
    c("CD", "Kongon demokraattinen tasavalta", "Congo - Kinshasa", "Kongo-Kinshasa"),
    c("CF", "Keski-Afrikan tasavalta", "Central African Republic", "Centralafrikanska republiken"),
    c("CG", "Kongon tasavalta", "Congo - Brazzaville", "Kongo-Brazzaville"),
    c("CH", "Sveitsi", "Switzerland", "Schweiz"),
    c("CI", "Norsunluurannikko", "Côte d'Ivoire", "Elfenbenskusten"),
    c("CK", "Cookinsaaret", "Cook Islands", "Cooköarna"),
    c("CL", "Chile", "Chile", "Chile"),
    c("CM", "Kamerun", "Cameroon", "Kamerun"),
    c("CN", "Kiina", "China", "Kina"),
    c("CO", "Kolumbia", "Colombia", "Colombia"),
    c("CR", "Costa Rica", "Costa Rica", "Costa Rica"),
    c("CU", "Kuuba", "Cuba", "Kuba"),
    c("CV", "Kap Verde", "Cape Verde", "Kap Verde"),
    c("CW", "Curaçao", "Curaçao", "Curaçao"),
    c("CX", "Joulusaari", "Christmas Island", "Julön"),
    c("CY", "Kypros", "Cyprus", "Cypern"),
    c("CZ", "Tšekki", "Czechia", "Tjeckien"),
    c("DE", "Saksa", "Germany", "Tyskland"),
    c("DJ", "Djibouti", "Djibouti", "Djibouti"),
    c("DK", "Tanska", "Denmark", "Danmark"),
    c("DM", "Dominica", "Dominica", "Dominica"),
    c("DO", "Dominikaaninen tasavalta", "Dominican Republic", "Dominikanska republiken"),
    c("DZ", "Algeria", "Algeria", "Algeriet"),
    c("EC", "Ecuador", "Ecuador", "Ecuador"),
    c("EE", "Viro", "Estonia", "Estland"),
    c("EG", "Egypti", "Egypt", "Egypten"),
    c("EH", "Länsi-Sahara", "Western Sahara", "Västsahara"),
    c("ER", "Eritrea", "Eritrea", "Eritrea"),
    c("ES", "Espanja", "Spain", "Spanien"),
    c("ET", "Etiopia", "Ethiopia", "Etiopien"),
    c("FI", "Suomi", "Finland", "Finland"),
    c("FJ", "Fidži", "Fiji", "Fiji"),
    c("FK", "Falklandinsaaret", "Falkland Islands", "Falklandsöarna"),
    c("FM", "Mikronesia", "Micronesia", "Mikronesien"),
    c("FO", "Färsaaret", "Faroe Islands", "Färöarna"),
    c("FR", "Ranska", "France", "Frankrike"),
    c("GA", "Gabon", "Gabon", "Gabon"),
    c("GB", "Iso-Britannia", "United Kingdom", "Storbritannien"),
    c("GD", "Grenada", "Grenada", "Grenada"),
    c("GE", "Georgia", "Georgia", "Georgien"),
    c("GF", "Ranskan Guayana", "French Guiana", "Franska Guyana"),
    c("GG", "Guernsey", "Guernsey", "Guernsey"),
    c("GH", "Ghana", "Ghana", "Ghana"),
    c("GI", "Gibraltar", "Gibraltar", "Gibraltar"),
    c("GL", "Grönlanti", "Greenland", "Grönland"),
    c("GM", "Gambia", "Gambia", "Gambia"),
    c("GN", "Guinea", "Guinea", "Guinea"),
    c("GP", "Guadeloupe", "Guadeloupe", "Guadeloupe"),
    c("GQ", "Päiväntasaajan Guinea", "Equatorial Guinea", "Ekvatorialguinea"),
    c("GR", "Kreikka", "Greece", "Grekland"),
    c("GS", "Etelä-Georgia ja Eteläiset Sandwichinsaaret", "South Georgia & South Sandwich Islands", "Sydgeorgien och Sydsandwichöarna"),
    c("GT", "Guatemala", "Guatemala", "Guatemala"),
    c("GU", "Guam", "Guam", "Guam"),
    c("GW", "Guinea-Bissau", "Guinea-Bissau", "Guinea-Bissau"),
    c("GY", "Guyana", "Guyana", "Guyana"),
    c("HK", "Hongkong", "Hong Kong", "Hongkong"),
    c("HM", "Heard ja McDonaldinsaaret", "Heard & McDonald Islands", "Heardön och McDonaldöarna"),
    c("HN", "Honduras", "Honduras", "Honduras"),
    c("HR", "Kroatia", "Croatia", "Kroatien"),
    c("HT", "Haiti", "Haiti", "Haiti"),
    c("HU", "Unkari", "Hungary", "Ungern"),
    c("ID", "Indonesia", "Indonesia", "Indonesien"),
    c("IE", "Irlanti", "Ireland", "Irland"),
    c("IL", "Israel", "Israel", "Israel"),
    c("IM", "Mansaari", "Isle of Man", "Isle of Man"),
    c("IN", "Intia", "India", "Indien"),
    c("IO", "Brittiläinen Intian valtameren alue", "British Indian Ocean Territory", "Brittiska territoriet i Indiska oceanen"),
    c("IQ", "Irak", "Iraq", "Irak"),
    c("IR", "Iran", "Iran", "Iran"),
    c("IS", "Islanti", "Iceland", "Island"),
    c("IT", "Italia", "Italy", "Italien"),
    c("JE", "Jersey", "Jersey", "Jersey"),
    c("JM", "Jamaika", "Jamaica", "Jamaica"),
    c("JO", "Jordania", "Jordan", "Jordanien"),
    c("JP", "Japani", "Japan", "Japan"),
    c("KE", "Kenia", "Kenya", "Kenya"),
    c("KG", "Kirgisia", "Kyrgyzstan", "Kirgizistan"),
    c("KH", "Kambodža", "Cambodia", "Kambodja"),
    c("KI", "Kiribati", "Kiribati", "Kiribati"),
    c("KM", "Komorit", "Comoros", "Komorerna"),
    c("KN", "Saint Kitts ja Nevis", "St. Kitts & Nevis", "S:t Kitts och Nevis"),
    c("KP", "Pohjois-Korea", "North Korea", "Nordkorea"),
    c("KR", "Etelä-Korea", "South Korea", "Sydkorea"),
    c("KW", "Kuwait", "Kuwait", "Kuwait"),
    c("KY", "Caymansaaret", "Cayman Islands", "Caymanöarna"),
    c("KZ", "Kazakstan", "Kazakhstan", "Kazakstan"),
    c("LA", "Laos", "Laos", "Laos"),
    c("LB", "Libanon", "Lebanon", "Libanon"),
    c("LC", "Saint Lucia", "St. Lucia", "S:t Lucia"),
    c("LI", "Liechtenstein", "Liechtenstein", "Liechtenstein"),
    c("LK", "Sri Lanka", "Sri Lanka", "Sri Lanka"),
    c("LR", "Liberia", "Liberia", "Liberia"),
    c("LS", "Lesotho", "Lesotho", "Lesotho"),
    c("LT", "Liettua", "Lithuania", "Litauen"),
    c("LU", "Luxemburg", "Luxembourg", "Luxemburg"),
    c("LV", "Latvia", "Latvia", "Lettland"),
    c("LY", "Libya", "Libya", "Libyen"),
    c("MA", "Marokko", "Morocco", "Marocko"),
    c("MC", "Monaco", "Monaco", "Monaco"),
    c("MD", "Moldova", "Moldova", "Moldavien"),
    c("ME", "Montenegro", "Montenegro", "Montenegro"),
    c("MF", "Saint-Martin", "St. Martin", "Saint-Martin"),
    c("MG", "Madagaskar", "Madagascar", "Madagaskar"),
    c("MH", "Marshallinsaaret", "Marshall Islands", "Marshallöarna"),
    c("MK", "Pohjois-Makedonia", "North Macedonia", "Nordmakedonien"),
    c("ML", "Mali", "Mali", "Mali"),
    c("MM", "Myanmar (Burma)", "Myanmar (Burma)", "Myanmar (Burma)"),
    c("MN", "Mongolia", "Mongolia", "Mongoliet"),
    c("MO", "Macao", "Macao", "Macao"),
    c("MP", "Pohjois-Mariaanit", "Northern Mariana Islands", "Nordmarianerna"),
    c("MQ", "Martinique", "Martinique", "Martinique"),
    c("MR", "Mauritania", "Mauritania", "Mauretanien"),
    c("MS", "Montserrat", "Montserrat", "Montserrat"),
    c("MT", "Malta", "Malta", "Malta"),
    c("MU", "Mauritius", "Mauritius", "Mauritius"),
    c("MV", "Malediivit", "Maldives", "Maldiverna"),
    c("MW", "Malawi", "Malawi", "Malawi"),
    c("MX", "Meksiko", "Mexico", "Mexiko"),
    c("MY", "Malesia", "Malaysia", "Malaysia"),
    c("MZ", "Mosambik", "Mozambique", "Moçambique"),
    c("NA", "Namibia", "Namibia", "Namibia"),
    c("NC", "Uusi-Kaledonia", "New Caledonia", "Nya Kaledonien"),
    c("NE", "Niger", "Niger", "Niger"),
    c("NF", "Norfolkinsaari", "Norfolk Island", "Norfolkön"),
    c("NG", "Nigeria", "Nigeria", "Nigeria"),
    c("NI", "Nicaragua", "Nicaragua", "Nicaragua"),
    c("NL", "Alankomaat", "Netherlands", "Nederländerna"),
    c("NO", "Norja", "Norway", "Norge"),
    c("NP", "Nepal", "Nepal", "Nepal"),
    c("NR", "Nauru", "Nauru", "Nauru"),
    c("NU", "Niue", "Niue", "Niue"),
    c("NZ", "Uusi-Seelanti", "New Zealand", "Nya Zeeland"),
    c("OM", "Oman", "Oman", "Oman"),
    c("PA", "Panama", "Panama", "Panama"),
    c("PE", "Peru", "Peru", "Peru"),
    c("PF", "Ranskan Polynesia", "French Polynesia", "Franska Polynesien"),
    c("PG", "Papua-Uusi-Guinea", "Papua New Guinea", "Papua Nya Guinea"),
    c("PH", "Filippiinit", "Philippines", "Filippinerna"),
    c("PK", "Pakistan", "Pakistan", "Pakistan"),
    c("PL", "Puola", "Poland", "Polen"),
    c("PM", "Saint-Pierre ja Miquelon", "St. Pierre & Miquelon", "S:t Pierre och Miquelon"),
    c("PN", "Pitcairn", "Pitcairn Islands", "Pitcairnöarna"),
    c("PR", "Puerto Rico", "Puerto Rico", "Puerto Rico"),
    c("PS", "Palestiinalaisalue", "Palestinian Territories", "Palestinska territorierna"),
    c("PT", "Portugali", "Portugal", "Portugal"),
    c("PW", "Palau", "Palau", "Palau"),
    c("PY", "Paraguay", "Paraguay", "Paraguay"),
    c("QA", "Qatar", "Qatar", "Qatar"),
    c("RE", "Réunion", "Réunion", "Réunion"),
    c("RO", "Romania", "Romania", "Rumänien"),
    c("RS", "Serbia", "Serbia", "Serbien"),
    c("RU", "Venäjä", "Russia", "Ryssland"),
    c("RW", "Ruanda", "Rwanda", "Rwanda"),
    c("SA", "Saudi-Arabia", "Saudi Arabia", "Saudiarabien"),
    c("SB", "Salomonsaaret", "Solomon Islands", "Salomonöarna"),
    c("SC", "Seychellit", "Seychelles", "Seychellerna"),
    c("SD", "Sudan", "Sudan", "Sudan"),
    c("SE", "Ruotsi", "Sweden", "Sverige"),
    c("SG", "Singapore", "Singapore", "Singapore"),
    c("SH", "Saint Helena", "St. Helena", "S:t Helena"),
    c("SI", "Slovenia", "Slovenia", "Slovenien"),
    c("SJ", "Huippuvuoret ja Jan Mayen", "Svalbard & Jan Mayen", "Svalbard och Jan Mayen"),
    c("SK", "Slovakia", "Slovakia", "Slovakien"),
    c("SL", "Sierra Leone", "Sierra Leone", "Sierra Leone"),
    c("SM", "San Marino", "San Marino", "San Marino"),
    c("SN", "Senegal", "Senegal", "Senegal"),
    c("SO", "Somalia", "Somalia", "Somalia"),
    c("SR", "Suriname", "Suriname", "Surinam"),
    c("SS", "Etelä-Sudan", "South Sudan", "Sydsudan"),
    c("ST", "São Tomé ja Príncipe", "São Tomé & Príncipe", "São Tomé och Príncipe"),
    c("SV", "El Salvador", "El Salvador", "El Salvador"),
    c("SX", "Sint Maarten", "Sint Maarten", "Sint Maarten"),
    c("SY", "Syyria", "Syria", "Syrien"),
    c("SZ", "Eswatini", "Eswatini", "Eswatini"),
    c("TC", "Turks- ja Caicossaaret", "Turks & Caicos Islands", "Turks- och Caicosöarna"),
    c("TD", "Tšad", "Chad", "Tchad"),
    c("TF", "Ranskan eteläiset ja antarktiset alueet", "French Southern Territories", "Franska sydterritorierna"),
    c("TG", "Togo", "Togo", "Togo"),
    c("TH", "Thaimaa", "Thailand", "Thailand"),
    c("TJ", "Tadžikistan", "Tajikistan", "Tadzjikistan"),
    c("TK", "Tokelau", "Tokelau", "Tokelauöarna"),
    c("TL", "Itä-Timor", "Timor-Leste", "Östtimor"),
    c("TM", "Turkmenistan", "Turkmenistan", "Turkmenistan"),
    c("TN", "Tunisia", "Tunisia", "Tunisien"),
    c("TO", "Tonga", "Tonga", "Tonga"),
    c("TR", "Turkki", "Türkiye", "Turkiet"),
    c("TT", "Trinidad ja Tobago", "Trinidad & Tobago", "Trinidad och Tobago"),
    c("TV", "Tuvalu", "Tuvalu", "Tuvalu"),
    c("TW", "Taiwan", "Taiwan", "Taiwan"),
    c("TZ", "Tansania", "Tanzania", "Tanzania"),
    c("UA", "Ukraina", "Ukraine", "Ukraina"),
    c("UG", "Uganda", "Uganda", "Uganda"),
    c("UM", "Yhdysvaltain erillissaaret", "U.S. Outlying Islands", "USA:s yttre öar"),
    c("US", "Yhdysvallat", "United States", "USA"),
    c("UY", "Uruguay", "Uruguay", "Uruguay"),
    c("UZ", "Uzbekistan", "Uzbekistan", "Uzbekistan"),
    c("VA", "Vatikaani", "Vatican City", "Vatikanstaten"),
    c("VC", "Saint Vincent ja Grenadiinit", "St. Vincent & Grenadines", "S:t Vincent och Grenadinerna"),
    c("VE", "Venezuela", "Venezuela", "Venezuela"),
    c("VG", "Brittiläiset Neitsytsaaret", "British Virgin Islands", "Brittiska Jungfruöarna"),
    c("VI", "Yhdysvaltain Neitsytsaaret", "U.S. Virgin Islands", "Amerikanska Jungfruöarna"),
    c("VN", "Vietnam", "Vietnam", "Vietnam"),
    c("VU", "Vanuatu", "Vanuatu", "Vanuatu"),
    c("WF", "Wallis ja Futuna", "Wallis & Futuna", "Wallis- och Futunaöarna"),
    c("WS", "Samoa", "Samoa", "Samoa"),
    c("YE", "Jemen", "Yemen", "Jemen"),
    c("YT", "Mayotte", "Mayotte", "Mayotte"),
    c("ZA", "Etelä-Afrikka", "South Africa", "Sydafrika"),
    c("ZM", "Sambia", "Zambia", "Zambia"),
    c("ZW", "Zimbabwe", "Zimbabwe", "Zimbabwe"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_countries_by_code_and_old_names() {
        for (text, code) in [
            ("Suomi", "FI"),
            (" finland ", "FI"),
            ("se", "SE"),
            ("Sverige", "SE"),
            ("Eesti", "EE"),
            ("norge", "NO"),
            ("Deutschland", "DE"),
            ("ITÄVALTA", "AT"),
            ("Alankomaat", "NL"),
            ("EL", "GR"),
        ] {
            assert_eq!(find_country(text).map(|c| c.code), Some(code), "{text}");
        }
        for text in ["", "XX", "XI", "Atlantis", "Suomi Finland"] {
            assert_eq!(find_country(text), None, "{text}");
        }
    }

    #[test]
    fn table_is_complete_and_unambiguous() {
        assert_eq!(COUNTRIES.len(), 249);
        assert_eq!(COUNTRIES.iter().filter(|c| c.is_eu()).count(), 27);
        for country in COUNTRIES {
            for name in [
                country.code,
                country.name_fi,
                country.name_en,
                country.name_sv,
            ] {
                assert_eq!(find_country(name), Some(country), "{name}");
            }
        }
    }
}
