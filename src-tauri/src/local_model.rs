//! Suggestions from the language model on this computer, see `kirja-suggest`. It is used only after
//! the user has downloaded it, and only when the user asks. Nothing here changes the ledger.

use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use kirja_capture::{purchase_lines, LineSuggester, SuggestedLine};
use kirja_core::{
    names_party, shorten, Account, ReceiptMimeType, VatCode, MAX_VOUCHER_DESCRIPTION_CHARS,
};
use kirja_storage::LedgerStore;
use kirja_suggest::download::{delete_old_model, has_old_model, ModelFile, MODEL, PHOTO_MODEL};
use kirja_suggest::process::{helper_path, ModelProcess};
use kirja_suggest::protocol::Start;
use kirja_suggest::{
    computer, purchase_vat, question, seller_from_photo, PurchaseAccounts, PurchaseVat,
    MIN_CONFIDENCE, PHOTO_REQUEST,
};
use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime, State};

use super::{open_confirmed, AppState, STATE_LOST};

#[derive(Default)]
pub struct LocalModel {
    /// Where the model files are. Tests set these, and the app uses its data folder and the helper
    /// next to it.
    dir: Option<PathBuf>,
    helper: Option<PathBuf>,
    files: Option<[ModelFile; 2]>,
    /// The running helper. It ends by itself when it has had no questions for a while.
    process: Mutex<Option<ModelProcess>>,
    is_downloading: AtomicBool,
    /// Held while a download starts and while the files are deleted, so that only one happens.
    files_lock: Mutex<()>,
    cancel: AtomicBool,
    downloaded_bytes: AtomicU64,
}

impl LocalModel {
    #[cfg(all(test, unix))]
    pub fn for_test(dir: PathBuf, helper: PathBuf, files: [ModelFile; 2]) -> Self {
        Self {
            dir: Some(dir),
            helper: Some(helper),
            files: Some(files),
            ..Self::default()
        }
    }

    fn dir<R: Runtime>(&self, app: &AppHandle<R>) -> Result<PathBuf, String> {
        match &self.dir {
            Some(dir) => Ok(dir.clone()),
            None => app
                .path()
                .app_local_data_dir()
                .map(|d| d.join("models"))
                .map_err(|e| format!("Mallin kansiota ei löydy: {e}")),
        }
    }

    fn helper(&self) -> Option<PathBuf> {
        self.helper.clone().or_else(helper_path)
    }

    /// The model, and its part that reads photos.
    fn files(&self) -> [ModelFile; 2] {
        self.files.unwrap_or([MODEL, PHOTO_MODEL])
    }

    /// Run `ask` with the helper, started for these accounts.
    fn with_process<T>(
        &self,
        dir: &Path,
        accounts: PurchaseAccounts,
        ask: impl FnOnce(&mut ModelProcess) -> Result<T, String>,
    ) -> Result<T, String> {
        let helper = self
            .helper()
            .ok_or("Kielimallin apuohjelma puuttuu kirjan kansiosta.")?;
        if let Some(reason) = computer::unsuitable_reason() {
            return Err(reason);
        }
        let mut process = self.process.lock().map_err(|_| STATE_LOST.to_string())?;
        // After the lock, because the files can be deleted while this waits.
        let [model, photos] = self.files();
        if !model.is_installed(dir) {
            return Err("Kielimallia ei ole ladattu.".into());
        }
        let text = |file: ModelFile| {
            let path = file.path(dir);
            path.to_str()
                .map(str::to_string)
                .ok_or("Mallin kansion nimessä on merkkejä, joita malli ei osaa lukea.")
        };
        let start = Start {
            model: text(model)?,
            projector: photos.is_installed(dir).then(|| text(photos)).transpose()?,
            instructions: accounts.instructions,
            choices: accounts.codes,
        };
        if !process.as_mut().is_some_and(|p| p.is_for(&start)) {
            // Two models don't fit in the memory.
            *process = None;
            *process = Some(ModelProcess::start(&helper, start)?);
        }
        match process.as_mut() {
            Some(p) => ask(p),
            None => Err(STATE_LOST.into()),
        }
    }
}

#[derive(Serialize)]
pub struct ModelStatus {
    /// Whether this version of the app has the helper program.
    is_available: bool,
    /// Why the model can't be run on this computer.
    unsuitable_reason: Option<String>,
    is_installed: bool,
    /// The user has only a model of an earlier version, which isn't used any more.
    has_old_model: bool,
    /// Whether there is anything to delete, such as the part for photos without the model.
    has_files: bool,
    reads_photos: bool,
    is_downloading: bool,
    /// Of the file that is downloaded now or next: the model, and after it the part for photos.
    downloaded_bytes: u64,
    model_bytes: u64,
    photo_bytes: u64,
}

#[tauri::command]
pub fn get_model_status<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<ModelStatus, String> {
    let local = &state.local_model;
    let dir = local.dir(&app)?;
    let files = local.files();
    let is_installed = files[0].is_installed(&dir);
    let has_old_model = has_old_model(&dir);
    let is_downloading = local.is_downloading.load(Acquire);
    Ok(ModelStatus {
        is_available: local.helper().is_some(),
        unsuitable_reason: computer::unsuitable_reason(),
        is_installed,
        has_old_model: has_old_model && !is_installed,
        has_files: has_old_model
            || (files.iter()).any(|f| f.is_installed(&dir) || f.downloaded_bytes(&dir) > 0),
        reads_photos: is_installed && files[1].is_installed(&dir),
        is_downloading,
        downloaded_bytes: if is_downloading {
            local.downloaded_bytes.load(Relaxed)
        } else {
            files[usize::from(is_installed)].downloaded_bytes(&dir)
        },
        model_bytes: files[0].bytes,
        photo_bytes: files[1].bytes,
    })
}

/// Download the model, or with `photos` its part that reads photos. Goes on from where an earlier
/// download ended.
#[tauri::command]
pub async fn download_model<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    photos: bool,
) -> Result<(), String> {
    let local = Arc::clone(&state.local_model);
    if local.helper().is_none() {
        return Err("Kielimallin apuohjelma puuttuu kirjan kansiosta.".into());
    }
    if let Some(reason) = computer::unsuitable_reason() {
        return Err(reason);
    }
    let dir = local.dir(&app)?;
    let file = local.files()[usize::from(photos)];
    let downloading = Downloading::start(local, file.downloaded_bytes(&dir))?;
    blocking(move || {
        let local = &downloading.0;
        if !photos {
            // First, so that both don't need to fit on the disk.
            delete_old_model(&dir)?;
        }
        file.download(&dir, &local.downloaded_bytes, &local.cancel)
    })
    .await
}

/// A download that is going on. It ends when this is dropped, also if the download panics.
struct Downloading(Arc<LocalModel>);

impl Downloading {
    fn start(local: Arc<LocalModel>, downloaded_bytes: u64) -> Result<Self, String> {
        let lock = local.files_lock.lock().map_err(|_| STATE_LOST)?;
        if local.is_downloading.load(Acquire) {
            return Err("Mallia ladataan jo.".into());
        }
        // Before the download shows, so that this doesn't clear a cancel of it.
        local.cancel.store(false, Relaxed);
        local.downloaded_bytes.store(downloaded_bytes, Relaxed);
        local.is_downloading.store(true, Release);
        drop(lock);
        Ok(Self(local))
    }
}

impl Drop for Downloading {
    fn drop(&mut self) {
        self.0.is_downloading.store(false, Release);
    }
}

#[tauri::command]
pub fn cancel_model_download(state: State<'_, AppState>) {
    state.local_model.cancel.store(true, Relaxed);
}

/// End the model and delete its files.
#[tauri::command]
pub async fn delete_model<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let local = Arc::clone(&state.local_model);
    let dir = local.dir(&app)?;
    blocking(move || {
        // Waits for a suggestion that is being made: Windows doesn't delete open files.
        let mut process = local.process.lock().map_err(|_| STATE_LOST.to_string())?;
        let _lock = local.files_lock.lock().map_err(|_| STATE_LOST)?;
        if local.is_downloading.load(Acquire) {
            return Err("Mallia ladataan. Keskeytä lataus ensin.".into());
        }
        *process = None;
        for file in local.files() {
            file.delete(&dir)?;
        }
        delete_old_model(&dir)
    })
    .await
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| format!("Mallin käyttö epäonnistui: {e}"))?
}

/// What the model is asked with, read from the ledger.
struct Books {
    is_vat_registered: bool,
    accounts: Vec<Account>,
    vat_codes: Vec<VatCode>,
}

impl Books {
    fn read(store: &LedgerStore) -> Result<Self, String> {
        let organization = store.organization().map_err(|e| e.to_string())?;
        Ok(Self {
            is_vat_registered: organization.vat_registered,
            accounts: store.list_accounts().map_err(|e| e.to_string())?,
            vat_codes: store.list_vat_codes().map_err(|e| e.to_string())?,
        })
    }

    fn purchase_accounts(&self) -> Result<PurchaseAccounts, String> {
        PurchaseAccounts::new(&self.accounts)
            .ok_or_else(|| "Tilikartassa ei ole kulutilejä.".to_string())
    }

    /// The account the model is sure enough about, with the VAT of a purchase on `date`.
    fn choose(
        &self,
        process: &mut ModelProcess,
        text: &str,
        date: NaiveDate,
    ) -> Result<Option<(&Account, PurchaseVat<'_>)>, String> {
        if !names_party(text) {
            return Ok(None);
        }
        let (code, confidence) = process.choose(question(text))?;
        if confidence < MIN_CONFIDENCE {
            return Ok(None);
        }
        let account = self.accounts.iter().find(|a| a.code == code);
        Ok(account.and_then(|a| {
            let vat = if self.is_vat_registered {
                purchase_vat(a, &self.vat_codes, date)?
            } else {
                PurchaseVat::None
            };
            Some((a, vat))
        }))
    }
}

#[derive(Debug, Serialize)]
pub struct SuggestedAccount {
    account_code: String,
    vat_rate: String,
    vat_code: Option<String>,
    vat_account: Option<String>,
}

/// The account of a purchase from its text on a bank statement, or nothing if the model isn't sure.
#[tauri::command]
pub async fn suggest_purchase_account<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    ledger_path: String,
    text: String,
    entry_date: NaiveDate,
) -> Result<Option<SuggestedAccount>, String> {
    let local = Arc::clone(&state.local_model);
    let dir = local.dir(&app)?;
    let books = Books::read(&open_confirmed(&state, &ledger_path, "Tiliä ei ehdotettu")?)?;
    blocking(move || {
        local.with_process(&dir, books.purchase_accounts()?, |process| {
            let chosen = books.choose(process, &text, entry_date)?;
            Ok(chosen.map(|(account, vat)| {
                let (code, vat_account) = match vat {
                    PurchaseVat::None => (None, None),
                    PurchaseVat::Deductible(code, account) => (Some(code), Some(account)),
                };
                SuggestedAccount {
                    account_code: account.code.clone(),
                    vat_rate: code.map_or("0".into(), |c| c.rate.normalize().to_string()),
                    vat_code: code.map(|c| c.code.clone()),
                    vat_account: vat_account.map(str::to_string),
                }
            }))
        })
    })
    .await
}

#[derive(Debug, Default, Serialize)]
pub struct ReceiptSuggestion {
    /// The seller and the purchases, if the model read them from the photo.
    description: Option<String>,
    /// Empty if there is nothing to suggest.
    lines: Vec<SuggestedLine>,
    /// The account the model chose. Missing when the lines are from an earlier voucher.
    chosen_account: Option<String>,
}

/// The lines of a phone receipt that has none. `description` and `entry_date` are what the form has
/// now. An earlier voucher comes first. If there is none and the description names no seller, the
/// model reads the photo.
#[tauri::command]
pub async fn suggest_receipt_lines<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    ledger_path: String,
    draft_id: String,
    description: String,
    entry_date: NaiveDate,
) -> Result<ReceiptSuggestion, String> {
    let local = Arc::clone(&state.local_model);
    let dir = local.dir(&app)?;
    let store = open_confirmed(&state, &ledger_path, "Tiliöintiä ei ehdotettu")?;
    let mut draft = store
        .get_staged_voucher(&draft_id)
        .map_err(|e| e.to_string())?;
    if !LineSuggester::is_for(&draft) {
        return Err("Luonnos ei ole puhelimesta tuotu kuitti ilman tiliöintejä.".into());
    }
    // It decides the VAT rate.
    draft.entry_date = entry_date;
    let fy = store
        .get_fiscal_year(&draft.fiscal_year_id)
        .map_err(|e| e.to_string())?;
    let vouchers = store
        .list_recent_vouchers(fy.start_date)
        .map_err(|e| e.to_string())?;
    let books = Books::read(&store)?;
    let description = description.trim().to_string();
    let suggester = LineSuggester::new(&vouchers, &books.accounts, &books.vat_codes);
    if let Some(lines) = suggester.suggest_like(&draft, &description) {
        return Ok(ReceiptSuggestion {
            lines,
            ..Default::default()
        });
    }
    let photo = if !names_party(&description) {
        if !local.files()[1].is_installed(&dir) {
            return Err(
                "Kirjoita selitteeseen myyjä, tai lataa myös kuvien luku (Asetukset, F10).".into(),
            );
        }
        let receipts = store
            .list_staged_voucher_receipts(&draft_id)
            .map_err(|e| e.to_string())?;
        let first = receipts
            .iter()
            .find(|r| {
                [ReceiptMimeType::Jpeg, ReceiptMimeType::Png]
                    .iter()
                    .any(|image| r.mime_type == image.as_str())
            })
            .ok_or("Kuitissa ei ole kuvaa, jota malli osaa lukea. Kirjoita myyjä selitteeseen.")?;
        let receipt = store
            .get_staged_receipt(&first.id)
            .map_err(|e| e.to_string())?;
        Some(receipt.content)
    } else {
        None
    };
    drop(store);

    blocking(move || {
        local.with_process(&dir, books.purchase_accounts()?, |process| {
            let mut read = None;
            if let Some(photo) = &photo {
                let answer = process.read_photo(photo, PHOTO_REQUEST)?;
                let Some(text) = seller_from_photo(&answer) else {
                    return Ok(ReceiptSuggestion::default());
                };
                let suggester = LineSuggester::new(&vouchers, &books.accounts, &books.vat_codes);
                if let Some(lines) = suggester.suggest_like(&draft, &text) {
                    return Ok(ReceiptSuggestion {
                        description: Some(with_number(&text, &description)),
                        lines,
                        chosen_account: None,
                    });
                }
                read = Some(text);
            }
            let text = read.as_deref().unwrap_or(&description);
            let chosen = books.choose(process, text, draft.entry_date)?;
            let lines = chosen.map(|(account, vat)| {
                let vat = match vat {
                    PurchaseVat::None => None,
                    PurchaseVat::Deductible(code, account) => Some((code, account)),
                };
                purchase_lines(&draft, &account.code, vat)
            });
            Ok(ReceiptSuggestion {
                description: read.map(|text| with_number(&text, &description)),
                lines: lines.unwrap_or_default(),
                chosen_account: chosen.map(|(a, _)| a.code.clone()),
            })
        })
    })
    .await
}

/// What was read from the photo, with the user's description if it has a number, as `Lasku 4711`.
fn with_number(read: &str, description: &str) -> String {
    if description.chars().any(|c| c.is_ascii_digit()) {
        shorten(
            &format!("{read} — {description}"),
            MAX_VOUCHER_DESCRIPTION_CHARS,
        )
    } else {
        read.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_download_goes_on_and_a_cancel_is_for_it() {
        let local = Arc::new(LocalModel::default());
        local.cancel.store(true, Relaxed);
        let first = Downloading::start(Arc::clone(&local), 7).unwrap();
        assert!(!local.cancel.load(Relaxed));
        assert_eq!(local.downloaded_bytes.load(Relaxed), 7);
        local.cancel.store(true, Relaxed);
        assert!(Downloading::start(Arc::clone(&local), 0).is_err());
        assert!(local.cancel.load(Relaxed));
        drop(first);
        assert!(Downloading::start(local, 0).is_ok());
    }

    #[test]
    fn a_description_with_a_number_fits_in_a_voucher() {
        assert_eq!(with_number("VR", "Kuitti"), "VR");
        assert_eq!(with_number("VR", "Lasku 4711"), "VR — Lasku 4711");
        let long = with_number("VR", &"1".repeat(MAX_VOUCHER_DESCRIPTION_CHARS));
        assert_eq!(long.chars().count(), MAX_VOUCHER_DESCRIPTION_CHARS);
    }
}
