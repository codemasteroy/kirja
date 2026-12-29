//! What the app keeps on the phone: the purchase or trip being put together and the finished
//! packages.
//!
//! ```text
//! draft/id                 id of the package being saved, removed when the draft is empty
//! draft/details.json       what the user has typed so far
//! draft/<number>_name.jpg  its receipts, in order
//! draft/edit/              a package opened for changes: `package.json` and the same files
//! draft/edit.tmp/          the same while it is being opened, or after it was closed
//! packages/<id>.kuitti     finished packages
//! packages/<id>.sharing    empty; the share sheet has been opened, so a copy may have left
//! packages/<id>.shared     empty; the package has been shared at least once
//! share-count              where in the cycle of rating requests the user's shares are, for asking for a rating
//! ```
//!
//! While `draft/edit` exists, the form shows it and the package itself cannot be shared or
//! deleted. It appears and disappears with one rename, so it is always complete. It is inside
//! `draft` because the share plugin reads text only from photos there.
//!
//! Receipts go to disk as soon as they are added, because Android may close the app while
//! the camera is open.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use kirja_capture::{
    Capture, CaptureError, CapturedReceipt, FILE_EXTENSION, MAX_DESCRIPTION_CHARS, MAX_NOTE_CHARS,
    MAX_PACKAGE_BYTES, MAX_RECEIPTS, MAX_TOTAL_RECEIPT_BYTES,
};

use kirja_core::travel::format_fi_number;
use kirja_core::{
    format_fi_eur, parse_eur, DomainError, TravelClaim, TravelClaimInput, TravelCostInput,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_DRAFT_DETAILS_BYTES: usize = 64 * 1024;

/// What the user typed, exactly as typed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    pub date: String,
    pub amount: String,
    pub description: String,
    pub note: String,
    /// Whether the package is a trip. What was typed for the other kind is kept until it is saved.
    pub is_trip: bool,
    pub trip: TravelClaimInput,
    /// The free meals typed for each day. Unlike `trip.free_meals`, they stay with their day when
    /// the draft is stored while the dates of the trip are being changed.
    pub meals_by_day: BTreeMap<String, String>,
}

impl Details {
    /// The details of a finished package, as the user would type them.
    fn from_package(capture: &Capture) -> Self {
        Self {
            date: capture.date.map(|d| d.to_string()).unwrap_or_default(),
            amount: capture.amount.map(typed_eur).unwrap_or_default(),
            description: capture.description.clone().unwrap_or_default(),
            note: capture.note.clone().unwrap_or_default(),
            is_trip: capture.trip.is_some(),
            trip: capture.trip.as_ref().map(typed_trip).unwrap_or_default(),
            meals_by_day: capture.trip.as_ref().map(meals_by_day).unwrap_or_default(),
        }
    }

    fn is_purchase_started(&self) -> bool {
        [&self.date, &self.amount, &self.description, &self.note]
            .into_iter()
            .any(|text| !text.trim().is_empty())
    }

    /// Whether the user has typed or ticked something that is still in the form. The page never
    /// clears the meals of days that are no longer in the trip, and they mean nothing alone.
    fn is_trip_started(&self) -> bool {
        let trip = &self.trip;
        let costs = trip.costs.iter().flat_map(|c| [&c.description, &c.amount]);
        trip.per_diem
            || [
                &trip.traveller,
                &trip.purpose,
                &trip.destination,
                &trip.route,
                &trip.transport,
                &trip.start_date,
                &trip.start_time,
                &trip.end_date,
                &trip.end_time,
                &trip.kilometres,
                &trip.passengers,
            ]
            .into_iter()
            .chain(costs)
            .any(|text| !text.trim().is_empty())
    }
}

/// `1234,50`
fn typed_eur(amount: Decimal) -> String {
    format!("{amount:.2}").replace('.', ",")
}

/// A field that was left empty means none.
fn typed_count(count: u32) -> String {
    match count {
        0 => String::new(),
        count => count.to_string(),
    }
}

fn typed_trip(trip: &TravelClaim) -> TravelClaimInput {
    let time = |t: NaiveDateTime| t.format("%H:%M").to_string();
    let meals = trip.free_meals.iter().flatten();
    TravelClaimInput {
        traveller: trip.traveller.clone(),
        purpose: trip.purpose.clone(),
        destination: trip.destination.clone(),
        route: trip.route.clone().unwrap_or_default(),
        transport: trip.transport.clone(),
        start_date: trip.start.date().to_string(),
        start_time: time(trip.start),
        end_date: trip.end.date().to_string(),
        end_time: time(trip.end),
        kilometres: match trip.kilometres {
            km if km.is_zero() => String::new(),
            km => format_fi_number(km),
        },
        passengers: typed_count(trip.passengers),
        per_diem: trip.free_meals.is_some(),
        free_meals: meals.map(|count| typed_count(*count)).collect(),
        costs: trip
            .costs
            .iter()
            .map(|cost| TravelCostInput {
                description: cost.description.clone(),
                amount: typed_eur(cost.amount),
            })
            .collect(),
    }
}

/// The keys are those of `mealDayKeys` in `ui/app.js`: the day on which the travel day starts,
/// with a `+` for a second one on the same day in October.
fn meals_by_day(trip: &TravelClaim) -> BTreeMap<String, String> {
    let mut meals = BTreeMap::new();
    let counts = trip.free_meals.iter().flatten();
    for ((start, _), count) in trip.days().into_iter().zip(counts) {
        let mut day = start.date().to_string();
        if meals.contains_key(&day) {
            day.push('+');
        }
        meals.insert(day, typed_count(*count));
    }
    meals
}

/// The package that is open in the form.
#[derive(Debug, Serialize, Deserialize)]
struct Edited {
    id: Uuid,
    captured_at: DateTime<FixedOffset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DraftReceipt {
    pub id: u64,
    pub filename: String,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Package {
    pub id: Uuid,
    pub captured_at: DateTime<FixedOffset>,
    pub date: NaiveDate,
    /// Formatted for display: `1 234,50`.
    pub amount: Option<String>,
    pub description: Option<String>,
    pub receipt_count: usize,
    pub shared: bool,
    /// Open in the form.
    pub editing: bool,
    /// `false` if a copy may have left the phone: kirja skips an id it has already imported, so
    /// changes would never arrive.
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Packages {
    pub packages: Vec<Package>,
    /// Files that could not be read. They are kept, never deleted silently.
    pub unreadable: usize,
}

/// Whether the share count stands at a turn to ask for a rating. `rating_asked` moves it one step
/// past the turn, so 20 shares later it has grown by 21. Version 0.26.0 left the count at the turn
/// also after asking, so its users are asked once more: the stores limit how often it shows.
fn rating_due(count: u32) -> bool {
    count % 21 == 5
}

pub struct Store {
    draft: PathBuf,
    packages: PathBuf,
    share_count: PathBuf,
}

type Result<T> = std::result::Result<T, String>;

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        let store = Self {
            draft: dir.join("draft"),
            packages: dir.join("packages"),
            share_count: dir.join("share-count"),
        };
        fs::create_dir_all(&store.draft).map_err(io_error)?;
        fs::create_dir_all(&store.packages).map_err(io_error)?;
        let _ = remove_dir(&store.closed_edit()); // Opening a package tries again.
        sync_dir(dir).map_err(io_error)?;
        Ok(store)
    }

    fn edit(&self) -> PathBuf {
        self.draft.join("edit")
    }

    fn closed_edit(&self) -> PathBuf {
        self.draft.join("edit.tmp")
    }

    /// The directory of what the form shows: the opened package or the unfinished purchase.
    fn form(&self) -> Result<PathBuf> {
        let edit = self.edit();
        Ok(match edit.try_exists().map_err(io_error)? {
            true => edit,
            false => self.draft.clone(),
        })
    }

    fn edited(&self) -> Result<Option<Edited>> {
        let edit = self.edit();
        if !edit.try_exists().map_err(io_error)? {
            return Ok(None);
        }
        let json = fs::read(edit.join("package.json")).map_err(io_error)?;
        serde_json::from_slice(&json)
            .map(Some)
            .map_err(|e| io_error(e.into()))
    }

    pub fn is_editing(&self) -> Result<bool> {
        // Without reading `package.json`, so that even a damaged edit can be cancelled.
        self.edit().try_exists().map_err(io_error)
    }

    /// Open a finished package in the form. The package itself stays as it is until it is saved.
    pub fn edit_package(&self, id: Uuid) -> Result<()> {
        if self.is_editing()? {
            return Err(EDITING_ANOTHER.to_string());
        }
        let details = self.draft_details()?;
        if !self.draft_files()?.is_empty() {
            return Err(UNFINISHED_RECEIPTS.to_string());
        }
        // The page shows only one kind at a time, so the user must know where to look.
        if details.is_purchase_started() {
            return Err(UNFINISHED_PURCHASE.to_string());
        }
        if details.is_trip_started() {
            return Err(UNFINISHED_TRIP.to_string());
        }
        if self.may_have_been_shared(id)? {
            return Err(ALREADY_SHARED.to_string());
        }
        let capture = Capture::decode(&self.read_package(id)?).map_err(message)?;

        let new = self.closed_edit();
        remove_dir(&new).map_err(io_error)?;
        let written = self.write_edit(&new, id, &capture);
        if written.is_err() {
            let _ = remove_dir(&new);
        }
        written
    }

    fn write_edit(&self, new: &Path, id: Uuid, capture: &Capture) -> Result<()> {
        fs::create_dir(new).map_err(io_error)?;
        // Like the ids of added receipts, so that none is ever given to another one.
        let first_id = Utc::now().timestamp_millis().unsigned_abs();
        for (receipt, receipt_id) in capture.receipts.iter().zip(first_id..) {
            let name = format!("{receipt_id}_{}", receipt.filename());
            write_atomically(&new.join(name), receipt.content())?;
        }
        write_details(new, &Details::from_package(capture))?;
        let edited = Edited {
            id,
            captured_at: capture.captured_at,
        };
        let json = serde_json::to_vec(&edited).map_err(|e| e.to_string())?;
        write_atomically(&new.join("package.json"), &json)?;
        fs::rename(new, self.edit()).map_err(io_error)?;
        sync_dir(&self.draft).map_err(io_error)
    }

    /// Close the opened package without saving. The package stays as it was.
    pub fn cancel_edit(&self) -> Result<()> {
        if !self.edit().try_exists().map_err(io_error)? {
            return Ok(());
        }
        let closed = self.closed_edit();
        remove_dir(&closed).map_err(io_error)?;
        fs::rename(self.edit(), &closed).map_err(io_error)?;
        sync_dir(&self.draft).map_err(io_error)?;
        let _ = remove_dir(&closed); // The next start or opening tries again.
        Ok(())
    }

    /// The receipts of the form with their files, in the order they were added.
    fn draft_files(&self) -> Result<Vec<(DraftReceipt, PathBuf)>> {
        self.clear_saved_draft()?;
        let mut files = Vec::new();
        for entry in fs::read_dir(self.form()?).map_err(io_error)? {
            let path = entry.map_err(io_error)?.path();
            let Some((id, filename)) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.split_once('_'))
                .and_then(|(id, name)| Some((id.parse::<u64>().ok()?, name.to_string())))
            else {
                continue; // `id`, `details.json`, or a file whose writing was interrupted
            };
            let mime_type = kirja_core::ReceiptMimeType::from_filename(&filename)
                .map_err(|e| message(e.into()))?
                .as_str()
                .to_string();
            files.push((
                DraftReceipt {
                    id,
                    filename,
                    mime_type,
                },
                path,
            ));
        }
        files.sort_by_key(|(r, _)| r.id);
        Ok(files)
    }

    pub fn draft_receipts(&self) -> Result<Vec<DraftReceipt>> {
        Ok(self.draft_files()?.into_iter().map(|(r, _)| r).collect())
    }

    pub fn add_draft_receipt(&self, filename: &str, content: Vec<u8>) -> Result<()> {
        self.add_draft_receipt_noting(filename, content, |_| Ok(()))
            .map(|_| ())
    }

    /// Like `add_draft_receipt`, but `note` gets the receipt's id before anything is written, so
    /// that an interrupted caller can tell afterwards whether the receipt was stored.
    pub fn add_draft_receipt_noting(
        &self,
        filename: &str,
        content: Vec<u8>,
        note: impl FnOnce(u64) -> Result<()>,
    ) -> Result<u64> {
        let files = self.draft_files()?;
        if files.len() >= MAX_RECEIPTS {
            return Err(message(CaptureError::ReceiptCount(files.len() + 1)));
        }
        let receipt = CapturedReceipt::new(filename, content).map_err(message)?;
        let mut total = receipt.content().len() as u64;
        for (_, path) in &files {
            total += fs::metadata(path).map_err(io_error)?.len();
        }
        if total > MAX_TOTAL_RECEIPT_BYTES as u64 {
            return Err(message(CaptureError::TooLarge));
        }
        // From the clock, so that a removed receipt's id is not given to another one: the page
        // could still ask to remove the old one.
        let now = Utc::now().timestamp_millis().unsigned_abs();
        let id = files.last().map_or(now, |(r, _)| now.max(r.id + 1));
        let name = format!("{id}_{}", receipt.filename());
        note(id)?;
        write_atomically(&self.form()?.join(name), receipt.content())?;
        Ok(id)
    }

    pub fn draft_details(&self) -> Result<Details> {
        self.clear_saved_draft()?;
        match fs::read(self.form()?.join("details.json")) {
            Ok(json) => Ok(serde_json::from_slice(&json).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Details::default()),
            Err(e) => Err(io_error(e)),
        }
    }

    pub fn save_draft_details(&self, details: &Details) -> Result<()> {
        self.clear_saved_draft()?;
        write_details(&self.form()?, details)
    }

    pub fn draft_receipt_content(&self, id: u64) -> Result<Vec<u8>> {
        fs::read(self.draft_file(id)?).map_err(io_error)
    }

    pub fn remove_draft_receipt(&self, id: u64) -> Result<()> {
        fs::remove_file(self.draft_file(id)?).map_err(io_error)
    }

    pub fn draft_file(&self, id: u64) -> Result<PathBuf> {
        self.draft_files()?
            .into_iter()
            .find(|(r, _)| r.id == id)
            .map(|(_, path)| path)
            .ok_or_else(|| "Kuittia ei löydy.".to_string())
    }

    /// Turn the form into a package and start a new one. An opened package is replaced: it keeps
    /// its id and time.
    pub fn save_package(&self, details: &Details, now: DateTime<FixedOffset>) -> Result<Uuid> {
        let files = self.draft_files()?;
        let trip = details.is_trip.then(|| read_trip(&details.trip));
        let trip = trip.transpose()?;
        if files.is_empty() && trip.is_none() {
            return Err("Lisää ensin vähintään yksi kuitti.".to_string());
        }
        let purchase = |typed: &str| match typed.trim() {
            _ if trip.is_some() => None,
            "" => None,
            typed => Some(typed.to_string()),
        };
        let receipts = files
            .iter()
            .map(|(r, path)| {
                CapturedReceipt::new(&r.filename, fs::read(path).map_err(io_error)?)
                    .map_err(message)
            })
            .collect::<Result<Vec<_>>>()?;
        let edited = self.edited()?;
        let is_edited = edited.is_some();
        let Edited { id, captured_at } = match edited {
            Some(edited) => edited,
            None => Edited {
                id: self.draft_id()?,
                captured_at: now,
            },
        };
        let capture = Capture {
            id,
            captured_at,
            date: purchase(&details.date)
                .map(|d| NaiveDate::from_str(&d).map_err(|_| "Tarkista päivämäärä.".to_string()))
                .transpose()?,
            amount: purchase(&details.amount)
                .map(|a| parse_eur(&a).map_err(|_| BAD_AMOUNT.to_string()))
                .transpose()?,
            description: purchase(&details.description).and_then(|d| clean_text(&d, false)),
            note: clean_text(&details.note, true),
            trip,
            receipts,
        };
        let bytes = capture.encode().map_err(message)?;
        write_atomically(&self.package_path(capture.id), &bytes)?;

        if is_edited {
            // If the app closes before this, the form still has what was just saved.
            self.cancel_edit()?;
        } else {
            self.clear_saved_draft()?;
        }
        Ok(capture.id)
    }

    fn draft_id(&self) -> Result<Uuid> {
        if let Some(id) = self.existing_draft_id() {
            return Ok(id);
        }
        let id = Uuid::new_v4();
        write_atomically(&self.draft.join("id"), id.to_string().as_bytes())?;
        Ok(id)
    }

    fn existing_draft_id(&self) -> Option<Uuid> {
        let id = fs::read_to_string(self.draft.join("id")).ok()?;
        Uuid::from_str(id.trim()).ok()
    }

    /// Empty the draft if its package has been written. Also finishes a save that was
    /// interrupted at any point, since the id goes last: otherwise the leftover receipts could
    /// be saved again, as a second package or over the complete one.
    fn clear_saved_draft(&self) -> Result<()> {
        match self.existing_draft_id() {
            Some(id) if self.package_path(id).exists() => {}
            _ => return Ok(()),
        }
        // The save may have failed at exactly this point, so don't trust that it was done.
        sync_dir(&self.packages).map_err(io_error)?;
        let id_file = self.draft.join("id");
        for entry in fs::read_dir(&self.draft).map_err(io_error)? {
            let path = entry.map_err(io_error)?.path();
            if path != id_file && !path.is_dir() {
                fs::remove_file(path).map_err(io_error)?;
            }
        }
        sync_dir(&self.draft).map_err(io_error)?;
        fs::remove_file(id_file).map_err(io_error)?;
        // Otherwise the id could come back after a power cut, and the next purchase would get it.
        sync_dir(&self.draft).map_err(io_error)
    }

    /// Finished packages, newest first.
    pub fn packages(&self) -> Result<Packages> {
        let mut packages = Vec::new();
        let mut unreadable = 0;
        // A damaged edit must not hide the packages. It still keeps them from being shared.
        let edited = self.edited().ok().flatten().map(|e| e.id);
        for entry in fs::read_dir(&self.packages).map_err(io_error)? {
            let path = entry.map_err(io_error)?.path();
            if path.extension().and_then(|e| e.to_str()) != Some(FILE_EXTENSION) {
                continue;
            }
            let size_ok = fs::metadata(&path)
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_PACKAGE_BYTES as u64);
            if !size_ok {
                unreadable += 1;
                continue;
            }
            let capture = fs::read(&path)
                .ok()
                .and_then(|bytes| Capture::decode(&bytes).ok());
            let Some(capture) = capture else {
                unreadable += 1;
                continue;
            };
            packages.push(Package {
                id: capture.id,
                captured_at: capture.captured_at,
                date: capture.entry_date(),
                amount: capture.amount.map(format_fi_eur),
                description: match &capture.trip {
                    Some(trip) => Some(format!("Matka: {}", trip.destination)),
                    None => capture.description,
                },
                receipt_count: capture.receipts.len(),
                shared: self.shared_marker(capture.id).exists(),
                editing: edited == Some(capture.id),
                editable: edited != Some(capture.id) && !self.may_have_been_shared(capture.id)?,
            });
        }
        packages.sort_by_key(|p| std::cmp::Reverse((p.captured_at, p.id)));
        Ok(Packages {
            packages,
            unreadable,
        })
    }

    /// Copy packages to `dir` under per-package full-UUID subdirectories so the user-visible
    /// filename stays human-readable (`kuitti-YYYY-MM-DD-xxxxxxxx.kuitti`) while deletion cleans
    /// up by exact full UUID without prefix collisions.
    pub fn export_packages(&self, ids: &[Uuid], dir: &Path) -> Result<Vec<PathBuf>> {
        if ids.is_empty() {
            return Err("Valitse ensin paketti.".to_string());
        }
        for id in ids {
            self.refuse_edited(*id)?;
        }
        fs::create_dir_all(dir).map_err(io_error)?;
        ids.iter()
            .map(|id| {
                let bytes = self.read_package(*id)?;
                let capture = Capture::decode(&bytes).map_err(message)?;
                let date = capture.entry_date();
                let kind = capture.trip.map_or("kuitti", |_| "matka");
                let short_id = &id.simple().to_string()[..8];
                let pkg_dir = dir.join(id.to_string());
                fs::create_dir_all(&pkg_dir).map_err(io_error)?;
                let path = pkg_dir.join(format!("{kind}-{date}-{short_id}.{FILE_EXTENSION}"));
                write_atomically(&path, &bytes)?;
                Ok(path)
            })
            .collect()
    }

    fn read_package(&self, id: Uuid) -> Result<Vec<u8>> {
        let path = self.package_path(id);
        let meta = fs::metadata(&path).map_err(io_error)?;
        if !meta.is_file() || meta.len() > MAX_PACKAGE_BYTES as u64 {
            return Err(message(CaptureError::TooLarge));
        }
        fs::read(&path).map_err(io_error)
    }

    /// The opened package will be replaced under the same id, so its old version must not leave.
    fn refuse_edited(&self, id: Uuid) -> Result<()> {
        match self.edited()? {
            Some(edited) if edited.id == id => Err(BEING_EDITED.to_string()),
            _ => Ok(()),
        }
    }

    fn may_have_been_shared(&self, id: Uuid) -> Result<bool> {
        for marker in [self.shared_marker(id), self.sharing_marker(id)] {
            if marker.try_exists().map_err(io_error)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Note that copies are about to leave the phone, so that these packages can't be changed
    /// even if the app closes before `mark_shared`. Returns the ones that were not noted before,
    /// for `forget_sharing`.
    pub fn note_sharing(&self, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        let mut noted = Vec::new();
        for id in ids {
            let result = self.may_have_been_shared(*id).and_then(|shared| {
                if !shared {
                    noted.push(*id);
                    write_atomically(&self.sharing_marker(*id), b"")?;
                }
                Ok(())
            });
            if let Err(e) = result {
                self.forget_sharing(&noted);
                return Err(e);
            }
        }
        Ok(noted)
    }

    /// Nothing left the phone after all.
    pub fn forget_sharing(&self, noted: &[Uuid]) {
        for id in noted {
            let _ = fs::remove_file(self.sharing_marker(*id));
        }
    }

    /// One failure doesn't keep the other packages from being marked.
    pub fn mark_shared(&self, ids: &[Uuid]) -> Result<()> {
        let mut result = Ok(());
        for id in ids {
            if let Err(e) = write_atomically(&self.shared_marker(*id), b"") {
                result = Err(e);
            }
        }
        result
    }

    /// Count a successful share. Returns the turn for `rating_asked` when it is time to ask for a
    /// rating: on the 5th share, when the user knows the app, and then on every 20th. The stores
    /// limit the dialog further.
    /// Until `rating_asked`, the count stays where it is and every share asks again.
    /// A count that cannot be read or stored asks nothing, and never makes sharing fail.
    pub fn count_share(&self) -> Option<u32> {
        let mut count = self.read_share_count().ok()?;
        if !rating_due(count) {
            count = count.saturating_add(1);
        }
        (self.write_share_count(count) && rating_due(count)).then_some(count)
    }

    /// The phone was asked to show the rating dialog, so the next turn is 20 shares away.
    /// `turn` is from `count_share`. Two shares in a row can both have asked for the same turn.
    pub fn rating_asked(&self, turn: u32) {
        if self.read_share_count().is_ok_and(|count| count == turn) {
            self.write_share_count(turn.saturating_add(1));
        }
    }

    fn read_share_count(&self) -> io::Result<u32> {
        match fs::read(&self.share_count) {
            Ok(count) => Ok(String::from_utf8_lossy(&count).parse().unwrap_or(0)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn write_share_count(&self, count: u32) -> bool {
        write_atomically(&self.share_count, count.to_string().as_bytes()).is_ok()
    }

    pub fn delete_package(&self, id: Uuid) -> Result<()> {
        // The package may be the only sign that a leftover draft was saved. Without it, the
        // draft could be saved again under an id that kirja has already imported.
        self.clear_saved_draft()?;
        self.refuse_edited(id)?;
        fs::remove_file(self.package_path(id)).map_err(io_error)?;
        for marker in [self.shared_marker(id), self.sharing_marker(id)] {
            match fs::remove_file(marker) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io_error(e)),
                _ => {}
            }
        }
        Ok(())
    }

    fn package_path(&self, id: Uuid) -> PathBuf {
        self.packages.join(format!("{id}.{FILE_EXTENSION}"))
    }

    fn shared_marker(&self, id: Uuid) -> PathBuf {
        self.packages.join(format!("{id}.shared"))
    }

    fn sharing_marker(&self, id: Uuid) -> PathBuf {
        self.packages.join(format!("{id}.sharing"))
    }
}

/// Delete exported share copies belonging to the exact full package `id`
/// (`share/{attempt_uuid}/{full_uuid}/kuitti-*.kuitti`), pruning empty directories.
pub fn remove_exported_package(dir: &Path, id: Uuid) {
    let full_id = id.to_string();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            let pkg_dir = path.join(&full_id);
            if pkg_dir.is_dir() {
                let _ = fs::remove_dir_all(&pkg_dir);
                // Prune the attempt directory once empty; non-empty dirs fail harmlessly.
                let _ = fs::remove_dir(&path);
            }
        }
    }
}

/// Delete the copies made for shares more than a day ago. Newer ones may still be in use: a
/// mail app can read the file only when the message is sent.
pub fn remove_old_exports(dir: &Path) {
    let max_age = Duration::from_secs(24 * 60 * 60);
    let is_old = |path: &Path| {
        fs::metadata(path)
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().unwrap_or_default())
            .is_ok_and(|age| age > max_age)
    };
    fn prune_dir(dir: &Path, is_old: &impl Fn(&Path) -> bool) -> bool {
        let dir_is_old = is_old(dir);
        let mut removed_any = false;
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if prune_dir(&path, is_old) {
                    removed_any = true;
                }
            } else if is_old(&path) && fs::remove_file(&path).is_ok() {
                removed_any = true;
            }
        }
        if dir_is_old || removed_any {
            fs::remove_dir(dir).is_ok()
        } else {
            false
        }
    }
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = prune_dir(&path, &is_old);
        } else if is_old(&path) {
            let _ = fs::remove_file(&path);
        }
    }
}

fn write_details(dir: &Path, details: &Details) -> Result<()> {
    let json = serde_json::to_vec(details).map_err(|e| e.to_string())?;
    if json.len() > MAX_DRAFT_DETAILS_BYTES {
        return Err("Kuittitiedot ovat liian pitkät.".to_string());
    }
    write_atomically(&dir.join("details.json"), &json)
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Never leaves half a receipt behind under its real name. Once this returns, the file is
/// still there after a power cut.
pub fn write_atomically(path: &Path, content: &[u8]) -> Result<()> {
    let tmp = path.with_file_name("incomplete.tmp");
    let write = || -> io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        io::Write::write_all(&mut file, content)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        path.parent().map_or(Ok(()), sync_dir)
    };
    write().map_err(io_error)
}

/// A new or renamed file survives a power cut only when its directory is on disk as well.
fn sync_dir(dir: &Path) -> io::Result<()> {
    // Windows, where only the tests run, cannot open a directory as a file.
    if cfg!(unix) {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// The facts of the trip. The package checks their limits.
fn read_trip(typed: &TravelClaimInput) -> Result<TravelClaim> {
    let mut trip = typed.parse().map_err(|e| e.to_string())?;
    let clean = |text: &mut String| *text = clean_text(text, false).unwrap_or_default();
    clean(&mut trip.traveller);
    clean(&mut trip.purpose);
    clean(&mut trip.destination);
    clean(&mut trip.transport);
    trip.route = trip.route.and_then(|r| clean_text(&r, false));
    for cost in &mut trip.costs {
        clean(&mut cost.description);
    }
    Ok(trip)
}

/// Pasted text may contain tabs and invisible characters, which the format refuses.
fn clean_text(raw: &str, multiline: bool) -> Option<String> {
    let text: String = raw
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .map(|c| match c {
            '\n' if multiline => c,
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

const BAD_AMOUNT: &str = "Tarkista summa. Kirjoita se muodossa 12,50.";

const UNFINISHED_RECEIPTS: &str =
    "Lomakkeella on kuitteja, joita ei ole tallennettu. Tallenna paketti tai poista ne ensin.";
const UNFINISHED_PURCHASE: &str =
    "Lomakkeen Kuitti-puolella on keskeneräisiä tietoja. Tallenna tai tyhjennä ne ensin.";
const UNFINISHED_TRIP: &str =
    "Lomakkeen Matka-puolella on keskeneräisiä tietoja. Tallenna tai tyhjennä ne ensin.";
const EDITING_ANOTHER: &str = "Pakettia muokataan jo. Tallenna tai peruuta muutokset ensin.";
const BEING_EDITED: &str = "Paketin muokkaus on kesken. Tallenna tai peruuta muutokset ensin.";
const ALREADY_SHARED: &str =
    "Paketti on jo jaettu, tai sen jakaminen on jäänyt kesken. Sitä ei voi enää muokata.";

fn io_error(e: io::Error) -> String {
    format!("Tallennus puhelimeen ei onnistunut: {e}")
}

fn message(e: CaptureError) -> String {
    match e {
        CaptureError::ReceiptCount(_) => {
            format!("Yhteen pakettiin mahtuu enintään {MAX_RECEIPTS} kuittia.")
        }
        CaptureError::TooLarge => "Kuitit ovat yhteensä liian suuria (enintään 50 Mt).".into(),
        CaptureError::Receipt(DomainError::ReceiptTooLarge { .. }) => {
            "Tiedosto on liian suuri (enintään 25 Mt).".into()
        }
        CaptureError::Receipt(DomainError::UnsupportedReceiptMimeType(_)) => {
            "Vain PDF-, JPEG- ja PNG-tiedostot käyvät.".into()
        }
        CaptureError::Receipt(DomainError::InvalidMoney(_))
        | CaptureError::InvalidField {
            field: "amount", ..
        } => BAD_AMOUNT.into(),
        CaptureError::InvalidField {
            field: "description",
            ..
        } => format!("Selite on liian pitkä (enintään {MAX_DESCRIPTION_CHARS} merkkiä)."),
        CaptureError::InvalidField { field: "note", .. } => {
            format!("Muistiinpano on liian pitkä (enintään {MAX_NOTE_CHARS} merkkiä).")
        }
        e => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0 photo";
    const PDF: &[u8] = b"%PDF-1.7 receipt";

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn now() -> DateTime<FixedOffset> {
        "2026-12-24T00:30:00+02:00".parse().unwrap()
    }

    #[test]
    fn a_saved_package_is_what_kirja_imports() {
        let (dir, store) = store();
        store.add_draft_receipt("photo.jpg", JPEG.to_vec()).unwrap();
        store.add_draft_receipt("../lasku", PDF.to_vec()).unwrap();
        let id = store
            .save_package(
                &Details {
                    date: "2026-12-20".into(),
                    amount: " 1 234,5 € ".into(),
                    description: " Kahvit\tja pulla ".into(),
                    note: "rivi 1\r\nrivi 2\u{202E}".into(),
                    ..Details::default()
                },
                now(),
            )
            .unwrap();
        let files = store
            .export_packages(&[id], &dir.path().join("share"))
            .unwrap();
        let name = files[0].file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("kuitti-2026-12-20-") && name.ends_with(".kuitti"));

        let c = Capture::decode(&fs::read(&files[0]).unwrap()).unwrap();
        assert_eq!(c.id, id);
        assert_eq!(c.captured_at, now());
        assert_eq!(c.amount.unwrap().to_string(), "1234.50");
        assert_eq!(c.description.as_deref(), Some("Kahvit ja pulla"));
        assert_eq!(c.note.as_deref(), Some("rivi 1\nrivi 2"));
        assert_eq!(c.receipts[0].content(), JPEG);
        assert_eq!(c.receipts[1].content(), PDF);
        assert_eq!(c.receipts[1].filename(), "_lasku.pdf");
        assert!(store.draft_receipts().unwrap().is_empty());
    }

    fn typed_trip() -> Details {
        Details {
            // Typed before the user chose the trip.
            amount: "abc".into(),
            description: "Kahvi".into(),
            note: "Muistiinpano".into(),
            is_trip: true,
            trip: TravelClaimInput {
                traveller: "Testi Matkaaja".into(),
                purpose: "Asiakas\ttapaaminen".into(),
                destination: "Tampere".into(),
                transport: "Oma auto".into(),
                start_date: "2026-03-03".into(),
                start_time: "08:00".into(),
                end_date: "2026-03-04".into(),
                end_time: "12:05".into(),
                kilometres: "120,5".into(),
                per_diem: true,
                free_meals: vec!["2".into()],
                ..TravelClaimInput::default()
            },
            meals_by_day: [("2026-03-03".to_string(), "2".to_string())].into(),
            ..Details::default()
        }
    }

    #[test]
    fn a_trip_is_saved_without_receipts_or_with_them() {
        let (dir, store) = store();
        let id = store.save_package(&typed_trip(), now()).unwrap();
        let files = store
            .export_packages(&[id], &dir.path().join("share"))
            .unwrap();
        let name = files[0].file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("matka-2026-03-04-"), "{name}");
        let c = Capture::decode(&fs::read(&files[0]).unwrap()).unwrap();
        assert_eq!((c.date, c.amount, c.description), (None, None, None));
        assert_eq!(c.note.as_deref(), Some("Muistiinpano"));
        assert!(c.receipts.is_empty());
        let trip = c.trip.unwrap();
        assert_eq!(trip.purpose, "Asiakas tapaaminen");
        assert_eq!(trip.kilometres.to_string(), "120.5");
        assert_eq!(trip.free_meals, Some(vec![2, 0]));
        assert_eq!(store.draft_details().unwrap(), Details::default());

        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        store.save_package(&typed_trip(), now()).unwrap();
        let mut packages = store.packages().unwrap().packages;
        packages.sort_by_key(|p| p.receipt_count);
        let counts: Vec<_> = packages.iter().map(|p| p.receipt_count).collect();
        assert_eq!(counts, [0, 1]);
        assert_eq!(packages[0].description.as_deref(), Some("Matka: Tampere"));
        assert_eq!(packages[0].date.to_string(), "2026-03-04");
    }

    #[test]
    fn a_refused_trip_keeps_the_draft_and_its_receipts() {
        let (_dir, store) = store();
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        let refused = |change: &dyn Fn(&mut TravelClaimInput), text: &str| {
            let mut details = typed_trip();
            change(&mut details.trip);
            store.save_draft_details(&details).unwrap();
            let error = store.save_package(&details, now()).unwrap_err();
            assert!(error.contains(text), "{error}");
            assert_eq!(store.draft_details().unwrap(), details);
            assert_eq!(store.draft_receipts().unwrap().len(), 1);
        };
        refused(&|t| t.traveller.clear(), "Matkustajan nimi puuttuu");
        refused(&|t| t.end_time.clear(), "Matkan loppu: kellonaika puuttuu");
        refused(&|t| t.end_date = "2026-03-01".into(), "päätyttävä");
        refused(&|t| t.kilometres = "x".into(), "Kilometrit eivät kelpaa");
        assert!(store.packages().unwrap().packages.is_empty());
    }

    #[test]
    fn details_from_an_earlier_version_still_open() {
        let (dir, store) = store();
        let json = br#"{"date":"","amount":"5","description":"Kahvi","note":""}"#;
        fs::write(dir.path().join("draft/details.json"), json).unwrap();
        let details = store.draft_details().unwrap();
        assert_eq!((details.amount.as_str(), details.is_trip), ("5", false));
    }

    #[test]
    fn the_draft_survives_a_restart_and_a_refused_save() {
        let (dir, store) = store();
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        store.add_draft_receipt("b.jpg", JPEG.to_vec()).unwrap();
        store.add_draft_receipt("c.jpg", JPEG.to_vec()).unwrap();
        let ids =
            |s: &Store| -> Vec<u64> { s.draft_receipts().unwrap().iter().map(|r| r.id).collect() };
        let [a, b, c] = ids(&store)[..] else { panic!() };
        store.remove_draft_receipt(b).unwrap();
        for amount in ["abc", "0", "-5", "1e5"] {
            let details = Details {
                amount: amount.into(),
                ..Details::default()
            };
            assert_eq!(store.save_package(&details, now()).unwrap_err(), BAD_AMOUNT);
        }
        let reopened = Store::open(dir.path()).unwrap();
        assert_eq!(ids(&reopened), [a, c]);
    }

    #[test]
    fn a_removed_receipts_id_is_not_given_to_another() {
        let (_dir, store) = store();
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        let old = store.draft_receipts().unwrap()[0].id;
        store.remove_draft_receipt(old).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        store.add_draft_receipt("b.jpg", JPEG.to_vec()).unwrap();
        assert!(store.remove_draft_receipt(old).is_err());
        assert_eq!(store.draft_receipts().unwrap().len(), 1);
    }

    #[test]
    fn typed_details_belong_to_one_purchase() {
        let (dir, store) = store();
        let details = Details {
            amount: "12,".into(),
            ..Details::default()
        };
        assert_eq!(store.draft_details().unwrap(), Details::default());
        store.save_draft_details(&details).unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.draft_details().unwrap(), details);

        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        let id = store.save_package(&Details::default(), now()).unwrap();
        assert_eq!(store.draft_details().unwrap(), Details::default());

        // As if the app had been closed before the saved purchase was cleared.
        store.save_draft_details(&details).unwrap();
        fs::write(dir.path().join("draft/id"), id.to_string()).unwrap();
        assert_eq!(store.draft_details().unwrap(), Details::default());
    }

    fn package_bytes(store: &Store, id: Uuid) -> Vec<u8> {
        fs::read(store.package_path(id)).unwrap()
    }

    /// A package with two receipts, the first of which is a photo.
    fn saved_purchase(store: &Store) -> Uuid {
        store
            .add_draft_receipt("kuitti.jpg", JPEG.to_vec())
            .unwrap();
        store.add_draft_receipt("lasku.pdf", PDF.to_vec()).unwrap();
        let details = Details {
            date: "2026-12-20".into(),
            amount: "1 234,5".into(),
            description: "Kahvi".into(),
            note: "rivi 1\nrivi 2".into(),
            ..Details::default()
        };
        store.save_package(&details, now()).unwrap()
    }

    fn later() -> DateTime<FixedOffset> {
        "2026-12-31T12:00:00+02:00".parse().unwrap()
    }

    #[test]
    fn an_opened_purchase_is_changed_and_keeps_its_id_and_time() {
        let (dir, store) = store();
        let id = saved_purchase(&store);
        let original = package_bytes(&store, id);
        store.edit_package(id).unwrap();
        assert!(store.is_editing().unwrap());
        let mut details = store.draft_details().unwrap();
        assert_eq!(
            (details.date.as_str(), details.amount.as_str()),
            ("2026-12-20", "1234,50")
        );
        assert_eq!(details.note, "rivi 1\nrivi 2");
        let receipts = store.draft_receipts().unwrap();
        assert_eq!(receipts[0].filename, "kuitti.jpg");
        assert_eq!(store.draft_receipt_content(receipts[0].id).unwrap(), JPEG);
        assert_eq!(store.draft_receipt_content(receipts[1].id).unwrap(), PDF);
        // The share plugin reads text only from photos in `draft`.
        let file = store.draft_file(receipts[0].id).unwrap();
        assert!(file.starts_with(dir.path().join("draft")));

        // Saving without changes gives the same package.
        store.save_package(&details, later()).unwrap();
        assert!(!store.is_editing().unwrap());
        assert!(package_bytes(&store, id) == original);

        store.edit_package(id).unwrap();
        let receipts = store.draft_receipts().unwrap();
        store.remove_draft_receipt(receipts[0].id).unwrap();
        store
            .add_draft_receipt("uusi.jpg", b"\xFF\xD8\xFF\xE0 new".to_vec())
            .unwrap();
        details.amount = "5".into();
        assert!(package_bytes(&store, id) == original);
        assert_eq!(store.save_package(&details, later()).unwrap(), id);

        let c = Capture::decode(&package_bytes(&store, id)).unwrap();
        assert_eq!((c.id, c.captured_at), (id, now()));
        assert_eq!(c.amount.unwrap().to_string(), "5.00");
        let names: Vec<_> = c.receipts.iter().map(|r| r.filename()).collect();
        assert_eq!(names, ["lasku.pdf", "uusi.jpg"]);
        assert_eq!(store.packages().unwrap().packages.len(), 1);
        // The next purchase starts empty and becomes a package of its own.
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(store.draft_details().unwrap(), Details::default());
        assert_ne!(saved_purchase(&store), id);
    }

    #[test]
    fn an_opened_trip_is_as_the_user_typed_it() {
        let (_dir, store) = store();
        let mut details = typed_trip();
        details.trip.passengers = "2".into();
        details.trip.costs = vec![TravelCostInput {
            description: "Hotelli".into(),
            amount: "1113,5".into(),
        }];
        let id = store.save_package(&details, now()).unwrap();
        let original = package_bytes(&store, id);
        store.edit_package(id).unwrap();

        let opened = store.draft_details().unwrap();
        // What was typed for a purchase is not in the package.
        assert_eq!(
            (opened.amount.as_str(), opened.description.as_str()),
            ("", "")
        );
        let mut expected = details.trip;
        expected.purpose = "Asiakas tapaaminen".into();
        expected.free_meals = vec!["2".into(), "".into()];
        expected.costs[0].amount = "1113,50".into();
        assert_eq!(opened.trip, expected);
        let meals = [("2026-03-03", "2"), ("2026-03-04", "")];
        let meals = meals.map(|(day, count)| (day.to_string(), count.to_string()));
        assert_eq!(opened.meals_by_day, meals.into());

        store.save_package(&opened, later()).unwrap();
        assert!(package_bytes(&store, id) == original);
    }

    #[test]
    fn meals_get_the_same_days_as_in_the_form_when_the_clocks_change() {
        // From 0.30 to 23.30 is 24 hours when the clocks are turned back.
        let input = TravelClaimInput {
            start_date: "2026-10-25".into(),
            start_time: "00:30".into(),
            end_date: "2026-10-26".into(),
            end_time: "12:00".into(),
            per_diem: true,
            free_meals: vec!["1".into(), "2".into()],
            ..TravelClaimInput::default()
        };
        let trip = input.parse().unwrap();
        let meals = [("2026-10-25", "1"), ("2026-10-25+", "2")];
        let meals = meals.map(|(day, count)| (day.to_string(), count.to_string()));
        assert_eq!(meals_by_day(&trip), meals.into());
        let mut without = trip;
        without.free_meals = None;
        assert!(meals_by_day(&without).is_empty());
        assert!(!super::typed_trip(&without).per_diem);
    }

    #[test]
    fn a_cancelled_edit_leaves_the_package_as_it_was() {
        let (_dir, store) = store();
        let id = saved_purchase(&store);
        let original = package_bytes(&store, id);
        store.edit_package(id).unwrap();
        let receipt = store.draft_receipts().unwrap()[0].id;
        store.remove_draft_receipt(receipt).unwrap();
        store.save_draft_details(&typed_trip()).unwrap();
        store.cancel_edit().unwrap();
        assert!(package_bytes(&store, id) == original);
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(store.draft_details().unwrap(), Details::default());
        store.cancel_edit().unwrap(); // Nothing is open any more.
        assert!(store.packages().unwrap().packages[0].editable);
    }

    #[test]
    fn a_package_is_not_opened_over_an_unfinished_form() {
        let (_dir, store) = store();
        let id = saved_purchase(&store);
        let refused = |error: &str| {
            assert_eq!(store.edit_package(id).unwrap_err(), error);
        };
        let start = |change: &dyn Fn(&mut Details)| {
            let mut details = Details::default();
            change(&mut details);
            store.save_draft_details(&details).unwrap();
            details
        };
        let details = start(&|d| d.trip.destination = "Tampere".into());
        refused(UNFINISHED_TRIP);
        assert_eq!(store.draft_details().unwrap(), details);
        start(&|d| {
            d.is_trip = true;
            d.note = "Lounas".into();
        });
        refused(UNFINISHED_PURCHASE);
        start(&|d| d.trip.per_diem = true);
        refused(UNFINISHED_TRIP);
        start(&|d| {
            d.trip.costs = vec![TravelCostInput {
                amount: "5".into(),
                ..TravelCostInput::default()
            }]
        });
        refused(UNFINISHED_TRIP);

        // The chosen kind, an empty cost row and meals of days that are gone are not a purchase.
        start(&|d| {
            d.is_trip = true;
            d.trip.costs = vec![TravelCostInput::default()];
            d.meals_by_day = [("2026-03-03".to_string(), "2".to_string())].into();
        });
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        refused(UNFINISHED_RECEIPTS);
        assert_eq!(store.draft_receipts().unwrap().len(), 1);
        let receipt = store.draft_receipts().unwrap()[0].id;
        store.remove_draft_receipt(receipt).unwrap();
        store.edit_package(id).unwrap();
        refused(EDITING_ANOTHER);
    }

    #[test]
    fn an_opened_package_is_neither_shared_nor_deleted() {
        let (dir, store) = store();
        let id = saved_purchase(&store);
        let other = saved_purchase(&store);
        store.edit_package(id).unwrap();
        let share = dir.path().join("share");
        assert_eq!(
            store.export_packages(&[other, id], &share).unwrap_err(),
            BEING_EDITED
        );
        assert!(!share.exists());
        assert_eq!(store.delete_package(id).unwrap_err(), BEING_EDITED);
        store.export_packages(&[other], &share).unwrap();
        store.delete_package(other).unwrap();
        let package = &store.packages().unwrap().packages[0];
        assert!(package.editing && !package.editable);
        store.cancel_edit().unwrap();
        store.delete_package(id).unwrap();
    }

    #[test]
    fn a_package_that_may_have_been_shared_is_not_opened() {
        let (dir, store) = store();
        let id = saved_purchase(&store);
        let noted = store.note_sharing(&[id]).unwrap();
        assert_eq!(noted, [id]);
        // The app closes while the share sheet is open.
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.edit_package(id).unwrap_err(), ALREADY_SHARED);
        let package = &store.packages().unwrap().packages[0];
        assert!(!package.shared && !package.editable);
        // Closing the sheet the next time says nothing about the first one.
        let noted = store.note_sharing(&[id]).unwrap();
        store.forget_sharing(&noted);
        assert_eq!(store.edit_package(id).unwrap_err(), ALREADY_SHARED);

        let cancelled = saved_purchase(&store);
        let noted = store.note_sharing(&[cancelled]).unwrap();
        store.forget_sharing(&noted);
        store.edit_package(cancelled).unwrap();
        store.cancel_edit().unwrap();
        store.mark_shared(&[cancelled]).unwrap();
        assert_eq!(store.edit_package(cancelled).unwrap_err(), ALREADY_SHARED);

        store.delete_package(id).unwrap();
        assert!(!store.sharing_marker(id).exists());
    }

    #[test]
    fn an_edit_survives_a_restart_and_a_refused_save() {
        let (dir, store) = store();
        let id = saved_purchase(&store);
        let original = package_bytes(&store, id);
        store.edit_package(id).unwrap();
        store.add_draft_receipt("c.jpg", JPEG.to_vec()).unwrap();
        let mut details = store.draft_details().unwrap();
        details.amount = "abc".into();
        store.save_draft_details(&details).unwrap();
        assert!(store.save_package(&details, later()).is_err());

        let store = Store::open(dir.path()).unwrap();
        assert!(store.is_editing().unwrap());
        assert_eq!(store.draft_details().unwrap(), details);
        assert_eq!(store.draft_receipts().unwrap().len(), 3);
        assert!(package_bytes(&store, id) == original);
    }

    #[test]
    fn an_interrupted_opening_or_cancelling_leaves_an_empty_form() {
        let (dir, store) = store();
        let id = saved_purchase(&store);
        let original = package_bytes(&store, id);
        store.edit_package(id).unwrap();
        // As if the app had been closed just before the last rename of an opening, or just
        // after the first one of a cancelled or saved edit.
        fs::rename(store.edit(), store.closed_edit()).unwrap();
        assert!(!store.is_editing().unwrap());
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(store.draft_details().unwrap(), Details::default());
        store.edit_package(id).unwrap(); // Also over the leftovers.
        fs::rename(store.edit(), store.closed_edit()).unwrap();

        let store = Store::open(dir.path()).unwrap();
        assert!(!store.closed_edit().exists());
        assert!(!store.is_editing().unwrap());
        assert!(package_bytes(&store, id) == original);
        store.edit_package(id).unwrap();
        assert_eq!(store.draft_receipts().unwrap().len(), 2);
    }

    #[test]
    fn a_failed_opening_leaves_an_empty_form() {
        let (_dir, store) = store();
        let id = saved_purchase(&store);
        let bytes = package_bytes(&store, id);
        fs::write(store.package_path(id), &bytes[..bytes.len() - 1]).unwrap();
        assert!(store.edit_package(id).is_err());
        assert!(store.edit_package(Uuid::new_v4()).is_err());
        assert!(!store.is_editing().unwrap());
        assert!(store.draft_receipts().unwrap().is_empty());
    }

    #[test]
    fn an_interrupted_save_of_an_edit_is_repeated_into_the_same_package() {
        let (dir, store) = store();
        let id = saved_purchase(&store);
        store.edit_package(id).unwrap();
        let mut details = store.draft_details().unwrap();
        details.amount = "5".into();
        store.save_draft_details(&details).unwrap();
        // The new version is on disk, but closing the form fails.
        let blocker = store.closed_edit();
        fs::write(&blocker, b"").unwrap();
        assert!(store.save_package(&details, later()).is_err());
        let saved = package_bytes(&store, id);
        let capture = Capture::decode(&saved).unwrap();
        assert_eq!(capture.amount.unwrap().to_string(), "5.00");
        fs::remove_file(&blocker).unwrap();

        let store = Store::open(dir.path()).unwrap();
        assert!(store.is_editing().unwrap());
        assert_eq!(store.draft_details().unwrap(), details);
        assert_eq!(store.save_package(&details, later()).unwrap(), id);
        assert!(package_bytes(&store, id) == saved);
        assert_eq!(store.packages().unwrap().packages.len(), 1);
        assert!(!store.is_editing().unwrap());
    }

    #[test]
    fn a_damaged_edit_can_be_cancelled_and_does_not_hide_the_packages() {
        let (_dir, store) = store();
        let id = saved_purchase(&store);
        store.edit_package(id).unwrap();
        fs::write(store.edit().join("package.json"), b"{").unwrap();
        assert!(store.is_editing().unwrap());
        assert_eq!(store.packages().unwrap().packages.len(), 1);
        // Which package it was is not known, so none may leave or go.
        let share = store.packages.join("share");
        assert!(store.export_packages(&[id], &share).is_err());
        assert!(store.delete_package(id).is_err());
        assert!(store.save_package(&Details::default(), later()).is_err());
        store.cancel_edit().unwrap();
        store.edit_package(id).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_old_version_and_the_edit_stay_if_the_new_one_cannot_be_written() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        let id = saved_purchase(&store);
        let original = package_bytes(&store, id);
        store.edit_package(id).unwrap();
        let mode = |mode| {
            fs::set_permissions(&store.packages, fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o500);
        assert!(store.save_package(&Details::default(), later()).is_err());
        mode(0o700);
        assert!(package_bytes(&store, id) == original);
        assert!(store.is_editing().unwrap());
        assert_eq!(store.draft_receipts().unwrap().len(), 2);
    }

    #[test]
    fn only_old_exports_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old.kuitti"), dir.path().join("new.kuitti"));
        fs::write(&new, b"").unwrap();
        let two_days_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        fs::File::create(&old)
            .unwrap()
            .set_modified(two_days_ago)
            .unwrap();
        remove_old_exports(dir.path());
        assert!(!old.exists() && new.exists());
        remove_old_exports(&dir.path().join("missing"));
    }

    #[test]
    fn an_interrupted_save_is_finished_and_not_repeated() {
        let (dir, store) = store();
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        store.add_draft_receipt("b.jpg", JPEG.to_vec()).unwrap();
        let id = store.save_package(&Details::default(), now()).unwrap();

        // As if the app had been closed when only the first receipt was removed.
        fs::write(dir.path().join("draft/id"), id.to_string()).unwrap();
        fs::write(dir.path().join("draft/0002_b.jpg"), JPEG).unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(store.packages().unwrap().packages[0].receipt_count, 2);

        store.add_draft_receipt("c.jpg", JPEG.to_vec()).unwrap();
        assert_ne!(store.save_package(&Details::default(), now()).unwrap(), id);
        assert_eq!(store.packages().unwrap().packages.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn the_draft_is_kept_until_the_package_is_safely_on_disk() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        let mode = |mode| {
            fs::set_permissions(&store.packages, fs::Permissions::from_mode(mode)).unwrap();
        };
        // Files can be written to the directory, but it cannot be opened for syncing.
        mode(0o300);
        assert!(store.save_package(&Details::default(), now()).is_err());
        assert!(store.draft_receipts().is_err());
        assert_eq!(fs::read_dir(&store.draft).unwrap().count(), 2); // the receipt and `id`

        mode(0o700);
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(store.packages().unwrap().packages.len(), 1);
    }

    #[test]
    fn deleting_a_package_does_not_bring_its_draft_back() {
        let (dir, store) = store();
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        let id = store.save_package(&Details::default(), now()).unwrap();
        // As if clearing the draft had failed.
        fs::write(dir.path().join("draft/id"), id.to_string()).unwrap();
        fs::write(dir.path().join("draft/1_a.jpg"), JPEG).unwrap();
        store.delete_package(id).unwrap();
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(store.existing_draft_id(), None);
    }

    #[test]
    fn limits_are_checked_when_a_receipt_is_added() {
        let (_dir, store) = store();
        assert!(store.save_package(&Details::default(), now()).is_err());
        assert!(store.add_draft_receipt("a.jpg", b"text".to_vec()).is_err());
        for _ in 0..MAX_RECEIPTS {
            store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        }
        assert!(store.add_draft_receipt("a.jpg", JPEG.to_vec()).is_err());
        assert_eq!(store.draft_receipts().unwrap().len(), MAX_RECEIPTS);
    }

    #[test]
    fn a_rating_is_asked_on_the_5th_share_and_then_every_20th() {
        let (dir, store) = store();
        let count = dir.path().join("share-count");
        let share = |_: &u32| {
            let turn = store.count_share();
            if let Some(turn) = turn {
                store.rating_asked(turn);
                store.rating_asked(turn); // A second answer changes nothing.
            }
            turn.is_some()
        };
        let asked: Vec<u32> = (1..=50).filter(share).collect();
        assert_eq!(asked, [5, 25, 45]);

        // A damaged count starts over.
        fs::write(&count, b"\xFF junk").unwrap();
        assert_eq!(store.count_share(), None);
        assert_eq!(fs::read(&count).unwrap(), b"1");

        // A count that cannot be stored never asks, or every share would.
        for stored in ["4", "5"] {
            fs::write(&count, stored).unwrap();
            fs::create_dir(dir.path().join("incomplete.tmp")).unwrap();
            assert_eq!(store.count_share(), None);
            fs::remove_dir(dir.path().join("incomplete.tmp")).unwrap();
        }
    }

    #[test]
    fn a_skipped_rating_is_asked_on_the_next_share() {
        let (dir, store) = store();
        let asked: Vec<u32> = (1..=7).filter(|_| store.count_share().is_some()).collect();
        assert_eq!(asked, [5, 6, 7]);

        // It is remembered over a restart, and the next turn is 20 shares after the asked one.
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.count_share(), Some(5));
        store.rating_asked(5);
        let asked: Vec<u32> = (1..=20).filter(|_| store.count_share().is_some()).collect();
        assert_eq!(asked, [20]);

        // A late answer to an earlier turn does not use up this one.
        store.rating_asked(5);
        assert_eq!(store.count_share(), Some(26));
    }

    #[test]
    fn packages_are_listed_shared_and_deleted() {
        let (dir, store) = store();
        store.add_draft_receipt("a.jpg", JPEG.to_vec()).unwrap();
        let id = store.save_package(&Details::default(), now()).unwrap();
        fs::write(dir.path().join("packages/bad.kuitti"), b"junk").unwrap();

        let list = store.packages().unwrap();
        assert_eq!(list.unreadable, 1);
        assert_eq!(list.packages.len(), 1);
        // Half past midnight in Finland is still the previous day in UTC.
        assert_eq!(list.packages[0].date.to_string(), "2026-12-24");
        assert!(!list.packages[0].shared);

        // A marker that cannot be written does not stop the next one.
        let blocked = Uuid::new_v4();
        fs::create_dir(store.shared_marker(blocked)).unwrap();
        assert!(store.mark_shared(&[blocked, id]).is_err());
        assert!(store.packages().unwrap().packages[0].shared);
        store.delete_package(id).unwrap();
        assert!(store.packages().unwrap().packages.is_empty());
        assert!(!store.shared_marker(id).exists());
    }
}
