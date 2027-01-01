//! Whether this computer can run the model.

use std::path::Path;

/// Why no model can be run here, in Finnish, or `None` if it can.
pub fn unsuitable_reason() -> Option<String> {
    #[cfg(target_arch = "x86_64")]
    // Those that `model-helper/.cargo/config.toml` builds the helper for.
    if !(std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
        && std::arch::is_x86_feature_detected!("f16c")
        && std::arch::is_x86_feature_detected!("bmi2"))
    {
        return Some("Tietokoneen suoritin on liian vanha mallille.".into());
    }
    None
}

/// Whether the computer has at least this much memory, or it can't be told.
pub fn has_memory(bytes: u64) -> bool {
    total_memory().is_none_or(|total| total >= bytes)
}

/// The memory of the computer, or `None` if it can't be told.
fn total_memory() -> Option<u64> {
    let mut system = sysinfo::System::new().ok()?;
    system.refresh_memory();
    // It is 0 if it could not be read.
    Some(system.total_memory()).filter(|bytes| *bytes > 0)
}

/// The free space of the disk that `dir` is on, or `None` if it can't be told.
pub fn free_disk_bytes(dir: &Path) -> Option<u64> {
    // The folder may not exist yet.
    let dir = dir.ancestors().find(|d| d.exists())?;
    // On Windows it would give `\\?\C:\`, which doesn't start with the mount point `C:\`.
    #[cfg(not(windows))]
    let dir = dir.canonicalize().ok()?;
    sysinfo::Disks::new_with_refreshed_list()
        .ok()?
        .iter()
        .filter(|d| dir.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().components().count())
        .map(|d| d.available_space())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_free_space_of_a_new_folder_is_known() {
        let dir = tempfile::tempdir().unwrap();
        assert!(super::free_disk_bytes(&dir.path().join("a/b")).is_some());
    }
}
