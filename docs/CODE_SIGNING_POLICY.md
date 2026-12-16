# Code Signing Policy (`kirja`)

This document describes the code-signing policy for **`kirja`** (`https://github.com/codemasteroy/kirja`), a dual-licensed (`MIT OR Apache-2.0`) open-source, local-first Finnish double-entry bookkeeping application.

## 1. Windows Code Signing (Certum SimplySign)

Official Windows release binaries (`kirja.exe`, `kirja-desktop.exe`) and installers (`kirja-windows-x86_64-setup.exe`, `kirja-windows-x86_64.msi`) are Authenticode-signed using a **Certum SimplySign** cloud HSM certificate (RSA 4096, SHA-256), embedding the Certum Code Signing 2021 CA chain and an RFC 3161 timestamp (`http://time.certum.pl/`).

- **Trusted Build Provenance:** All signed release artifacts are built and signed directly inside public **GitHub-hosted runners** via [.github/workflows/build.yml](../.github/workflows/build.yml).
- **Privacy & Integrity Guarantee:** `kirja` is 100% local-first and offline. Signed releases do not collect telemetry, transmit user accounting data to external servers, bundle third-party installers, or include proprietary components.

- **If signing fails:** The release workflow publishes the Windows files unsigned and logs a warning instead of blocking the release. Check a download with `Get-AuthenticodeSignature` (section 3).

## 2. macOS Code Signing & Notarization (Apple Developer ID)

Official macOS release bundles (`kirja-macos-arm64.dmg` containing `kirja.app`) and standalone binaries (`kirja`, `kirja-desktop` in `kirja-macos-arm64.tar.gz`) are signed with an Apple **Developer ID Application** certificate with **Hardened Runtime** enabled and notarized via Apple's notary service (`xcrun notarytool`) in [.github/workflows/build.yml](../.github/workflows/build.yml).

## 3. Checksums & Verification

Every GitHub Release includes a `SHA256SUMS.txt` file covering all release artifacts. Users can verify signatures and checksums locally:

- **SHA-256 (macOS / Linux):** `shasum -a 256 -c SHA256SUMS.txt`
- **SHA-256 (Windows PowerShell):** `Get-FileHash kirja-windows-x86_64-setup.exe -Algorithm SHA256`
- **macOS Gatekeeper:** `spctl -a -vv /Applications/kirja.app` and `xcrun stapler validate kirja-macos-arm64.dmg`
- **Windows Authenticode:** `Get-AuthenticodeSignature .\kirja-windows-x86_64-setup.exe`
