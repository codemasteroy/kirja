# Release Signing & Notarization Setup Guide

[.github/workflows/build.yml](../.github/workflows/build.yml) builds native installers and portable CLI/desktop archives for Linux, Windows, and macOS, and the phone app Kirja Kuitti for Android and iOS. Signing uses **GitHub Secrets & Variables** (Windows: variables of the `release` environment), and a release requires it on every platform: on a `v*` tag, missing credentials or any signing, notarization or verification error fails the workflow, and nothing is published. Only a manual run without credentials, for example in a fork, builds unsigned files. They stay as workflow artifacts and are never released.

In `codemasteroy/kirja`, the heavy build jobs and all macOS/iOS jobs run on organization-hosted [larger runners](https://docs.github.com/en/actions/reference/runners/larger-runners) in the `kirja` runner group (`kirja-linux-8core` for `build-linux` and `build-android`, `kirja-windows-8core` for `build-windows`, and `kirja-macos-xlarge` for the macOS/iOS jobs, since free macOS runners are often in short supply). They need a GitHub Team plan, a payment method, an Actions budget above zero, and public-repository access on the `kirja` runner group; without them these jobs fail. Manual runs in forks fall back automatically to the free standard runners (`ubuntu-24.04`, `windows-latest`, `macos-26`).

---

## Release Artifacts Produced

| Platform | Native Installer | Portable Archive (CLI + Desktop) |
|---|---|---|
| **macOS (Apple Silicon)** | `kirja-macos-arm64.dmg` (`kirja.app`) | `kirja-macos-arm64.tar.gz` |
| **Windows (x86_64)** | `kirja-windows-x86_64-setup.exe` (NSIS), `kirja-windows-x86_64.msi` (MSI) | `kirja-windows-x86_64.zip` |
| **Linux (x86_64)** | `kirja-linux-x86_64.deb` | `kirja-linux-x86_64.tar.gz` |
| **Linux signatures** | `kirja-linux-x86_64.deb.asc`, `kirja-linux-signing-key.asc` | `kirja-linux-x86_64.tar.gz.asc` |
| **Android** | Kirja Kuitti for Google Play, not a file in the release | |
| **iOS** | Kirja Kuitti in TestFlight, not a file in the release | |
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
4. Signs `kirja` (CLI), `kirja-desktop` and `kirja-model` with `--options runtime --timestamp` and submits them to `xcrun notarytool` so Apple's servers record their notarization tickets before packing `kirja-macos-arm64.tar.gz`.

---

## 2. Windows Code Signing (Azure Artifact Signing)

Windows executables and installers are Authenticode-signed with [Azure Artifact Signing](https://learn.microsoft.com/azure/artifact-signing/) (formerly Trusted Signing) through the SHA-pinned action `azure/artifact-signing-action` (`v2.0.0`), with SHA-256 digests and RFC 3161 timestamps from `http://timestamp.acs.microsoft.com`. CI logs in to Azure with GitHub OIDC (`azure/login`, `v3.1.0`), so no Azure secret is stored in GitHub.

Artifact Signing certificates are valid for only a few days and are renewed automatically. Signatures stay valid after that because every file is timestamped.

### Azure Setup
1. Register the `Microsoft.CodeSigning` resource provider in the subscription.
2. Create an **Artifact Signing account** in an EU region (Basic SKU is enough). Note its **Account URI**, for example `https://neu.codesigning.azure.net/` (North Europe) or `https://weu.codesigning.azure.net/` (West Europe). It must match the account's region.
3. Give yourself the **Artifact Signing Identity Verifier** role on the account and complete a **Public** identity validation in the portal. The legal name and address must match the trade register; the validated name is the publisher Windows shows.
4. Create a **Public Trust** certificate profile (program type **None**) from the validated identity.
5. In **Entra ID → App registrations**, create an app (for example `kirja-release-signing`) and add a **federated credential** for GitHub Actions:
   - Organization `codemasteroy`, repository `kirja`, entity type **Environment**, environment `release`.
   - The repository uses GitHub's immutable subject claims, so the subject is `repo:codemasteroy@3074467/kirja@1491718551:environment:release`.
6. On the **certificate profile**, give the app the **Artifact Signing Certificate Profile Signer** role. It needs no other role and no subscription access.

### GitHub `release` Environment
The federated credential trusts every job that runs in the `release` environment, so that environment decides who can sign as the publisher. In **GitHub → Settings → Environments**, create `release` before the first run (GitHub otherwise creates it without restrictions) and set:
- **Deployment branches and tags:** selected branches and tags only, with branch `main` and tag pattern `v*`.
- **Required reviewers** (optional): a person must approve each signing run.

### Add GitHub Variables
These are identifiers, not secrets. Add them as variables of the `release` environment (or of the repository):

| Variable | Required | Value |
|---|---|---|
| `AZURE_CLIENT_ID` | Yes | Application (client) ID of the Entra app |
| `AZURE_TENANT_ID` | Yes | Directory (tenant) ID |
| `AZURE_SIGNING_ENDPOINT` | Yes | Account URI of the Artifact Signing account |
| `AZURE_SIGNING_ACCOUNT` | Yes | Artifact Signing account name |
| `AZURE_CERT_PROFILE` | Yes | Certificate profile name, for example `kirja-release-signing` |

### What CI Does Automatically
1. The `build-windows` job compiles `kirja.exe`, `kirja-desktop.exe` and `kirja-model.exe`. It has no `id-token` permission, so dependency build scripts cannot get an Azure token.
2. The `sign-windows` job runs on a fresh runner in the `release` environment and compiles nothing. It downloads the binaries, logs in to Azure, signs the executables and checks that `Get-AuthenticodeSignature` returns `Valid`.
3. It packs the signed executables into `kirja-windows-x86_64.zip` and bundles the signed `kirja-desktop.exe` and `kirja-model.exe` into `kirja-windows-x86_64-setup.exe` (NSIS) and `kirja-windows-x86_64.msi` (MSI). `tauri bundle` runs with `--no-binary-patching`, because patching would change the signed executable and break its signature.
4. It signs both installers and checks that they return `Valid`.
5. The signing tools are downloaded fresh on each run (`cache-dependencies: false`), so a cache entry from another run cannot replace them.
6. **On failure:** if the Azure login, signing or verification fails, the job fails and nothing is released. See [If a Release Fails](#if-a-release-fails).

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

When the key changes, replace the secrets above and update the fingerprint in all three places before you create the next release tag:
- `LINUX_KEY_FINGERPRINT` in the `release` job of [build.yml](../.github/workflows/build.yml). The job refuses to publish files signed with any other key, and a re-run of an existing tag still uses the old value.
- [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md)
- `src/pages/lataa.astro` in the website repository (`codemasteroy/kirjanpito.work`)

The public key attached to a release only proves something if users can compare its fingerprint with another source.

### What CI Does Automatically
1. The `sign-linux` job downloads the finished `.deb` and `.tar.gz` on a fresh runner, so dependency build scripts cannot reach the key.
2. Signs both files, exports the public key and verifies the signatures against a clean keyring.
3. **On failure:** the `sign-linux` job fails and nothing is released. See [If a Release Fails](#if-a-release-fails).

---

## 4. Android Signing & Google Play (Kirja Kuitti)

The Android app is distributed only through Google Play. Two keys are involved:
- **App signing key:** Google creates and keeps it, and signs the app that phones install (Play app signing, the default for new apps).
- **Upload key:** kirja's own key. Google Play accepts only uploads signed with it. The first upload registers it.

### Create the Upload Key
Create it on your own machine, outside the repository:

```bash
keytool -genkeypair -storetype PKCS12 -keystore kirja-kuitti.p12 -alias kirja-kuitti \
  -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Kirja Kuitti, O=Osuuskunta Vinde, C=FI"

# The certificate's SHA-256 fingerprint
keytool -list -v -keystore kirja-kuitti.p12 | grep SHA256:
```

Keep a backup of `kirja-kuitti.p12`, and its password in a password manager. If the key is lost or leaks, the account owner can ask for an upload key reset in Play Console. Installed apps are not affected.

### Add to the `release` Environment
Unlike repository secrets, environment secrets are available only to jobs on `main` and `v*` tags.

| Name | Type | Value |
|---|---|---|
| `ANDROID_KEYSTORE` | Secret | Base64-encoded `kirja-kuitti.p12` |
| `ANDROID_KEYSTORE_PASSWORD` | Secret | Its password |
| `ANDROID_CERT_SHA256` | Variable | The fingerprint printed above, with colons |

```bash
openssl base64 -A -in kirja-kuitti.p12 | gh secret set ANDROID_KEYSTORE --env release
gh secret set ANDROID_KEYSTORE_PASSWORD --env release
gh variable set ANDROID_CERT_SHA256 --env release
```

### What CI Does Automatically
1. The `build-android` job compiles an unsigned app bundle (`.aab`) for 64-bit and 32-bit ARM.
2. The `sign-android` job signs it on a fresh runner that compiles nothing. It then checks that the certificate matches `ANDROID_CERT_SHA256`, that the app has no network permission and that it is not a debug build.
3. **On failure:** nothing is released. See [If a Release Fails](#if-a-release-fails).
4. After the GitHub Release is published, `publish-google-play` uploads the app to **internal testing**. CI never moves it to another track: a person does that in Play Console. Until the upload is set up as below, the job only shows a warning.

### Set Up the Upload to Google Play
CI logs in to Google with GitHub OIDC, so no Google key is stored in GitHub. Do this once.

1. Upload the first version [by hand](#upload-by-hand). Google's API works only for an app that already has one.
2. In a Google Cloud project, create the service account and let only jobs in the `release` environment use it:

   ```bash
   PROJECT_ID="..."   # your Google Cloud project
   SUBJECT="repo:codemasteroy@3074467/kirja@1491718551:environment:release"
   ACCOUNT="kirja-play-upload@$PROJECT_ID.iam.gserviceaccount.com"

   gcloud services enable androidpublisher.googleapis.com iamcredentials.googleapis.com \
     sts.googleapis.com --project "$PROJECT_ID"
   gcloud iam service-accounts create kirja-play-upload --project "$PROJECT_ID"
   gcloud iam workload-identity-pools create github --project "$PROJECT_ID" --location global
   gcloud iam workload-identity-pools providers create-oidc kirja --project "$PROJECT_ID" \
     --location global --workload-identity-pool github \
     --issuer-uri "https://token.actions.githubusercontent.com" \
     --attribute-mapping "google.subject=assertion.sub" \
     --attribute-condition "assertion.sub == '$SUBJECT'"

   POOL="$(gcloud iam workload-identity-pools describe github --project "$PROJECT_ID" \
     --location global --format 'value(name)')"
   gcloud iam service-accounts add-iam-policy-binding "$ACCOUNT" --project "$PROJECT_ID" \
     --role roles/iam.workloadIdentityUser \
     --member "principal://iam.googleapis.com/$POOL/subject/$SUBJECT"

   gh variable set GOOGLE_PLAY_IDENTITY_PROVIDER --env release --body "$POOL/providers/kirja"
   gh variable set GOOGLE_PLAY_SERVICE_ACCOUNT --env release --body "$ACCOUNT"
   ```

   The service account needs no role in the Cloud project. Azure and Google trust the same environment, so `sign-windows` and `publish-google-play` could each log in to both. Neither may compile anything or run dependency build scripts, and no other job in `release` may get `id-token: write`.
3. In [Play Console](https://play.google.com/console) → **Users and permissions**, invite the service account's email address. Give it access only to Kirja Kuitti, with permission to release to testing tracks and not to production.

If Google Play answers that only draft releases are allowed, the app has not been published yet. Set the variable `GOOGLE_PLAY_RELEASE_STATUS` of the `release` environment to `draft`: CI then uploads a draft, which you roll out in Play Console. Delete the variable later.

### Upload by Hand
1. Open the workflow run in **Actions** and download the artifact `android-signed`. It is kept for 1 day. Unzip it to get `kirja-kuitti.aab`.
2. In [Play Console](https://play.google.com/console), create a release under **Test and release → Testing → Internal testing** and upload the file. Keep automatic protection off: it adds code that is not in this repository.

Google Play accepts each version only once.

---

## 5. iOS Signing & TestFlight (Kirja Kuitti)

The Developer ID certificate from section 1 is only for macOS. iPhone apps need their own certificate and a provisioning profile. Do these once, with the same Apple Developer account:

1. [Identifiers](https://developer.apple.com/account/resources/identifiers/list): register the App ID `work.kirjanpito.kuitti` (explicit, no capabilities).
2. [Certificates](https://developer.apple.com/account/resources/certificates/list): create an **Apple Distribution** certificate, and export it with its private key from Keychain Access as a password-protected `.p12` file.
3. [Profiles](https://developer.apple.com/account/resources/profiles/list): create an **App Store Connect** distribution profile for `work.kirjanpito.kuitti` with that certificate, and download it.
4. [App Store Connect → Apps](https://appstoreconnect.apple.com/apps): add a new iOS app named Kirja Kuitti with the bundle ID `work.kirjanpito.kuitti`. The bundle ID cannot be changed after the first upload.

### Add to the `release` Environment

| Secret | Value |
|---|---|
| `IOS_CERTIFICATE` | Base64-encoded `.p12` Apple Distribution certificate |
| `IOS_CERTIFICATE_PASSWORD` | Password of the `.p12` file |
| `IOS_PROVISIONING_PROFILE` | Base64-encoded `.mobileprovision` file |

```bash
openssl base64 -A -in AppleDistribution.p12 | gh secret set IOS_CERTIFICATE --env release
gh secret set IOS_CERTIFICATE_PASSWORD --env release
openssl base64 -A -in KirjaKuitti.mobileprovision | gh secret set IOS_PROVISIONING_PROFILE --env release
```

The jobs also use `APPLE_API_KEY`, `APPLE_API_ISSUER` and `APPLE_API_KEY_P8` from section 1. The Apple ID method is not enough here.

The certificate and the profile are valid for one year. Renew both and replace the secrets before they expire, or releases fail. Apps already installed from the App Store keep working.

### What CI Does Automatically
1. The `build-ios` job compiles an unsigned archive.
2. The `sign-ios` job signs it on a fresh runner that compiles nothing, checks the signature, app ID and version, and lets App Store Connect validate the file. Nothing is uploaded yet.
3. After the GitHub Release is published, `publish-testflight` uploads the app. This is the last step, because an uploaded build cannot be replaced.

In App Store Connect, the build then appears in **TestFlight** once Apple has processed it. Members of the App Store Connect team can test it right away; other testers only after Apple's beta review. A TestFlight build works for 90 days. CI never submits the app to the App Store: a person does that in App Store Connect.

---

## Testing Before a Tag Release
1. Trigger **Actions → Build & Sign Cross-Platform Releases → Run workflow** (`workflow_dispatch`) on `main` to test signing on every platform. Check in the log that no signing or notarization step was skipped: without credentials, a manual run also succeeds with unsigned files. The `release` job runs only on a tag, so this does not test its file list and Linux key fingerprint checks, or the TestFlight and Google Play uploads.
2. After merging a PR that bumps the version (see [Cutting a Release](../README.md#cutting-a-release)), tag `main` and push the tag (`git push origin vX.Y.Z`) to publish the signed GitHub Release. The build fails if the tag does not match `Cargo.toml`, both `tauri.conf.json` files and a non-empty section in `CHANGELOG.md`.

## If a Release Fails
The tag exists, but no GitHub Release is published. Fix the cause, then open the failed run in **Actions** and choose **Re-run failed jobs**: the release is published once every job has succeeded. The builds passed between jobs are kept for one day, so after that choose **Re-run all jobs**. Also choose **Re-run all jobs** if the `release` job refused the files, for example because Linux files were signed with the wrong key: re-running only the failed job checks the same files again. If the fix needs a code or workflow change, release a new patch version, because a re-run uses the workflow from the tag. If the publishing step itself stopped halfway and left a draft release, delete the draft before you re-run.

If only `publish-testflight` failed, the GitHub Release is already out. Check in App Store Connect that the build is not there, then choose **Re-run failed jobs** within one day. App Store Connect accepts each version only once.

If only `publish-google-play` failed, the GitHub Release is also out. An upload that fails changes nothing in Google Play. Check in Play Console that the version is not there, fix the cause and choose **Re-run failed jobs** within one day, or upload the file [by hand](#upload-by-hand).

Never run or re-run this workflow on a tag up to `v0.10.0`. Those tags contain the old workflow, which can replace the signed files of a published release with unsigned ones.
