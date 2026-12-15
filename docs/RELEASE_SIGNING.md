# Release Signing & Notarization Setup Guide

[.github/workflows/build.yml](../.github/workflows/build.yml) builds native installers and portable CLI/desktop archives for Linux, Windows, and macOS. Signing is **opt-in via GitHub Secrets & Variables**: if credentials are not configured yet, builds still succeed cleanly (producing unsigned artifacts with a CI notice). Once configured, every release is automatically signed and notarized.

---

## Release Artifacts Produced

| Platform | Native Installer | Portable Archive (CLI + Desktop) |
|---|---|---|
| **macOS (Apple Silicon)** | `kirja-macos-arm64.dmg` (`kirja.app`) | `kirja-macos-arm64.tar.gz` |
| **Windows (x86_64)** | `kirja-windows-x86_64-setup.exe` (NSIS), `kirja-windows-x86_64.msi` (MSI) | `kirja-windows-x86_64.zip` |
| **Linux (x86_64)** | `kirja-linux-x86_64.deb` | `kirja-linux-x86_64.tar.gz` |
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
1. Imports the `.p12` into a temporary runner keychain (deleted in `if: always()`).
2. Builds, signs (`Hardened Runtime`), notarizes, and staples `kirja.app` and `kirja-macos-arm64.dmg`.
3. Signs `kirja` (CLI) and `kirja-desktop` with `--options runtime --timestamp` and submits them to `xcrun notarytool` so Apple's servers record their notarization tickets before packing `kirja-macos-arm64.tar.gz`.

---

## 2. Windows Code Signing (Microsoft Artifact Signing — Osuuskunta Vinde)

Microsoft Artifact Signing (formerly Azure Trusted Signing) provides Public Trust Authenticode certificates with **immediate Windows SmartScreen trust** (~$9.99/month, 5,000 signatures/month).

### Azure Portal Setup
1. In the **Azure Portal** (paid Pay-As-You-Go subscription), create an **Artifact Signing Account** in a supported European region:
   - **West Europe** → endpoint `https://weu.codesigning.azure.net/`
   - **North Europe** → endpoint `https://neu.codesigning.azure.net/`
   *(The endpoint URI MUST match the exact region where the account was created.)*
2. Under **Identity validations**, create a **Public Trust** organization validation for **Osuuskunta Vinde** (Finland / PRH registration details) and wait for approval.
3. Under **Certificate profiles**, create a **Public Trust** certificate profile (e.g. `kirja-public-trust`) linked to the validated identity.
4. Create a **Microsoft Entra ID → App registration** (e.g. `kirja-github-release-signer`).
5. On the Artifact Signing Account (or the specific Certificate Profile) → **Access control (IAM)**, grant the App registration the **`Artifact Signing Certificate Profile Signer`** role.
6. Configure authentication using **either** method:
   - **Option A — Passwordless OIDC (Recommended):** In the App registration → **Certificates & secrets → Federated credentials → Add credential → GitHub Actions deploying Azure resources**, configure repository `codemasteroy/kirja` (add credentials for `Tag` / `Branch` `main` or the release environment).
   - **Option B — Client Secret:** In **Certificates & secrets → Client secrets**, create a secret and store it in `AZURE_CLIENT_SECRET`.

### Add GitHub Repository Variables & Secrets
In **GitHub → Settings → Secrets and variables → Actions**:

**Variables:**
| Variable | Required | Example |
|---|---|---|
| `AZURE_SIGNING_ENDPOINT` | Yes | `https://weu.codesigning.azure.net/` (or `https://neu.codesigning.azure.net/`) |
| `AZURE_SIGNING_ACCOUNT` | Yes | Your Artifact Signing Account name |
| `AZURE_CERTIFICATE_PROFILE` | Yes | Your Certificate Profile name (e.g. `kirja-public-trust`) |

**Secrets:**
| Secret | Required | Value |
|---|---|---|
| `AZURE_TENANT_ID` | Yes | Microsoft Entra ID Directory (Tenant) ID |
| `AZURE_CLIENT_ID` | Yes | App Registration Application (Client) ID |
| `AZURE_SUBSCRIPTION_ID` | Yes *(for OIDC — Option A)* | Azure Subscription ID |
| `AZURE_CLIENT_SECRET` | Yes *(for Client Secret — Option B)* | App Registration Client Secret value |

### What CI Does Automatically
1. Builds `kirja.exe` and `kirja-desktop.exe` and signs both in place via `azure/artifact-signing-action@v2` (`SHA256` + `http://timestamp.acs.microsoft.com`), verifying `Get-AuthenticodeSignature` returns `Valid`.
2. Packs the executables into `kirja-windows-x86_64.zip` and bundles `kirja-desktop.exe` into `kirja-windows-x86_64-setup.exe` (NSIS) and `kirja-windows-x86_64.msi` (MSI).
3. Signs both installers via `azure/artifact-signing-action@v2` and verifies both return `Valid`.
4. **Fallback on signing failure:** If Azure authentication, Microsoft Artifact Signing, or signature verification fails, the workflow emits GitHub Actions warnings (and a job summary warning) instead of failing the job, so the unsigned Windows artifacts are still uploaded to the GitHub Release.

### Testing Before a Tag Release
1. Trigger **Actions → Build & Sign Cross-Platform Releases → Run workflow** (`workflow_dispatch`) to verify both macOS and Windows signing end-to-end.
2. Push a version tag (e.g. `git tag v0.1.0 && git push origin v0.1.0`) to publish the signed GitHub Release.
