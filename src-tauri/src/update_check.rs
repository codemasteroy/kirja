//! Tells the user when a newer kirja release is available.
//!
//! The app only reads the latest version number from [`UPDATE_URL`] and shows a notice. It
//! never downloads or installs anything: the user installs the update from the download page
//! when it suits them, because a new version may migrate the `.kirja` file format. Nothing
//! about the ledger is sent; the request carries only the app version in its User-Agent.

use std::io::Read;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Answers with `{"version": "1.2.3", "published_at": "…", "security": false}`.
pub const UPDATE_URL: &str = "https://kirjanpito.work/version.json";
/// Fixed download page. The notice never opens a link taken from the response.
pub const DOWNLOAD_PAGE_URL: &str = "https://kirjanpito.work/lataa";

/// The terms of the small language model, which its settings link to.
pub const GEMMA_TERMS_URL: &str = "https://ai.google.dev/gemma/terms";

const MAX_BODY_BYTES: u64 = 4 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);
const MAX_VERSION_LEN: usize = 64;

#[derive(Debug, Deserialize)]
struct LatestRelease {
    version: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    security: bool,
    /// Newest release with security fixes. Lets a user who skipped a security release
    /// still get the highlighted notice when a later routine release is the latest.
    #[serde(default)]
    latest_security_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UpdateInfoDto {
    pub current_version: String,
    pub latest_version: String,
    /// Release date as `YYYY-MM-DD`, when the server sent a valid timestamp.
    pub published_at: Option<String>,
    /// The update includes security fixes: the latest release, or one between the
    /// installed version and it, has a Security section in its notes.
    pub security: bool,
    pub update_available: bool,
}

/// Fetches the latest release from `url` and compares it with `current_version`.
pub fn check(url: &str, current_version: &str) -> Result<UpdateInfoDto, String> {
    let body = fetch(url)?;
    evaluate(&body, current_version)
}

fn fetch(url: &str) -> Result<String, String> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        // A redirect could lead to plain HTTP or another host; the endpoint never redirects.
        .max_redirects(0)
        // Handle every non-200 status below, with a Finnish message.
        .http_status_as_error(false)
        .user_agent(concat!("kirja-desktop/", env!("CARGO_PKG_VERSION")))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();

    let mut response = agent
        .get(url)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| format!("Päivitystietoja ei saatu: {e}"))?;
    if response.status() != 200 {
        return Err(format!(
            "Päivitystietoja ei saatu: palvelin vastasi {}",
            response.status()
        ));
    }
    let mut body = String::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_string(&mut body)
        .map_err(|e| format!("Päivitystietoja ei saatu: {e}"))?;
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err("Päivitystietoja ei saatu: vastaus on liian suuri".into());
    }
    Ok(body)
}

fn evaluate(body: &str, current_version: &str) -> Result<UpdateInfoDto, String> {
    let latest: LatestRelease = serde_json::from_str(body)
        .map_err(|_| "Päivitystietoja ei saatu: vastaus ei ole kelvollinen".to_string())?;
    let latest_version = latest.version.trim().trim_start_matches('v');
    let latest_parsed = parse_version(latest_version)
        .ok_or_else(|| "Päivitystietoja ei saatu: versionumero ei ole kelvollinen".to_string())?;
    let current_parsed = parse_version(current_version)
        .ok_or_else(|| format!("Sovelluksen versionumero ei ole kelvollinen: {current_version}"))?;

    let published_at = latest
        .published_at
        .as_deref()
        .filter(|s| s.len() <= 40)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.date_naive().format("%Y-%m-%d").to_string());

    let update_available = is_newer(&latest_parsed, &current_parsed);
    // A malformed security version is ignored rather than failing the whole check.
    let skipped_security_release = latest
        .latest_security_version
        .as_deref()
        .map(|v| v.trim().trim_start_matches('v'))
        .and_then(parse_version)
        .is_some_and(|v| is_newer(&v, &current_parsed));

    Ok(UpdateInfoDto {
        current_version: current_version.to_string(),
        latest_version: latest_version.to_string(),
        published_at,
        security: update_available && (latest.security || skipped_security_release),
        update_available,
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Version {
    core: (u64, u64, u64),
    pre_release: bool,
}

/// Parses `MAJOR.MINOR.PATCH` with an optional `-pre.release` suffix. Build metadata and
/// anything else is rejected.
fn parse_version(s: &str) -> Option<Version> {
    if s.is_empty() || s.len() > MAX_VERSION_LEN {
        return None;
    }
    let (core, pre) = match s.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (s, None),
    };
    if let Some(pre) = pre {
        let valid = !pre.is_empty()
            && pre.split('.').all(|p| {
                !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if !valid {
            return None;
        }
    }
    let mut parts = core.split('.');
    let mut number = || -> Option<u64> {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 9 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        p.parse().ok()
    };
    let parsed = (number()?, number()?, number()?);
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        core: parsed,
        pre_release: pre.is_some(),
    })
}

/// Only stable releases are offered. A stable release counts as newer than a pre-release of
/// the same version.
fn is_newer(latest: &Version, current: &Version) -> bool {
    if latest.pre_release {
        return false;
    }
    latest.core > current.core || (latest.core == current.core && current.pre_release)
}

/// Opens the download page in the user's default browser.
pub fn open_download_page() -> Result<(), String> {
    open_in_browser(DOWNLOAD_PAGE_URL)
}

/// Opens the Gemma Terms of Use in the user's default browser.
pub fn open_gemma_terms() -> Result<(), String> {
    open_in_browser(GEMMA_TERMS_URL)
}

#[cfg(not(test))]
fn open_in_browser(url: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};

    // `url` is always one of the constants above, never user or server input. The launcher is named
    // by absolute path where it has a fixed location: on Windows a bare name is searched
    // first in the app's folder and the current folder, where a downloaded file could sit.
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("/usr/bin/open");
    #[cfg(target_os = "windows")]
    let mut cmd = Command::new(
        std::path::PathBuf::from(
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
        )
        .join("explorer.exe"),
    );
    // Linux searches only PATH, never the current folder.
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut cmd = Command::new("xdg-open");

    let mut child = cmd
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Selaimen avaaminen epäonnistui: {e}. Avaa {url}"))?;
    // Reap the launcher in the background; explorer.exe exits with 1 even on success.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Tests record the URL instead of starting a browser.
#[cfg(test)]
pub(crate) static OPENED_URLS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn open_in_browser(url: &str) -> Result<(), String> {
    OPENED_URLS.lock().unwrap().push(url.to_string());
    Ok(())
}

/// A one-request HTTP server on 127.0.0.1 for tests.
#[cfg(test)]
pub(crate) mod test_server {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Serves `response` (status line, headers and body) to the first request and returns the
    /// URL to fetch.
    pub fn serve_raw(response: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{addr}/version.json")
    }

    pub fn serve(status: u16, body: &str) -> String {
        serve_raw(format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{serve, serve_raw};
    use super::*;

    fn v(s: &str) -> Version {
        parse_version(s).unwrap_or_else(|| panic!("{s} should parse"))
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer(&v("0.10.0"), &v("0.9.5")));
        assert!(is_newer(&v("1.0.0"), &v("0.99.99")));
        assert!(is_newer(&v("0.9.6"), &v("0.9.5")));
        assert!(is_newer(&v("0.9.5"), &v("0.9.5-rc.1")));
        assert!(!is_newer(&v("0.9.5"), &v("0.9.5")));
        assert!(!is_newer(&v("0.9.4"), &v("0.9.5")));
        assert!(
            !is_newer(&v("0.10.0-rc.1"), &v("0.9.5")),
            "pre-releases are not offered"
        );
    }

    #[test]
    fn rejects_malformed_versions() {
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "a.b.c",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.3+build",
            "1.2.3-<script>",
            " 1.2.3",
            "1.2.-3",
            "1234567890.0.0",
        ] {
            assert!(parse_version(bad).is_none(), "{bad:?} should be rejected");
        }
        assert!(parse_version(&format!("1.2.3-{}", "a".repeat(80))).is_none());
    }

    #[test]
    fn evaluates_server_answers() {
        let info = evaluate(
            r#"{"version":"v0.10.0","published_at":"2026-12-22T10:00:00Z","security":true}"#,
            "0.9.5",
        )
        .unwrap();
        assert_eq!(
            info,
            UpdateInfoDto {
                current_version: "0.9.5".into(),
                latest_version: "0.10.0".into(),
                published_at: Some("2026-12-22".into()),
                security: true,
                update_available: true,
            }
        );

        // A skipped security release keeps the notice highlighted.
        let skipped = evaluate(
            r#"{"version":"0.10.2","security":false,"latest_security_version":"0.10.1"}"#,
            "0.10.0",
        )
        .unwrap();
        assert!(skipped.update_available && skipped.security);
        let installed = evaluate(
            r#"{"version":"0.10.2","security":false,"latest_security_version":"0.10.1"}"#,
            "0.10.1",
        )
        .unwrap();
        assert!(installed.update_available && !installed.security);
        let junk_security = evaluate(
            r#"{"version":"0.10.2","latest_security_version":"<b>"}"#,
            "0.10.0",
        )
        .unwrap();
        assert!(junk_security.update_available && !junk_security.security);
        let up_to_date = evaluate(r#"{"version":"0.9.5","security":true}"#, "0.9.5").unwrap();
        assert!(!up_to_date.security, "no highlight without an update");

        let same = evaluate(r#"{"version":"0.9.5"}"#, "0.9.5").unwrap();
        assert!(!same.update_available);
        assert_eq!(same.published_at, None);
        assert!(!same.security);

        let bad_date = evaluate(r#"{"version":"1.0.0","published_at":"yesterday"}"#, "0.9.5");
        assert_eq!(bad_date.unwrap().published_at, None);

        for junk in [
            "",
            "null",
            "[]",
            "{}",
            r#"{"version":1}"#,
            r#"{"version":"<b>1.0.0</b>"}"#,
            r#"{"version":"1.0.0","security":"yes"}"#,
            "{\"version\":\"1.0.0\"",
        ] {
            assert!(
                evaluate(junk, "0.9.5").is_err(),
                "{junk:?} should be rejected"
            );
        }
    }

    #[test]
    fn fetches_over_http() {
        let url = serve(200, r#"{"version":"99.0.0","security":false}"#);
        let info = check(&url, "0.9.5").unwrap();
        assert!(info.update_available);
        assert_eq!(info.latest_version, "99.0.0");
    }

    #[test]
    fn refuses_errors_redirects_and_large_bodies() {
        let err = check(&serve(500, "{}"), "0.9.5").unwrap_err();
        assert!(err.contains("palvelin vastasi 500"), "{err}");
        assert!(check(&serve(404, r#"{"version":"99.0.0"}"#), "0.9.5").is_err());

        let redirect = serve_raw(
            "HTTP/1.1 302 Found\r\nLocation: http://example.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .into(),
        );
        assert!(check(&redirect, "0.9.5").is_err());

        let padded = format!(r#"{{"version":"99.0.0","pad":"{}"}}"#, " ".repeat(8 * 1024));
        let err = check(&serve(200, &padded), "0.9.5").unwrap_err();
        assert!(err.contains("liian suuri"), "{err}");
    }

    #[test]
    fn unreachable_server_is_an_error_not_a_panic() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        assert!(check(&format!("http://{addr}/version.json"), "0.9.5").is_err());
    }

    /// Checks the real endpoint after a deploy: `cargo test -p kirja-desktop live_update_endpoint -- --ignored`.
    #[test]
    #[ignore = "needs network"]
    fn live_update_endpoint() {
        let info = check(UPDATE_URL, "0.0.1").expect("endpoint answers");
        assert!(info.update_available, "{info:?}");
    }

    #[test]
    fn download_page_is_the_fixed_url() {
        open_download_page().unwrap();
        assert!(OPENED_URLS
            .lock()
            .unwrap()
            .iter()
            .any(|u| u == "https://kirjanpito.work/lataa"));
    }
}
