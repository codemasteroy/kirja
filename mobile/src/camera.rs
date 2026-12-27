//! Photos from the Android camera that wait to be stored as receipts.
//!
//! ```text
//! capture_<uuid>.jpg          written by the camera app
//! capture_<uuid>.jpg.receipt  "<receipt_id> <sha256>" while being stored, or "done" once stored
//! ```
//!
//! A capture may be the only copy of a receipt. It is deleted only when the receipt is in the
//! draft or the user has confirmed it, never because of an error or its age.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use kirja_capture::sha256_hex;

use crate::store::{write_atomically, Store};

/// An empty file may belong to a camera that is still open.
const EMPTY_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const NOTE_SUFFIX: &str = ".receipt";
const NOTE_DONE: &str = "done";

type Result<T> = std::result::Result<T, String>;

fn is_valid_id(id: &str) -> bool {
    id.strip_prefix("capture_")
        .and_then(|rest| rest.strip_suffix(".jpg"))
        .is_some_and(|middle| {
            !middle.is_empty()
                && middle.len() <= 64
                && middle.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        })
}

/// The id comes from the page, so it must not lead outside `dir`.
fn capture_path(dir: &Path, id: &str) -> Result<PathBuf> {
    if !is_valid_id(id) {
        return Err("Kuvaa ei löydy.".to_string());
    }
    Ok(dir.join(id))
}

fn note_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}{NOTE_SUFFIX}"))
}

fn has_content(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

pub fn capture_file(dir: &Path, id: &str) -> Result<PathBuf> {
    let path = capture_path(dir, id)?;
    if !has_content(&path) {
        return Err("Kuvaa ei löydy.".to_string());
    }
    Ok(path)
}

/// Whether the receipt was stored before the capture could be deleted.
fn is_attached(store: &Store, dir: &Path, id: &str) -> Result<bool> {
    let Ok(note) = fs::read_to_string(note_path(dir, id)) else {
        return Ok(false);
    };
    let note = note.trim();
    if note == NOTE_DONE {
        return Ok(true);
    }
    let Some((raw_id, expected_sha256)) = note.split_once(' ') else {
        return Ok(false);
    };
    let Ok(receipt_id) = raw_id.parse::<u64>() else {
        return Ok(false);
    };
    if !store.draft_receipts()?.iter().any(|r| r.id == receipt_id) {
        return Ok(false);
    }
    let bytes = store.draft_receipt_content(receipt_id)?;
    Ok(sha256_hex(&bytes) == expected_sha256)
}

/// Remove an already-attached capture; if removal fails, durably mark its note as `done` so
/// saving or clearing the draft later can never cause the photo to be attached again.
fn finish_attached(dir: &Path, id: &str) {
    if discard(dir, id).is_err() {
        let _ = write_atomically(&note_path(dir, id), NOTE_DONE.as_bytes());
    }
}

/// Reconcile any `.receipt` notes against the current draft before receipts leave the draft
/// (via `save_package` or `remove_draft_receipt`), removing completed captures or marking them
/// `done` so they are never attached a second time.
pub fn reconcile_attached(store: &Store, dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|n| is_valid_id(n)) else {
            continue;
        };
        if !note_path(dir, id).exists() {
            continue;
        }
        if matches!(is_attached(store, dir, id), Ok(true)) {
            finish_attached(dir, id);
        }
    }
}

/// The captures that are not yet receipts, oldest first.
pub fn pending(store: &Store, dir: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|n| is_valid_id(n)) else {
            continue;
        };
        if !has_content(&entry.path()) {
            continue;
        }
        match is_attached(store, dir, id) {
            Ok(true) => {
                finish_attached(dir, id);
                continue;
            }
            Ok(false) => {}
            Err(_) => continue,
        }
        let taken = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        found.push((taken, id.to_string()));
    }
    found.sort();
    Ok(found.into_iter().map(|(_, id)| id).collect())
}

/// A waiting photo is added to whatever the form shows, so another package must not be opened
/// there before the photo is stored or deleted.
pub fn refuse_waiting(store: &Store, dir: &Path) -> Result<()> {
    if pending(store, dir)?.is_empty() {
        return Ok(());
    }
    Err(
        "Kameran kuva odottaa lisäämistä kuittiin. Sulje sovellus ja avaa se uudelleen, \
         niin kuva yritetään lisätä."
            .to_string(),
    )
}

/// Store the redrawn `content` of a capture as a receipt and delete the capture. Returns the
/// receipt's id, or `None` if the capture had already been stored. After an interruption at any
/// point the photo is either still pending or stored once.
pub fn attach(store: &Store, dir: &Path, id: &str, content: Vec<u8>) -> Result<Option<u64>> {
    if !has_content(&capture_path(dir, id)?) {
        return Ok(None);
    }
    if is_attached(store, dir, id)? {
        finish_attached(dir, id);
        return Ok(None);
    }
    let note = note_path(dir, id);
    let digest = sha256_hex(&content);
    let added = store.add_draft_receipt_noting("kuitti.jpg", content, |receipt_id| {
        write_atomically(&note, format!("{receipt_id} {digest}").as_bytes())
    });
    match added {
        Ok(receipt_id) => {
            // If deletion fails, the note is marked `done` so the photo is never attached again,
            // even after the draft is packaged or cleared.
            finish_attached(dir, id);
            Ok(Some(receipt_id))
        }
        Err(e) => {
            if matches!(is_attached(store, dir, id), Ok(false)) {
                let _ = fs::remove_file(&note);
            }
            Err(e)
        }
    }
}

/// Delete a capture for good. The note goes last, since it tells that the capture is stored.
pub fn discard(dir: &Path, id: &str) -> Result<()> {
    match fs::remove_file(capture_path(dir, id)?) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(format!("Kuvan poistaminen ei onnistunut: {e}"));
        }
        _ => {}
    }
    let _ = fs::remove_file(note_path(dir, id));
    Ok(())
}

/// True when `path` holds a complete JPEG, PNG, or WebP image (used only to recover a fallback
/// `.jpg.tmp` whose atomic rename was interrupted right after `sync()`).
fn is_complete_image(path: &Path) -> bool {
    const MAX_TMP_CHECK_BYTES: u64 = 200 * 1024 * 1024;
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 12 || meta.len() > MAX_TMP_CHECK_BYTES {
        return false;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let is_jpeg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]) && bytes.ends_with(&[0xFF, 0xD9]);
    let is_png =
        bytes.starts_with(b"\x89PNG\r\n\x1A\n") && bytes.ends_with(b"IEND\xAE\x42\x60\x82");
    let is_webp = bytes.starts_with(b"RIFF")
        && bytes.get(8..12) == Some(b"WEBP")
        && bytes
            .get(4..8)
            .and_then(|s| s.try_into().ok())
            .map(u32::from_le_bytes)
            .is_some_and(|size| u64::from(size) + 8 == bytes.len() as u64);
    is_jpeg || is_png || is_webp
}

/// On start: recover any complete fallback `.jpg.tmp` whose rename was interrupted, and delete
/// what holds no photo or is already a receipt.
pub fn tidy(store: &Store, dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|n| n.strip_suffix(".tmp"))
            .filter(|n| is_valid_id(n))
        else {
            continue;
        };
        let target = dir.join(id);
        if !has_content(&target) && is_complete_image(&path) && fs::rename(&path, &target).is_ok() {
            continue;
        }
        let _ = fs::remove_file(path);
    }
    let _ = pending(store, dir);
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_str().unwrap_or("");
        let leftover = if is_valid_id(name) {
            entry.metadata().is_ok_and(|m| {
                m.len() == 0
                    && m.modified()
                        .is_ok_and(|t| t.elapsed().unwrap_or_default() > EMPTY_MAX_AGE)
            })
        } else if let Some(id) = name.strip_suffix(NOTE_SUFFIX) {
            !dir.join(id).exists()
        } else {
            name.ends_with(".tmp")
        };
        if leftover {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "capture_11111111-2222-3333-4444-555555555555.jpg";
    const B: &str = "capture_99999999-8888-7777-6666-555555555555.jpg";
    const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0 photo";

    fn setup() -> (tempfile::TempDir, Store, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let dir = root.path().join("files").join("camera");
        fs::create_dir_all(&dir).unwrap();
        (root, store, dir)
    }

    fn set_age(path: &Path, hours: u64) {
        let time = SystemTime::now() - Duration::from_secs(hours * 60 * 60);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn ids_from_the_page_stay_in_the_directory() {
        let (_root, store, dir) = setup();
        assert!(is_valid_id(A));
        for id in [
            "../capture_1234.jpg",
            "capture_1234.png",
            "JPEG_1234.jpg",
            "capture_.jpg",
            "capture_a/b.jpg",
            "",
        ] {
            assert!(capture_file(&dir, id).is_err(), "{id}");
            assert!(discard(&dir, id).is_err(), "{id}");
            assert!(attach(&store, &dir, id, JPEG.to_vec()).is_err(), "{id}");
        }
    }

    #[test]
    fn old_photos_stay_and_only_old_empty_files_go() {
        let (_root, store, dir) = setup();
        fs::write(dir.join(A), JPEG).unwrap();
        set_age(&dir.join(A), 24 * 30);
        fs::write(dir.join(B), JPEG).unwrap();
        let fresh_empty = dir.join("capture_aa.jpg");
        let old_empty = dir.join("capture_bb.jpg");
        fs::write(&fresh_empty, b"").unwrap();
        fs::write(&old_empty, b"").unwrap();
        set_age(&old_empty, 25);
        let orphan_note = dir.join("capture_cc.jpg.receipt");
        fs::write(&orphan_note, b"1").unwrap();

        tidy(&store, &dir);
        assert_eq!(pending(&store, &dir).unwrap(), [A, B]);
        assert!(fresh_empty.exists(), "the camera may still be open");
        assert!(!old_empty.exists());
        assert!(!orphan_note.exists());
    }

    #[test]
    fn a_waiting_photo_keeps_a_package_from_being_opened() {
        let (_root, store, dir) = setup();
        refuse_waiting(&store, &dir).unwrap();
        refuse_waiting(&store, &dir.join("missing")).unwrap();
        fs::write(dir.join(A), JPEG).unwrap();
        assert!(refuse_waiting(&store, &dir).is_err());
        attach(&store, &dir, A, JPEG.to_vec()).unwrap();
        refuse_waiting(&store, &dir).unwrap();
    }

    #[test]
    fn a_failed_attach_keeps_the_photo_and_a_retry_stores_it() {
        let (root, store, dir) = setup();
        fs::write(dir.join(A), JPEG).unwrap();
        // Refused content.
        assert!(attach(&store, &dir, A, b"not a photo".to_vec()).is_err());
        // The write itself fails after the note has been made.
        let blocker = root.path().join("draft").join("incomplete.tmp");
        fs::create_dir(&blocker).unwrap();
        assert!(attach(&store, &dir, A, JPEG.to_vec()).is_err());
        assert_eq!(fs::read(dir.join(A)).unwrap(), JPEG);
        assert!(!note_path(&dir, A).exists());
        assert_eq!(pending(&store, &dir).unwrap(), [A]);

        fs::remove_dir(&blocker).unwrap();
        let added = attach(&store, &dir, A, JPEG.to_vec()).unwrap();
        let receipts = store.draft_receipts().unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(added, Some(receipts[0].id));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn an_interrupted_attach_never_stores_the_photo_twice() {
        let (_root, store, dir) = setup();
        fs::write(dir.join(A), JPEG).unwrap();
        let receipt_id = attach(&store, &dir, A, JPEG.to_vec()).unwrap().unwrap();
        let digest = sha256_hex(JPEG);
        // As if the app had been closed before the capture was deleted.
        let interrupted = || {
            fs::write(dir.join(A), JPEG).unwrap();
            fs::write(note_path(&dir, A), format!("{receipt_id} {digest}")).unwrap();
        };
        interrupted();
        assert_eq!(attach(&store, &dir, A, JPEG.to_vec()).unwrap(), None);
        interrupted();
        assert_eq!(pending(&store, &dir).unwrap(), Vec::<String>::new());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(store.draft_receipts().unwrap().len(), 1);

        // Closed after the note but before the receipt: the photo is still pending.
        fs::write(dir.join(B), JPEG).unwrap();
        fs::write(note_path(&dir, B), format!("{} {digest}", receipt_id + 1)).unwrap();
        assert_eq!(pending(&store, &dir).unwrap(), [B]);

        // Even if a later unrelated receipt reuses the exact numeric ID reserved by an
        // interrupted attachment (e.g. after a clock jump), digest mismatch keeps the photo safe.
        let other_digest = sha256_hex(b"\xFF\xD8\xFF\xE0 different photo");
        fs::write(note_path(&dir, B), format!("{receipt_id} {other_digest}")).unwrap();
        assert_eq!(pending(&store, &dir).unwrap(), [B]);
        reconcile_attached(&store, &dir);
        assert!(dir.join(B).exists());
    }

    #[test]
    fn packaged_or_removed_receipt_never_reattaches_after_failed_cleanup() {
        let (_root, store, dir) = setup();
        fs::write(dir.join(A), JPEG).unwrap();
        let receipt_id = attach(&store, &dir, A, JPEG.to_vec()).unwrap().unwrap();
        let digest = sha256_hex(JPEG);

        // Simulate a capture whose deletion failed before the package was saved.
        fs::write(dir.join(A), JPEG).unwrap();
        fs::write(note_path(&dir, A), format!("{receipt_id} {digest}")).unwrap();
        reconcile_attached(&store, &dir);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // Even if deletion failed and only the durable `done` marker survived packaging,
        // pending/attach never store the photo again into the next draft and clean it up.
        fs::write(dir.join(A), JPEG).unwrap();
        fs::write(note_path(&dir, A), NOTE_DONE).unwrap();
        let now: chrono::DateTime<chrono::FixedOffset> =
            "2026-12-26T10:00:00+02:00".parse().unwrap();
        store.save_package(&Default::default(), now).unwrap();
        assert!(store.draft_receipts().unwrap().is_empty());

        assert_eq!(pending(&store, &dir).unwrap(), Vec::<String>::new());
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // Same when `attach` is called directly on a `done` capture.
        fs::write(dir.join(B), JPEG).unwrap();
        fs::write(note_path(&dir, B), NOTE_DONE).unwrap();
        assert_eq!(attach(&store, &dir, B, JPEG.to_vec()).unwrap(), None);
        assert!(store.draft_receipts().unwrap().is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn tidy_recovers_complete_fallback_tmp_and_deletes_truncated_tmp() {
        let (_root, store, dir) = setup();
        let complete_jpeg = b"\xFF\xD8\xFF\xE0 photo data \xFF\xD9";
        let truncated_jpeg = b"\xFF\xD8\xFF\xE0 truncated";

        // Completed fallback write interrupted before rename over empty placeholder -> recovered.
        fs::write(dir.join(A), b"").unwrap();
        fs::write(dir.join(format!("{A}.tmp")), complete_jpeg).unwrap();
        // Truncated fallback write -> deleted, leaving empty placeholder intact if fresh.
        fs::write(dir.join(B), b"").unwrap();
        fs::write(dir.join(format!("{B}.tmp")), truncated_jpeg).unwrap();

        tidy(&store, &dir);
        assert_eq!(pending(&store, &dir).unwrap(), [A]);
        assert_eq!(fs::read(dir.join(A)).unwrap(), complete_jpeg);
        assert!(!dir.join(format!("{A}.tmp")).exists());
        assert!(!dir.join(format!("{B}.tmp")).exists());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_draft_receipt_blocks_duplicate_attach() {
        use std::os::unix::fs::PermissionsExt;

        let (_root, store, dir) = setup();
        fs::write(dir.join(A), JPEG).unwrap();
        let receipt_id = attach(&store, &dir, A, JPEG.to_vec()).unwrap().unwrap();
        let digest = sha256_hex(JPEG);
        let draft_path = store.draft_file(receipt_id).unwrap();

        // Simulate interrupted cleanup + unreadable existing draft receipt.
        fs::write(dir.join(A), JPEG).unwrap();
        fs::write(note_path(&dir, A), format!("{receipt_id} {digest}")).unwrap();
        fs::write(dir.join(B), JPEG).unwrap();
        fs::set_permissions(&draft_path, fs::Permissions::from_mode(0o000)).unwrap();

        // `pending` skips the unreadable capture without blocking other pending captures,
        // and `attach` refuses to duplicate it.
        assert_eq!(pending(&store, &dir).unwrap(), [B]);
        assert!(attach(&store, &dir, A, JPEG.to_vec()).is_err());
        assert_eq!(store.draft_receipts().unwrap().len(), 1);

        fs::set_permissions(&draft_path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(pending(&store, &dir).unwrap(), [B]);
        assert!(!dir.join(A).exists());
    }
}
