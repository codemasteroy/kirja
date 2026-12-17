//! Plain spelling of Windows paths.

use std::path::{Path, PathBuf};

/// Longest path to write without the `\\?\` prefix: 259 characters (`MAX_PATH` less the
/// terminating NUL), less room for the `-journal` suffix of SQLite's side files.
const MAX_PLAIN_LEN: usize = 259 - "-journal".len();

/// Remove the `\\?\` prefix that `std::fs::canonicalize` adds on Windows.
///
/// Many programs, including MCP clients, do not accept that form, and in JSON it is written
/// `\\\\?\\`. The prefix is kept when the plain spelling could mean another file. Paths without
/// the prefix, and so all macOS and Linux paths, are returned unchanged.
pub fn plain_path(path: &Path) -> PathBuf {
    path.to_str()
        .and_then(strip_verbatim)
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// `canonicalize` in its plain spelling, or the path as given when it cannot be resolved.
pub fn canonical_plain_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).map_or_else(|_| path.to_path_buf(), |p| plain_path(&p))
}

fn strip_verbatim(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    let (plain, names) = if let Some(share) = rest.strip_prefix(r"UNC\") {
        (format!(r"\\{share}"), share)
    } else {
        let bytes = rest.as_bytes();
        if !(bytes.first()?.is_ascii_alphabetic() && bytes[1..].starts_with(br":\")) {
            return None;
        }
        (rest.to_string(), &rest[3..])
    };
    let safe = plain.encode_utf16().count() <= MAX_PLAIN_LEN
        && !names.contains('/')
        && names
            .trim_end_matches('\\')
            .split('\\')
            .all(is_plain_component);
    safe.then_some(plain)
}

/// Whether Windows reads the name literally, also without the `\\?\` prefix.
fn is_plain_component(name: &str) -> bool {
    if name.ends_with(['.', ' ']) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered_device = ["COM", "LPT"].iter().any(|device| {
        stem.strip_prefix(device).is_some_and(|n| {
            let mut chars = n.chars();
            matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        })
    });
    !numbered_device && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(path: &str) -> String {
        plain_path(Path::new(path)).to_str().unwrap().to_string()
    }

    #[test]
    fn removes_verbatim_prefix() {
        assert_eq!(
            plain(r"\\?\C:\Users\Äiti\Oma yritys.kirja"),
            r"C:\Users\Äiti\Oma yritys.kirja"
        );
        assert_eq!(plain(r"\\?\D:\"), r"D:\");
        assert_eq!(
            plain(r"\\?\UNC\palvelin\jako\yritys.kirja"),
            r"\\palvelin\jako\yritys.kirja"
        );
        let longest = format!(r"C:\{}.kirja", "x".repeat(MAX_PLAIN_LEN - 9));
        assert_eq!(plain(&format!(r"\\?\{longest}")), longest);
    }

    #[test]
    fn leaves_other_paths_unchanged() {
        let long = format!(r"\\?\C:\{}.kirja", "x".repeat(MAX_PLAIN_LEN + 1 - 9));
        for path in [
            r"C:\Users\a.kirja",
            r"\\palvelin\jako\a.kirja",
            "/Users/a/b.kirja",
            "a.kirja",
            "",
            r"\\?\",
            r"\\?\ä:\a.kirja",
            r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\a.kirja",
            r"\\?\C:\kansio.\a.kirja",
            r"\\?\C:\kansio \a.kirja",
            r"\\?\C:\nul.kirja",
            r"\\?\C:\COM1\a.kirja",
            &long,
        ] {
            assert_eq!(plain(path), path);
        }
    }
}
