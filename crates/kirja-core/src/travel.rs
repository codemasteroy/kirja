//! Travel claims (*matkalasku*): the facts of one work trip in Finland, and the highest tax-free
//! allowances for it.
//!
//! The rates and rules are from the Tax Administration's yearly decision on tax-free travel
//! allowances (*Verohallinnon päätös verovapaista matkakustannusten korvauksista*):
//!
//! - 2026: decision 970/2025, <https://www.finlex.fi/fi/lainsaadanto/saadoskokoelma/2025/970>
//! - 2027: decision 929/2026, <https://www.finlex.fi/fi/lainsaadanto/saadoskokoelma/2026/929>
//!
//! kirja calculates what the user claims. It does not decide whether the payment is tax-free for
//! this traveller, and does not measure the distances that a per diem needs.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Timelike, Weekday};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

use crate::money::{format_fi_eur, normalize_eur, parse_eur, round_eur};
use crate::DomainError;

pub const MAX_TRAVEL_NAME_CHARS: usize = 100;
pub const MAX_TRAVEL_TEXT_CHARS: usize = 200;
pub const MAX_TRAVEL_KILOMETRES: u32 = 10_000;
pub const MAX_TRAVEL_PASSENGERS: u32 = 8;
pub const MAX_TRAVEL_DAYS: usize = 100;
pub const MAX_TRAVEL_COSTS: usize = 30;
const MAX_FREE_MEALS: u32 = 9;

/// The highest tax-free allowances for travel in one calendar year.
struct TravelRates {
    year: i32,
    per_kilometre: Decimal,
    /// For each passenger whose transport is the employer's responsibility.
    per_passenger_kilometre: Decimal,
    partial_per_diem: Decimal,
    full_per_diem: Decimal,
}

const RATES: [TravelRates; 2] = [
    TravelRates {
        year: 2026,
        per_kilometre: cents(55),
        per_passenger_kilometre: cents(4),
        partial_per_diem: cents(2500),
        full_per_diem: cents(5400),
    },
    TravelRates {
        year: 2027,
        per_kilometre: cents(58),
        per_passenger_kilometre: cents(4),
        partial_per_diem: cents(2500),
        full_per_diem: cents(5500),
    },
];

const fn cents(cents: u32) -> Decimal {
    Decimal::from_parts(cents, 0, 0, false, 2)
}

fn rates_for(year: i32) -> Result<&'static TravelRates, DomainError> {
    RATES.iter().find(|r| r.year == year).ok_or_else(|| {
        let known: Vec<String> = RATES.iter().map(|r| r.year.to_string()).collect();
        invalid(format!(
            "Tässä kirjan versiossa ei ole vuoden {year} kilometrikorvausta ja päivärahoja, vain vuosien {}. Päivitä kirja, tai kirjaa korvaukset itse.",
            known.join(" ja ")
        ))
    })
}

fn invalid(sentence: impl Into<String>) -> DomainError {
    DomainError::InvalidTravelClaim(sentence.into())
}

/// A travel claim as the user typed it. Dates are ISO dates from the date picker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TravelClaimInput {
    pub traveller: String,
    pub purpose: String,
    pub destination: String,
    pub route: String,
    pub transport: String,
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
    pub kilometres: String,
    pub passengers: String,
    pub per_diem: bool,
    /// For each travel day. Extra ones are left over from a longer trip and don't count.
    pub free_meals: Vec<String>,
    pub costs: Vec<TravelCostInput>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TravelCostInput {
    pub description: String,
    pub amount: String,
}

impl TravelClaimInput {
    /// Read the dates and numbers. The texts may still be missing: see [`TravelClaim::check`].
    pub fn parse(&self) -> Result<TravelClaim, DomainError> {
        let start = parse_moment(&self.start_date, &self.start_time, "Matkan alku")?;
        let end = parse_moment(&self.end_date, &self.end_time, "Matkan loppu")?;
        let costs = self
            .costs
            .iter()
            .zip(1..)
            .map(|(cost, no)| {
                let amount = match cost.amount.trim() {
                    "" => return Err(invalid(format!("Kulun {no} summa puuttuu."))),
                    raw => parse_eur(raw).map_err(|_| {
                        invalid(format!(
                            "Kulun {no} summa ei kelpaa. Kirjoita se muodossa 12,50."
                        ))
                    })?,
                };
                Ok(TravelCost {
                    description: cost.description.trim().into(),
                    amount,
                })
            })
            .collect::<Result<_, _>>()?;
        let kilometres = match self.kilometres.trim() {
            "" => Decimal::ZERO,
            raw => parse_eur(raw)
                .map_err(|_| {
                    invalid("Kilometrit eivät kelpaa. Kirjoita ne muodossa 120 tai 120,5.")
                })?
                .normalize(),
        };
        let mut claim = TravelClaim {
            traveller: self.traveller.trim().into(),
            purpose: self.purpose.trim().into(),
            destination: self.destination.trim().into(),
            route: Some(self.route.trim().to_string()).filter(|r| !r.is_empty()),
            transport: self.transport.trim().into(),
            start,
            end,
            kilometres,
            passengers: parse_count(&self.passengers, "Matkustajien määrä")?,
            free_meals: None,
            costs,
        };
        claim.check_times()?;
        if self.per_diem {
            let meals = |day| self.free_meals.get(day).map_or("", String::as_str);
            claim.free_meals = Some(
                (0..claim.days().len())
                    .map(|day| parse_count(meals(day), "Ilmaisten aterioiden määrä"))
                    .collect::<Result<_, _>>()?,
            );
        }
        claim.check_numbers()?;
        Ok(claim)
    }
}

fn parse_count(raw: &str, label: &str) -> Result<u32, DomainError> {
    match raw.trim() {
        "" => Ok(0),
        raw => raw.parse().map_err(|_| {
            invalid(format!(
                "{label} ei kelpaa. Kirjoita kokonaisluku, esim. 1."
            ))
        }),
    }
}

fn parse_moment(date: &str, time: &str, label: &str) -> Result<NaiveDateTime, DomainError> {
    let date = match date.trim() {
        "" => return Err(invalid(format!("{label}: päivä puuttuu."))),
        raw => raw
            .parse::<NaiveDate>()
            .map_err(|_| invalid(format!("{label}: päivä ei kelpaa.")))?,
    };
    let time = match time.trim() {
        "" => return Err(invalid(format!("{label}: kellonaika puuttuu."))),
        raw => parse_time(raw).ok_or_else(|| {
            invalid(format!(
                "{label}: kellonaika ei kelpaa. Kirjoita se muodossa 8.30."
            ))
        })?,
    };
    Ok(date.and_time(time))
}

/// `8`, `8.30` or `8:30`.
fn parse_time(raw: &str) -> Option<NaiveTime> {
    let (hours, minutes) = raw.split_once(['.', ':']).unwrap_or((raw, "00"));
    let number = |s: &str, lengths: std::ops::RangeInclusive<usize>| {
        (lengths.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    NaiveTime::from_hms_opt(number(hours, 1..=2)?, number(minutes, 2..=2)?, 0)
}

/// The facts of one work trip. No rates and no allowances.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TravelClaim {
    pub traveller: String,
    pub purpose: String,
    pub destination: String,
    pub route: Option<String>,
    pub transport: String,
    /// Finnish time, in whole minutes.
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    /// Driven in the traveller's own car.
    pub kilometres: Decimal,
    /// Whose transport is the employer's responsibility.
    pub passengers: u32,
    /// The free meals of each travel day, if the user claims per diems.
    pub free_meals: Option<Vec<u32>>,
    /// Tickets, accommodation, parking and so on that the traveller paid.
    pub costs: Vec<TravelCost>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TravelCost {
    pub description: String,
    /// Including VAT.
    pub amount: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PerDiemKind {
    Partial,
    Full,
}

impl PerDiemKind {
    pub fn fi_label(self) -> &'static str {
        match self {
            Self::Partial => "Osapäiväraha",
            Self::Full => "Kokopäiväraha",
        }
    }
}

/// One travel day: at most 24 hours, counted from the start of the trip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TravelDay {
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    /// `None` if the day is too short for a per diem.
    pub kind: Option<PerDiemKind>,
    pub rate: Decimal,
    pub free_meals: u32,
    pub is_halved: bool,
    pub amount: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MileageLine {
    pub kilometres: Decimal,
    /// 1 for the car itself.
    pub count: u32,
    pub rate: Decimal,
    pub amount: Decimal,
}

/// The allowances and totals of a [`TravelClaim`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TravelCalculation {
    pub car: Option<MileageLine>,
    pub passengers: Option<MileageLine>,
    pub mileage_total: Decimal,
    /// Empty if no per diems are claimed.
    pub days: Vec<TravelDay>,
    pub per_diem_total: Decimal,
    pub cost_total: Decimal,
    pub total: Decimal,
}

impl TravelClaim {
    /// Everything that a finished claim needs. The limits also protect against a damaged or
    /// forged receipt package, so the errors never repeat its texts.
    pub fn check(&self) -> Result<(), DomainError> {
        check_text("Matkustajan nimi", &self.traveller, MAX_TRAVEL_NAME_CHARS)?;
        check_text("Matkan tarkoitus", &self.purpose, MAX_TRAVEL_TEXT_CHARS)?;
        check_text("Matkan kohde", &self.destination, MAX_TRAVEL_TEXT_CHARS)?;
        if let Some(route) = &self.route {
            check_text("Matkan reitti", route, MAX_TRAVEL_TEXT_CHARS)?;
        }
        check_text("Kulkuneuvo", &self.transport, MAX_TRAVEL_TEXT_CHARS)?;
        for (cost, no) in self.costs.iter().zip(1..) {
            check_text(
                &format!("Kulun {no} selite"),
                &cost.description,
                MAX_TRAVEL_TEXT_CHARS,
            )?;
        }
        self.check_numbers()?;
        if self.kilometres.is_zero() && self.free_meals.is_none() && self.costs.is_empty() {
            return Err(invalid(
                "Matkalaskussa ei ole mitään korvattavaa. Lisää kilometrit, päivärahat tai kulut.",
            ));
        }
        Ok(())
    }

    fn check_times(&self) -> Result<(), DomainError> {
        // Also keeps the date arithmetic far from its limits.
        if [self.start, self.end]
            .iter()
            .any(|t| !(2000..2200).contains(&t.year()))
        {
            return Err(invalid("Matkan päivä ei kelpaa. Tarkista vuosi."));
        }
        if [self.start, self.end]
            .iter()
            .any(|t| t.second() != 0 || t.nanosecond() != 0)
        {
            return Err(invalid(
                "Matkan kellonajoissa voi olla vain tunnit ja minuutit.",
            ));
        }
        if to_utc(self.end) <= to_utc(self.start) {
            return Err(invalid("Matkan on päätyttävä alkamisen jälkeen."));
        }
        if to_utc(self.end) - to_utc(self.start) > TimeDelta::days(MAX_TRAVEL_DAYS as i64) {
            return Err(invalid(format!(
                "Matka voi kestää enintään {MAX_TRAVEL_DAYS} vuorokautta."
            )));
        }
        Ok(())
    }

    fn check_numbers(&self) -> Result<(), DomainError> {
        self.check_times()?;
        if self.kilometres < Decimal::ZERO || self.kilometres > MAX_TRAVEL_KILOMETRES.into() {
            return Err(invalid(format!(
                "Kilometrejä voi olla enintään {MAX_TRAVEL_KILOMETRES}."
            )));
        }
        if self.kilometres.normalize().scale() > 1 {
            return Err(invalid("Kilometreissä voi olla enintään yksi desimaali."));
        }
        if self.passengers > MAX_TRAVEL_PASSENGERS {
            return Err(invalid(format!(
                "Matkustajia voi olla enintään {MAX_TRAVEL_PASSENGERS}."
            )));
        }
        if self.passengers > 0 && self.kilometres.is_zero() {
            return Err(invalid(
                "Matkustajista maksetaan lisää kilometreittäin. Kirjoita myös omalla autolla ajetut kilometrit.",
            ));
        }
        if let Some(meals) = &self.free_meals {
            if meals.len() != self.days().len() {
                return Err(invalid(
                    "Ilmaisten aterioiden määrä puuttuu osalta matkavuorokausista.",
                ));
            }
            if meals.iter().any(|m| *m > MAX_FREE_MEALS) {
                return Err(invalid(format!(
                    "Ilmaisia aterioita voi olla enintään {MAX_FREE_MEALS} matkavuorokaudessa."
                )));
            }
        }
        if self.costs.len() > MAX_TRAVEL_COSTS {
            return Err(invalid(format!(
                "Kuluja voi olla enintään {MAX_TRAVEL_COSTS}."
            )));
        }
        for (cost, no) in self.costs.iter().zip(1..) {
            if normalize_eur(cost.amount)? <= Decimal::ZERO {
                return Err(invalid(format!(
                    "Kulun {no} summan on oltava suurempi kuin nolla."
                )));
            }
        }
        Ok(())
    }

    /// The start and end of each travel day. The last one may be shorter than 24 hours.
    pub fn days(&self) -> Vec<(NaiveDateTime, NaiveDateTime)> {
        // Counted in UTC: Finnish time does not tell which 3.00–4.00 it is in October.
        let (mut next, last) = (to_utc(self.start), to_utc(self.end));
        let mut days = Vec::new();
        let mut start = self.start;
        while next < last && days.len() <= MAX_TRAVEL_DAYS {
            next += TimeDelta::days(1);
            let end = if next < last {
                from_utc(next)
            } else {
                self.end
            };
            days.push((start, end));
            start = end;
        }
        days
    }

    /// The highest tax-free allowances, and the total with the costs.
    pub fn calculate(&self) -> Result<TravelCalculation, DomainError> {
        self.check_numbers()?;
        let mut left = to_utc(self.end) - to_utc(self.start);
        let mut days = Vec::new();
        for (index, ((start, end), free_meals)) in self
            .days()
            .into_iter()
            .zip(self.free_meals.iter().flatten().copied())
            .enumerate()
        {
            let length = left.min(TimeDelta::days(1));
            left -= length;
            days.push(per_diem(index, start, end, length, free_meals)?);
        }

        let mut car = None;
        let mut passengers = None;
        if !self.kilometres.is_zero() {
            let year = self.start.year();
            let end_year = last_minute(self.end).year();
            if year != end_year {
                return Err(invalid(format!(
                    "Matka jatkuu vuodenvaihteen yli, ja kilometrikorvaus on eri vuosina erisuuruinen. Tee kilometreistä kaksi matkalaskua ilman päivärahoja: toinen vuoden {year} ajoista ja toinen vuoden {end_year} ajoista."
                )));
            }
            let rates = rates_for(year)?;
            let line = |count: u32, rate| MileageLine {
                kilometres: self.kilometres,
                count,
                rate,
                amount: round_eur(self.kilometres * Decimal::from(count) * rate),
            };
            car = Some(line(1, rates.per_kilometre));
            passengers =
                (self.passengers > 0).then(|| line(self.passengers, rates.per_passenger_kilometre));
        }

        let sum = |amounts: &mut dyn Iterator<Item = Decimal>| {
            normalize_eur(amounts.fold(Decimal::ZERO, |a, b| a.saturating_add(b)))
        };
        let mileage_total = sum(&mut car.iter().chain(&passengers).map(|l| l.amount))?;
        let per_diem_total = sum(&mut days.iter().map(|d| d.amount))?;
        let cost_total = sum(&mut self.costs.iter().map(|c| c.amount))?;
        Ok(TravelCalculation {
            car,
            passengers,
            mileage_total,
            days,
            per_diem_total,
            cost_total,
            total: sum(&mut [mileage_total, per_diem_total, cost_total].into_iter())?,
        })
    }

    /// The day to book the claim on.
    pub fn last_day(&self) -> NaiveDate {
        last_minute(self.end).date()
    }

    /// `3.3.2026`, or `3.3.2026–4.3.2026`.
    pub fn period(&self) -> String {
        let day = |t: NaiveDateTime| t.format("%-d.%-m.%Y").to_string();
        let (start, end) = (day(self.start), day(self.end));
        if start == end {
            start
        } else {
            format!("{start}–{end}")
        }
    }

    /// For the voucher draft.
    pub fn title(&self) -> String {
        format!(
            "Matkalasku {}, {}, {}",
            self.period(),
            self.traveller,
            self.destination
        )
    }

    /// What a travel claim must show about the trip itself, with Finnish labels.
    pub fn facts(&self) -> Vec<(&'static str, String)> {
        let mut facts = vec![
            ("Matkustaja", self.traveller.clone()),
            ("Matkan tarkoitus", self.purpose.clone()),
            ("Kohde", self.destination.clone()),
        ];
        facts.extend(self.route.clone().map(|r| ("Reitti", r)));
        facts.push(("Kulkuneuvo", self.transport.clone()));
        facts.push(("Matka alkoi", format_moment(self.start)));
        facts.push(("Matka päättyi", format_moment(self.end)));
        if !self.kilometres.is_zero() {
            facts.push((
                "Ajettu omalla autolla",
                format!("{} km", format_fi_number(self.kilometres)),
            ));
            facts.push(("Matkustajia mukana", self.passengers.to_string()));
        }
        facts
    }

    /// Every fact as plain text, for when there is no PDF that shows them.
    pub fn summary(&self) -> String {
        let mut text = String::new();
        for (label, value) in self.facts() {
            let _ = writeln!(text, "{label}: {value}");
        }
        if let Some(meals) = &self.free_meals {
            let meals: Vec<String> = meals.iter().map(u32::to_string).collect();
            let _ = writeln!(
                text,
                "Päivärahat: haetaan. Ilmaisia aterioita matkavuorokausina: {}",
                meals.join(", ")
            );
        }
        for cost in &self.costs {
            let _ = writeln!(
                text,
                "Kulu: {} {} €",
                cost.description,
                format_fi_eur(cost.amount)
            );
        }
        text.truncate(text.trim_end().len());
        text
    }
}

fn per_diem(
    index: usize,
    start: NaiveDateTime,
    end: NaiveDateTime,
    length: TimeDelta,
    free_meals: u32,
) -> Result<TravelDay, DomainError> {
    let hours = TimeDelta::hours;
    let kind = if index == 0 {
        // The whole trip, or its first 24 hours.
        if length > hours(10) {
            Some(PerDiemKind::Full)
        } else if length > hours(6) {
            Some(PerDiemKind::Partial)
        } else {
            None
        }
    } else if length > hours(6) {
        Some(PerDiemKind::Full)
    } else if length >= hours(2) {
        Some(PerDiemKind::Partial)
    } else {
        None
    };
    let mut day = TravelDay {
        start,
        end,
        kind,
        rate: Decimal::ZERO,
        free_meals,
        is_halved: false,
        amount: Decimal::ZERO,
    };
    let Some(kind) = kind else { return Ok(day) };

    let year = start.year();
    let end_year = last_minute(end).year();
    if year != end_year {
        // Each decision applies to "the part of the trip made in" its year, but does not say what
        // that means for one per diem.
        return Err(invalid(format!(
            "Matkavuorokausi {} alkaa vuonna {year} ja päättyy vuonna {end_year}. Verohallinnon päätöksistä ei selviä, kumman vuoden päivärahaa siihen sovelletaan. Tee matkalasku ilman päivärahoja ja kirjaa päivärahat itse omana tositteenaan (F2).",
            index + 1
        )));
    }
    let rates = rates_for(year)?;
    (day.rate, day.is_halved) = match kind {
        PerDiemKind::Partial => (rates.partial_per_diem, free_meals >= 1),
        PerDiemKind::Full => (rates.full_per_diem, free_meals >= 2),
    };
    day.amount = if day.is_halved {
        round_eur(day.rate / Decimal::TWO)
    } else {
        day.rate
    };
    Ok(day)
}

/// Whether Finland has summer time: from the last Sunday of March to the last Sunday of October,
/// both at 1.00 UTC.
fn is_summer_time(utc: NaiveDateTime) -> bool {
    let change = |month| {
        (25..=31)
            .filter_map(|day| NaiveDate::from_ymd_opt(utc.year(), month, day))
            .find(|d| d.weekday() == Weekday::Sun)
            .and_then(|d| d.and_hms_opt(1, 0, 0))
    };
    change(3).is_some_and(|start| utc >= start) && change(10).is_some_and(|end| utc < end)
}

/// Finnish time in UTC, so that trips are as long as they really are when the clocks change. In
/// October 3.00–4.00 comes twice: this takes the first one.
fn to_utc(local: NaiveDateTime) -> NaiveDateTime {
    let summer = local - TimeDelta::hours(3);
    if is_summer_time(summer) {
        summer
    } else {
        local - TimeDelta::hours(2)
    }
}

fn from_utc(utc: NaiveDateTime) -> NaiveDateTime {
    utc + TimeDelta::hours(if is_summer_time(utc) { 3 } else { 2 })
}

/// A trip that ends at midnight does not reach the next day.
fn last_minute(end: NaiveDateTime) -> NaiveDateTime {
    end - TimeDelta::minutes(1)
}

pub fn format_moment(t: NaiveDateTime) -> String {
    t.format("%-d.%-m.%Y klo %-H.%M").to_string()
}

/// `120,5`: without the zeros at the end.
pub fn format_fi_number(number: Decimal) -> String {
    number.normalize().to_string().replace('.', ",")
}

/// Control characters, and the bidirectional overrides that can disguise text.
pub fn is_unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn check_text(label: &str, text: &str, max_chars: usize) -> Result<(), DomainError> {
    if text.trim().is_empty() {
        return Err(invalid(format!("{label} puuttuu.")));
    }
    if text.chars().count() > max_chars {
        return Err(invalid(format!(
            "{label} on liian pitkä. Siinä voi olla enintään {max_chars} merkkiä."
        )));
    }
    if text.chars().any(is_unsafe_char) {
        return Err(invalid(format!("{label} sisältää kiellettyjä merkkejä.")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    fn claim(start: &str, end: &str) -> TravelClaim {
        let mut claim = TravelClaim {
            traveller: "Testi Matkaaja".into(),
            purpose: "Asiakastapaaminen".into(),
            destination: "Esimerkkikatu 1, Tampere".into(),
            route: None,
            transport: "Oma auto".into(),
            start: at(start),
            end: at(end),
            kilometres: Decimal::ZERO,
            passengers: 0,
            free_meals: None,
            costs: vec![],
        };
        claim.free_meals = Some(vec![0; claim.days().len()]);
        claim
    }

    /// The per diem of each travel day.
    fn per_diems(claim: &TravelClaim) -> Vec<String> {
        let calculation = claim.calculate().unwrap();
        let days = calculation.days.iter();
        days.map(|d| format!("{:.2}", d.amount)).collect()
    }

    #[track_caller]
    fn refused(claim: &TravelClaim, text: &str) {
        let error = claim.check().and_then(|()| claim.calculate().map(|_| ()));
        let error = error.unwrap_err().to_string();
        assert!(error.contains(text), "{error}");
    }

    #[test]
    fn one_day_trip_needs_more_than_6_or_10_hours() {
        for (end, expected) in [
            ("2026-03-03 14:00", "0.00"),
            ("2026-03-03 14:01", "25.00"),
            ("2026-03-03 18:00", "25.00"),
            ("2026-03-03 18:01", "54.00"),
            ("2026-03-04 08:00", "54.00"),
        ] {
            assert_eq!(
                per_diems(&claim("2026-03-03 08:00", end)),
                [expected],
                "{end}"
            );
        }
    }

    #[test]
    fn last_day_needs_2_hours_or_more_than_6() {
        for (end, expected) in [
            ("2026-03-04 08:01", "0.00"),
            ("2026-03-04 09:59", "0.00"),
            ("2026-03-04 10:00", "25.00"),
            ("2026-03-04 14:00", "25.00"),
            ("2026-03-04 14:01", "54.00"),
            ("2026-03-05 08:00", "54.00"),
        ] {
            assert_eq!(
                per_diems(&claim("2026-03-03 08:00", end)),
                ["54.00", expected],
                "{end}"
            );
        }
        // The examples 56 and 57 of the Tax Administration's guidance: 73 and 83 hours.
        let monday = "2026-03-02 08:00";
        assert_eq!(
            per_diems(&claim(monday, "2026-03-05 09:00")),
            ["54.00", "54.00", "54.00", "0.00"]
        );
        assert_eq!(per_diems(&claim(monday, "2026-03-05 19:00")), ["54.00"; 4]);
    }

    #[test]
    fn travel_days_are_24_hours_from_the_start() {
        // 9 hours over midnight is one travel day, not two calendar days.
        assert_eq!(
            per_diems(&claim("2026-03-03 20:00", "2026-03-04 05:00")),
            ["25.00"]
        );
        let days = claim("2026-03-03 20:00", "2026-03-05 05:00").days();
        assert_eq!(
            days,
            [
                (at("2026-03-03 20:00"), at("2026-03-04 20:00")),
                (at("2026-03-04 20:00"), at("2026-03-05 05:00")),
            ]
        );
    }

    #[test]
    fn length_is_real_time_when_the_clocks_change() {
        // 29.3.2026 has 23 hours and 25.10.2026 has 25.
        for (start, end, expected) in [
            ("2026-03-29 00:00", "2026-03-29 11:00", "25.00"),
            ("2026-03-29 00:00", "2026-03-29 11:01", "54.00"),
            ("2026-03-29 04:00", "2026-03-29 14:01", "54.00"),
            ("2026-10-25 00:00", "2026-10-25 09:00", "25.00"),
            ("2026-10-25 00:00", "2026-10-25 09:01", "54.00"),
        ] {
            assert_eq!(per_diems(&claim(start, end)), [expected], "{start} – {end}");
        }
        // The second day starts at the second 3.30 and is 5.5 hours long.
        let repeated = claim("2026-10-24 04:30", "2026-10-25 09:00");
        assert_eq!(per_diems(&repeated), ["54.00", "25.00"]);
        for (start, second, end) in [
            ("2026-03-28 12:00", "2026-03-29 13:00", "2026-03-30 13:00"),
            ("2026-10-24 12:00", "2026-10-25 11:00", "2026-10-26 11:00"),
        ] {
            let days = claim(start, end).days();
            assert_eq!(days, [(at(start), at(second)), (at(second), at(end))]);
        }
        // Summer time started at 3.00, so this is the same moment.
        let mut none = claim("2026-03-29 03:00", "2026-03-29 05:00");
        none.end = at("2026-03-29 04:00");
        refused(&none, "päätyttävä");
    }

    #[test]
    fn a_trip_that_ends_at_midnight_is_booked_on_the_day_before() {
        for (end, day) in [
            ("2027-01-01 00:00", "2026-12-31"),
            ("2027-01-01 00:01", "2027-01-01"),
        ] {
            assert_eq!(claim("2026-12-31 20:00", end).last_day().to_string(), day);
        }
    }

    #[test]
    fn free_meals_halve_the_per_diem() {
        let mut c = claim("2026-03-03 08:00", "2026-03-05 11:00");
        for (meals, expected) in [
            ([1, 0, 0], ["54.00", "54.00", "25.00"]),
            ([2, 1, 1], ["27.00", "54.00", "12.50"]),
            ([3, 2, 2], ["27.00", "27.00", "12.50"]),
        ] {
            c.free_meals = Some(meals.into());
            assert_eq!(per_diems(&c), expected);
        }
        let mut c = claim("2026-03-03 08:00", "2026-03-03 15:00");
        c.free_meals = Some(vec![1]);
        assert_eq!(per_diems(&c), ["12.50"]);
        // Too short for a per diem: nothing to halve.
        let mut c = claim("2026-03-03 08:00", "2026-03-03 12:00");
        c.free_meals = Some(vec![1]);
        assert!(!c.calculate().unwrap().days[0].is_halved);
    }

    #[test]
    fn each_year_has_its_own_rates() {
        for (year, car, passengers, partial, full) in [
            (2026, "55.00", "8.00", "25.00", "54.00"),
            (2027, "58.00", "8.00", "25.00", "55.00"),
        ] {
            let mut c = claim(
                &format!("{year}-01-01 00:00"),
                &format!("{year}-01-02 02:00"),
            );
            c.kilometres = dec("100");
            c.passengers = 2;
            let r = c.calculate().unwrap();
            assert_eq!(r.car.as_ref().unwrap().amount, dec(car));
            assert_eq!(r.passengers.as_ref().unwrap().amount, dec(passengers));
            assert_eq!(r.per_diem_total, dec(full) + dec(partial));
            assert_eq!(r.total, r.mileage_total + r.per_diem_total);
        }
        for year in ["2025", "2028"] {
            let mut c = claim(
                &format!("{year}-03-03 08:00"),
                &format!("{year}-03-03 19:00"),
            );
            refused(&c, &format!("ei ole vuoden {year}"));
            c.free_meals = None;
            c.kilometres = dec("1");
            refused(&c, &format!("ei ole vuoden {year}"));
            // Costs alone need no rates.
            c.kilometres = Decimal::ZERO;
            c.costs = vec![TravelCost {
                description: "Junalippu".into(),
                amount: dec("40.00"),
            }];
            assert_eq!(c.calculate().unwrap().total, dec("40.00"));
        }
    }

    #[test]
    fn a_per_diem_day_over_new_year_is_not_guessed() {
        refused(
            &claim("2026-12-31 08:00", "2027-01-01 07:00"),
            "Matkavuorokausi 1 alkaa vuonna 2026 ja päättyy vuonna 2027",
        );
        refused(
            &claim("2026-12-30 08:00", "2027-01-01 07:00"),
            "Matkavuorokausi 2",
        );
        // The travel day ends exactly at New Year, so every day is in one year.
        assert_eq!(
            per_diems(&claim("2026-12-31 00:00", "2027-01-02 00:00")),
            ["54.00", "55.00"]
        );
        // The day over New Year is too short for a per diem.
        assert_eq!(
            per_diems(&claim("2026-12-30 23:00", "2027-01-01 00:30")),
            ["54.00", "0.00"]
        );
    }

    #[test]
    fn kilometres_over_new_year_need_two_claims() {
        let mut c = claim("2026-12-31 20:00", "2027-01-01 01:00");
        c.free_meals = None;
        c.kilometres = dec("100");
        refused(&c, "kaksi matkalaskua");
        c.end = at("2027-01-01 00:00");
        assert_eq!(c.calculate().unwrap().total, dec("55.00"));
        c.start = at("2027-01-01 00:00");
        c.end = at("2027-01-01 01:00");
        assert_eq!(c.calculate().unwrap().total, dec("58.00"));
    }

    #[test]
    fn mileage_is_rounded_to_cents() {
        let mut c = claim("2026-03-03 08:00", "2026-03-03 09:00");
        c.kilometres = dec("10.1");
        c.passengers = 1;
        let r = c.calculate().unwrap();
        assert_eq!(r.car.unwrap().amount, dec("5.56"));
        assert_eq!(r.passengers.unwrap().amount, dec("0.40"));
        assert_eq!(r.total, dec("5.96"));
    }

    #[test]
    fn values_outside_the_limits_are_refused() {
        let ok = || {
            let mut c = claim("2026-03-03 08:00", "2026-03-03 19:00");
            c.kilometres = dec("10");
            c
        };
        ok().check().unwrap();
        let mut largest = claim("2026-03-03 08:00", "2026-06-11 08:00");
        largest.kilometres = MAX_TRAVEL_KILOMETRES.into();
        largest.passengers = MAX_TRAVEL_PASSENGERS;
        largest.check().unwrap();
        assert_eq!(largest.calculate().unwrap().days.len(), MAX_TRAVEL_DAYS);

        type Change = fn(&mut TravelClaim);
        let changes: [(Change, &str); 21] = [
            (|c| c.traveller = " ".into(), "nimi puuttuu"),
            (|c| c.traveller = "ä".repeat(101), "liian pitkä"),
            (|c| c.purpose = "a\nb".into(), "kiellettyjä"),
            (|c| c.destination = "a\u{202E}b".into(), "kiellettyjä"),
            (|c| c.route = Some("ä".repeat(201)), "liian pitkä"),
            (|c| c.transport.clear(), "Kulkuneuvo puuttuu"),
            (|c| c.end = c.start, "päätyttävä"),
            (|c| c.end += TimeDelta::days(100), "enintään 100"),
            (|c| c.start += TimeDelta::seconds(1), "tunnit ja minuutit"),
            (|c| c.start = NaiveDateTime::MIN, "Tarkista vuosi"),
            (|c| c.end = NaiveDateTime::MAX, "Tarkista vuosi"),
            (|c| c.kilometres = dec("10000.1"), "enintään 10000"),
            (|c| c.kilometres = Decimal::MAX, "enintään 10000"),
            (|c| c.kilometres = dec("-1"), "enintään 10000"),
            (|c| c.kilometres = dec("1.25"), "yksi desimaali"),
            (|c| c.passengers = 9, "enintään 8"),
            (|c| c.free_meals = Some(vec![]), "puuttuu"),
            (|c| c.free_meals = Some(vec![0, 0]), "puuttuu"),
            (|c| c.free_meals = Some(vec![u32::MAX]), "enintään 9"),
            (
                |c| {
                    c.kilometres = Decimal::ZERO;
                    c.passengers = 1;
                },
                "Kirjoita myös",
            ),
            (
                |c| {
                    c.kilometres = Decimal::ZERO;
                    c.free_meals = None;
                },
                "ei ole mitään",
            ),
        ];
        for (change, text) in changes {
            let mut c = ok();
            change(&mut c);
            refused(&c, text);
        }

        let cost = |amount| TravelCost {
            description: "Pysäköinti".into(),
            amount,
        };
        let mut c = ok();
        c.costs = vec![cost(Decimal::ZERO)];
        refused(&c, "suurempi kuin nolla");
        c.costs = vec![cost(dec("1")); MAX_TRAVEL_COSTS + 1];
        refused(&c, "enintään 30");
        c.costs = vec![cost(crate::MAX_EUR_AMOUNT); 2];
        assert!(c.calculate().is_err());
        c.costs = vec![cost(Decimal::MAX)];
        assert!(c.check().is_err());
    }

    fn typed() -> TravelClaimInput {
        TravelClaimInput {
            traveller: " Testi Matkaaja ".into(),
            purpose: "Koulutus".into(),
            destination: "Oulu".into(),
            transport: "Juna".into(),
            start_date: "2026-03-03".into(),
            start_time: "8".into(),
            end_date: "2026-03-04".into(),
            end_time: "10:05".into(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_what_the_user_typed() {
        let mut input = typed();
        input.kilometres = "120,5".into();
        input.passengers = "1".into();
        input.per_diem = true;
        input.free_meals = vec!["2".into(), "".into(), "7".into()];
        input.costs = vec![TravelCostInput {
            description: " Hotelli".into(),
            amount: "1 120,50".into(),
        }];
        let c = input.parse().unwrap();
        assert_eq!(c.traveller, "Testi Matkaaja");
        assert_eq!(c.route, None);
        assert_eq!(
            (c.start, c.end),
            (at("2026-03-03 08:00"), at("2026-03-04 10:05"))
        );
        assert_eq!(c.kilometres, dec("120.5"));
        assert_eq!(c.free_meals, Some(vec![2, 0]));
        assert_eq!(c.costs[0].amount, dec("1120.50"));
        c.check().unwrap();
        assert_eq!(
            c.summary(),
            "Matkustaja: Testi Matkaaja\nMatkan tarkoitus: Koulutus\nKohde: Oulu\nKulkuneuvo: Juna\nMatka alkoi: 3.3.2026 klo 8.00\nMatka päättyi: 4.3.2026 klo 10.05\nAjettu omalla autolla: 120,5 km\nMatkustajia mukana: 1\nPäivärahat: haetaan. Ilmaisia aterioita matkavuorokausina: 2, 0\nKulu: Hotelli 1 120,50 €"
        );
        assert_eq!(
            c.title(),
            "Matkalasku 3.3.2026–4.3.2026, Testi Matkaaja, Oulu"
        );
    }

    #[test]
    fn typing_errors_name_the_field() {
        type Change = fn(&mut TravelClaimInput);
        let changes: [(Change, &str); 10] = [
            (|i| i.start_date.clear(), "Matkan alku: päivä puuttuu."),
            (
                |i| i.end_date = "2026-02-30".into(),
                "Matkan loppu: päivä ei kelpaa.",
            ),
            (|i| i.end_time.clear(), "Matkan loppu: kellonaika puuttuu."),
            (|i| i.start_time = "24.00".into(), "Matkan alku: kellonaika"),
            (|i| i.start_time = "8.5".into(), "Matkan alku: kellonaika"),
            (|i| i.start_time = "+8".into(), "Matkan alku: kellonaika"),
            (|i| i.kilometres = "1e3".into(), "Kilometrit eivät kelpaa"),
            (
                |i| i.passengers = "1,5".into(),
                "Matkustajien määrä ei kelpaa",
            ),
            (
                |i| i.costs = vec![Default::default()],
                "Kulun 1 summa puuttuu",
            ),
            (
                |i| {
                    i.per_diem = true;
                    i.free_meals = vec!["-1".into()];
                },
                "Ilmaisten aterioiden määrä ei kelpaa",
            ),
        ];
        for (change, text) in changes {
            let mut input = typed();
            change(&mut input);
            let error = input.parse().unwrap_err().to_string();
            assert!(error.contains(text), "{error}");
        }
    }
}
