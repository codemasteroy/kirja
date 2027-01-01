# Code Signing Policy (`kirja`)

This document describes the code-signing policy for **`kirja`** (`https://github.com/codemasteroy/kirja`), a dual-licensed (`MIT OR Apache-2.0`) open-source, local-first Finnish double-entry bookkeeping application.

## 1. Windows Code Signing (Azure Artifact Signing)

Official Windows release binaries (`kirja.exe`, `kirja-desktop.exe`, `kirja-model.exe`) and installers (`kirja-windows-x86_64-setup.exe`, `kirja-windows-x86_64.msi`) are Authenticode-signed with **Azure Artifact Signing** (SHA-256), using a Public Trust certificate issued to the validated publisher and an RFC 3161 timestamp (`http://timestamp.acs.microsoft.com`). The certificates are short-lived and renewed by Microsoft; the timestamp keeps each signature valid after its certificate expires.

- **Trusted Build Provenance:** All signed release artifacts are built and signed directly inside public **GitHub-hosted runners** via [.github/workflows/build.yml](../.github/workflows/build.yml). Windows binaries are compiled in one job and signed in a separate job, the only one that can get an Azure token (GitHub OIDC, no stored secret). That job runs in the protected `release` environment, limited to `main` and `v*` tags.
- **Privacy & Integrity Guarantee:** `kirja` is 100% local-first. Apart from the desktop app's daily version check (which sends only the app version, installs nothing and can be turned off) and the optional language model (0.3 or 2.6 GB, and 13 MB for photos, downloaded from Hugging Face only when the user asks, with no ledger data sent), it works offline. Signed releases do not collect telemetry, transmit user accounting data to external servers, bundle third-party installers, or include proprietary components.

- **If signing fails:** Nothing is released (section 4).

## 2. macOS Code Signing & Notarization (Apple Developer ID)

Official macOS release bundles (`kirja-macos-arm64.dmg` containing `kirja.app`) and standalone binaries (`kirja`, `kirja-desktop`, `kirja-model` in `kirja-macos-arm64.tar.gz`) are signed with an Apple **Developer ID Application** certificate with **Hardened Runtime** enabled and notarized via Apple's notary service (`xcrun notarytool`) in [.github/workflows/build.yml](../.github/workflows/build.yml).

## 3. Linux Signing (GPG)

From v0.8.0, the Linux release files (`kirja-linux-x86_64.deb`, `kirja-linux-x86_64.tar.gz`) are published with detached GPG signatures (`.asc`) and the public key (`kirja-linux-signing-key.asc`). They are signed in a separate job that compiles nothing, in [.github/workflows/build.yml](../.github/workflows/build.yml).

Signing key fingerprint, also published at [kirjanpito.work/lataa](https://kirjanpito.work/lataa):

```text
8C5E6131B27F5A5F18B6D9A136291D00EFB5FBA1
```

- **`apt` does not check these signatures.** `apt` and `dpkg` verify signed package repositories, not a downloaded `.deb`, so check the signature by hand before installing (section 5).
- **If signing fails:** Nothing is released (section 4).

## 4. No Unsigned Releases

After v0.10.0, the release workflow publishes a version only when the Windows, macOS and Linux files have all been built, signed and verified. If credentials are missing, or signing, notarization or verification fails on any platform, the workflow stops and nothing is published for any platform. From v0.13.1, this also covers the phone app (section 6). Earlier versions could be published unsigned if signing failed, so check their signatures before use.

## 5. Checksums & Verification

Every GitHub Release includes a `SHA256SUMS.txt` file covering all release artifacts. Users can verify signatures and checksums locally:

- **SHA-256 (macOS / Linux):** `shasum -a 256 -c SHA256SUMS.txt`
- **SHA-256 (Windows PowerShell):** `Get-FileHash kirja-windows-x86_64-setup.exe -Algorithm SHA256`
- **Linux GPG:** `gpg --import kirja-linux-signing-key.asc`, then `gpg --verify kirja-linux-x86_64.deb.asc kirja-linux-x86_64.deb`. The output must say `Good signature` and show the fingerprint from section 3. GnuPG also warns that the key is not certified until you mark it as trusted.
- **macOS Gatekeeper:** `spctl -a -vv /Applications/kirja.app` and `xcrun stapler validate kirja-macos-arm64.dmg`. The first must say `accepted`, `source=Notarized Developer ID` and `Osuuskunta Vinde`.
- **Windows Authenticode:** `Get-AuthenticodeSignature .\kirja-windows-x86_64-setup.exe | Format-List Status, SignerCertificate`. The status must be `Valid` and the signer `Osuuskunta Vinde`.

## 6. Phone App (Kirja Kuitti)

- **Android:** The app is distributed only through Google Play. CI signs it with kirja's upload key in a separate job that compiles nothing, and Google Play accepts only uploads signed with that key. After a release, another job uploads it to internal testing, and only a person can move it to other tracks. Google then signs the app that phones install with a key that Google keeps (Play app signing). Release pages contain no Android file.
- **iOS:** The app is signed with an Apple Distribution certificate, in the same way, and distributed only through Apple. After a release, another job uploads it to TestFlight, and only a person can submit it to the App Store. Release pages contain no iPhone file.

Both signing jobs run in the protected `release` environment. The release build is refused if the Android app asks for network access.
