# Release Signing & Notarization Setup Guide

[.github/workflows/build.yml](../.github/workflows/build.yml) builds native installers and portable CLI/desktop archives for Linux, Windows, and macOS. Signing is **opt-in via GitHub Secrets & Variables**: if credentials are not configured yet, builds still succeed cleanly (producing unsigned artifacts with a CI notice). Once configured, every release is automatically signed and notarized.

---

## Release Artifacts Produced

| Platform | Native Installer | Portable Archive (CLI + Desktop) |
|---|---|---|
| **macOS (Apple Silicon)** | `kirja-macos-arm64.dmg` (`kirja.app`) | `kirja-macos-arm64.tar.gz` |
| **Windows (x86_64)** | `kirja-windows-x86_64-setup.exe` (NSIS), `kirja-windows-x86_64.msi` (MSI) | `kirja-windows-x86_64.zip` |
| **Linux (x86_64)** | `kirja-linux-x86_64.deb` | `kirja-linux-x86_64.tar.gz` |
| **Linux signatures** | `kirja-linux-x86_64.deb.asc`, `kirja-linux-signing-key.asc` | `kirja-linux-x86_64.tar.gz.asc` |
| **All platforms** | `SHA256SUMS.txt` | |

---

## 1. macOS Signing & Notarization (Apple Developer ID)

### Prerequisites
1. An active **Apple Developer Program** membership ($99/year).
2. A **Developer ID Application** certificate (created in [developer.apple.com](https://developer.apple.com/account/resources/certificates/list) and exported from Keychain Access as a password-protected `.p12` file).
3. An **App Store Connect API Key** (`.p8` file with **Developer** or **Admin** role) from [App Store Connect → Users and Access → Integrations → App Store Connect API](https://appstoreconnect.apple.com/access/integrations/api) *(recommended over Apple ID + App-Specific Password)*.

### Prepare the Secrets
```bash
# 1. Base64-encode your exported Developer ID Application .p12 certificate
openssl base64 -A -in DeveloperIDApplication.p12 | pbcopy

# 2. Check the exact signing identity string on your Mac
security find-identity -v -p codesigning
# Example: Developer ID Application: Osuuskunta Vinde (TEAMID1234)
```

### Add GitHub Repository Secrets
In **GitHub → Settings → Secrets and variables → Actions → Secrets**, add:

| Secret | Required | Value |
|---|---|---|
| `APPLE_CERTIFICATE` | Yes | Base64-encoded `.p12` Developer ID Application certificate |
| `APPLE_CERTIFICATE_PASSWORD` | Yes | Password chosen when exporting the `.p12` file |
| `APPLE_SIGNING_IDENTITY` | Yes | Exact identity string, e.g. `Developer ID Application: Osuuskunta Vinde (TEAMID1234)` |
| `APPLE_API_KEY` | Yes *(API Key method)* | App Store Connect API Key ID (e.g. `2X94XRXB43`) |
| `APPLE_API_ISSUER` | Yes *(API Key method)* | App Store Connect Issuer UUID |
| `APPLE_API_KEY_P8` | Yes *(API Key method)* | Contents of `AuthKey_XXXX.p8` (either raw PEM text or base64-encoded) |

*(Alternative notarization method: instead of `APPLE_API_*`, you may set `APPLE_ID`, `APPLE_PASSWORD` [app-specific password from appleid.apple.com], and `APPLE_TEAM_ID`.)*

### What CI Does Automatically
1. Compiles the release binaries before any signing material is on the runner, so dependency build scripts cannot reach the keys.
2. Imports the `.p12` into a temporary runner keychain (deleted in `if: always()`).
3. Bundles, signs (`Hardened Runtime`), notarizes, and staples `kirja.app` and `kirja-macos-arm64.dmg`.
4. Signs `kirja` (CLI) and `kirja-desktop` with `--options runtime --timestamp` and submits them to `xcrun notarytool` so Apple's servers record their notarization tickets before packing `kirja-macos-arm64.tar.gz`.

---

## 2. Windows Code Signing (Certum SimplySign Cloud HSM)

Windows executables and installers are Authenticode-signed over HTTPS directly against Certum's SimplySign cloud HSM using the SHA-pinned action `IvanHanloth/super-simply-sign` (`0.1.1`) with RFC 3161 timestamping (`http://time.certum.pl/`). No SimplySign Desktop GUI, USB token, or self-hosted runner is required.

### Certum SimplySign Setup
1. Complete identity verification and activate your **Certum Open Source / Code Signing in the Cloud (SimplySign)** certificate (**RSA 4096**, SHA-256).
2. During SimplySign mobile token activation, Certum shows a **QR code** (or activation string) for the authenticator app:
   - Scan/decode that QR code to save the **`otpauth://totp/...`** URI (or just its base32 `secret=` parameter).
   - **Important:** Treat this TOTP seed like a private key — anyone with your e-mail + TOTP seed can sign code until you re-issue the SimplySign QR code in the Certum portal.
   - *(Note: Certum SimplySign uses SHA-256 TOTP with 6 digits / 30s period; `super-simply-sign` handles both the full `otpauth://` URI and the bare base32 secret automatically.)*

### Add GitHub Repository Secrets & Variables
In **GitHub → Settings → Secrets and variables → Actions**:

**Secrets:**
| Secret | Required | Value |
|---|---|---|
| `CERTUM_EMAIL` | Yes | Your Certum SimplySign account e-mail address |
| `CERTUM_OTP` | Yes | SimplySign TOTP seed (base32 secret or full `otpauth://totp/...` URI from the activation QR code) |

**Variables:**
| Variable | Required | Value |
|---|---|---|
| `CERTUM_CARD_SERIAL` | No | Optional SimplySign card serial (`cardno`), only needed if your Certum account has multiple virtual cards |

### What CI Does Automatically
1. Builds `kirja.exe` and `kirja-desktop.exe` and signs both in place via Certum SimplySign (`SHA-256` + Certum Code Signing 2021 CA chain + `http://time.certum.pl/`), verifying `Get-AuthenticodeSignature` returns `Valid`.
2. Packs the signed executables into `kirja-windows-x86_64.zip` and bundles the signed `kirja-desktop.exe` into `kirja-windows-x86_64-setup.exe` (NSIS) and `kirja-windows-x86_64.msi` (MSI).
3. Signs both installers via Certum SimplySign (automatically waiting for the next 30-second TOTP window if both signing stages fall inside the same window) and verifies both return `Valid`.
4. **Fallback on signing failure:** If Certum authentication, signing, or signature verification fails, the workflow emits GitHub Actions warnings (and a job summary warning) instead of failing the job, so unsigned Windows artifacts are still uploaded to the GitHub Release.

---

## 3. Linux Signing (GPG)

### Prerequisites
Create a dedicated signing key on your own machine (GnuPG 2.1 or later). Choose a strong passphrase when asked:

```bash
gpg --quick-generate-key "kirja release signing" ed25519 sign 3y

# Show the fingerprint
gpg --list-secret-keys "kirja release signing"
```

Keep an offline backup of the key and of the revocation certificate that GnuPG writes to `~/.gnupg/openpgp-revocs.d/`.

### Required GitHub Secrets

| Secret | Required | Description |
|---|---|---|
| `LINUX_GPG_PRIVATE_KEY` | Yes | Output of `gpg --armor --export-secret-keys <FINGERPRINT>` (ASCII armor, or the same base64-encoded). Must contain exactly one key. |
| `LINUX_GPG_PASSPHRASE` | If the key has one | Passphrase of the key |

```bash
gpg --armor --export-secret-keys <FINGERPRINT> | gh secret set LINUX_GPG_PRIVATE_KEY
gh secret set LINUX_GPG_PASSPHRASE
```

When the key changes, update the fingerprint in [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) and in `website/lataa.html`. The public key attached to a release only proves something if users can compare its fingerprint with another source.

### What CI Does Automatically
1. The `sign-linux` job downloads the finished `.deb` and `.tar.gz` on a fresh runner, so dependency build scripts cannot reach the key.
2. Signs both files, exports the public key and verifies the signatures against a clean keyring.
3. **Fallback on signing failure:** the `sign-linux` job fails, but the release is still published with the Linux files unsigned and a warning in the log.

---

## Testing Before a Tag Release
1. Trigger **Actions → Build & Sign Cross-Platform Releases → Run workflow** (`workflow_dispatch`) to verify macOS, Windows and Linux signing end-to-end.
2. After merging a PR that bumps the version (see [Cutting a Release](../README.md#cutting-a-release)), tag `main` and push the tag (`git push origin vX.Y.Z`) to publish the signed GitHub Release. The build fails if the tag does not match `Cargo.toml`, `tauri.conf.json` and a non-empty section in `CHANGELOG.md`.
