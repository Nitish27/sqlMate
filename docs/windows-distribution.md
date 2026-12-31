# Windows Distribution

This project ships Windows installers for SqlMate (Tauri v2) as an **NSIS `.exe`** and a **WiX `.msi`**, built in CI on GitHub Actions and attached to the same GitHub release as the macOS build.

The current Windows build is **unsigned**. It works, but Windows SmartScreen shows an
"unknown publisher" warning on first run (users click **More info → Run anyway**). The release
workflow is ready to sign through the SignPath Foundation and starts as soon as the SignPath
settings exist: see [Code signing](#code-signing-signpath-foundation).

## What gets built

| Installer | File | Notes |
|-----------|------|-------|
| NSIS      | `SqlMate_<version>_x64-setup.exe` | Per-user install, no admin/UAC required. |
| MSI (WiX) | `SqlMate_<version>_x64_en-US.msi`  | For enterprise / Group Policy deployment. |

Both embed the app and use the **WebView2 download bootstrapper** — a tiny installer that
fetches the Evergreen WebView2 runtime at install time (already present on Windows 10 1803+
and Windows 11, so most users download nothing). This is configured in
[`src-tauri/tauri.conf.json`](../src-tauri/tauri.conf.json) under `bundle.windows`.

## GitHub Actions release workflow

The repo includes [`.github/workflows/release-windows.yml`](../.github/workflows/release-windows.yml).

It:

- runs on tag pushes like `v0.4.1`, and by hand (`workflow_dispatch`), where the `publish`
  input decides whether it uploads anything (see [Test runs](#test-runs))
- checks that the tag matches the version in `src-tauri/tauri.conf.json`
- builds on a pinned `windows-2025` runner (see note below)
- installs Node (LTS) + the Rust version in `rust-toolchain.toml`, with a Rust build cache
- installs NASM (see [native build notes](#native-build-notes))

Then it works in four steps, because each signature has to be made over the final bytes of
what it signs:

1. **The app.** `npx tauri build --no-bundle` builds `src-tauri/target/release/sqlmate-db.exe`
   on its own. When signing is on, SignPath signs it here.
2. **The installers.** `npx tauri bundle --bundles nsis,msi --no-sign` packs the NSIS `.exe`
   and the MSI around that app. `--no-sign` also skips the updater signatures, because step 3
   changes the installers' bytes.
3. **The installers' signatures.** When signing is on, SignPath signs both installers in one
   request, and the workflow checks all three files with `Get-AuthenticodeSignature`.
4. **The updater signatures.** `npx tauri signer sign` writes a `.sig` next to each installer,
   and [`scripts/verify-updater-signature.mjs`](../scripts/verify-updater-signature.mjs) checks
   each one against the public key in `tauri.conf.json`. The app refuses an update whose
   signature doesn't match the file it downloaded.

Finally it uploads both installers and their `.sig` files to the GitHub release **draft**
for that tag, and adds the Windows entries to the draft's `latest.json` with
[`scripts/windows-updater-json.mjs`](../scripts/windows-updater-json.mjs). Entries that
`release-macos.yml` already wrote are kept.

The updater signatures use the repository secrets described in [In-app updates](updates.md):
`TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Windows code signing
has its own settings, below. `tauri-apps/tauri-action` is used only by `release-macos.yml`.

### One release, both platforms

Both workflows put their files in one draft release per tag, named `SqlMate v<version>`.
On macOS, `tauri-action` finds the draft for the tag or creates it. On Windows, the
"Upload to the release draft" step does the same with `gh`, and refuses to change a release
that is already published. So a single `v*` tag produces **one** draft release containing the
macOS `.dmg`/`.app` **and** the Windows `.exe`/`.msi`, with one `latest.json` for both.

Because both workflows trigger on the same tag push, they share a **`concurrency` lane**:

```yaml
concurrency:
  group: sqlmate-release-${{ github.ref }}
  cancel-in-progress: false
```

This block is present in **both** workflow files and must stay in sync. It serializes the
two runs so the first creates the draft and the second reuses it — without it, the two jobs
can race and create two duplicate draft releases with the artifacts split between them
(tauri-action#914).

### Runner pin

`release-windows.yml` pins `runs-on: windows-2025` rather than `windows-latest`.
GitHub migrated `windows-latest` to Windows Server 2025 in late 2025 and will migrate again
(VS 2026) during 2026. Pinning keeps the toolchain (MSVC, Windows SDK, WiX)
stable across those migrations. `windows-latest` also works today if you prefer to track the
moving alias — just be aware a future migration can change the build environment silently.

## Native build notes

**NASM** must be on `PATH`: `aws-lc-sys` (TLS for SQL Server connections) assembles code with it.
The workflow installs it with `ilammy/setup-nasm`.

`reqwest` uses `native-tls`, which on Windows is SChannel (no OpenSSL), and `keyring` uses
the Windows Credential Manager — neither needs extra build setup.

## Local builds (optional)

You do **not** need a local Windows toolchain to ship — CI builds everything. To build
locally on Windows, you need:

- [Node.js](https://nodejs.org/) (LTS)
- [Rust](https://www.rust-lang.org/) (stable, `x86_64-pc-windows-msvc` — the default host target)
- **Visual Studio C++ Build Tools** with the *Desktop development with C++* workload and a
  Windows 10/11 SDK (provides the MSVC compiler and linker Rust needs)
- **NASM** on `PATH` (needed by `aws-lc-sys`)
- WebView2 runtime (preinstalled on Windows 10 1803+ / Windows 11)

Install the build tools (once), e.g. with winget:

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id NASM.NASM -e
```

Then build:

```powershell
npm install
npm run tauri:build -- --bundles nsis,msi
```

Output lands in:

- NSIS: `src-tauri/target/release/bundle/nsis/`
- MSI:  `src-tauri/target/release/bundle/msi/`

> The first build is slow — it compiles DuckDB and SQLite from source and the full `sqlx` stack.
> Subsequent builds are cached.

## Code signing (SignPath Foundation)

Windows code signing is free for open-source projects through the
[SignPath Foundation](https://signpath.org). The certificate is issued to SignPath Foundation,
so Windows names **SignPath Foundation** as the publisher, not SqlMate. SignPath has to accept
the project first ([signpath.org/apply](https://signpath.org/apply)). Until its settings exist
in GitHub, the signing steps are skipped and the installers ship unsigned.

### What gets signed

- `sqlmate-db.exe`, the app itself. SignPath can sign the files inside an MSI but not inside
  an NSIS installer, so the app is signed on its own before the installers are built around
  it. Both installers then contain the signed app.
- `SqlMate_<version>_x64-setup.exe` and `SqlMate_<version>_x64_en-US.msi`.

Not signed yet: the uninstaller inside the NSIS installer. Tauri can only sign it while it
builds the installer, and that happens before SignPath sees anything.

### Two approvals per release

Each release sends two signing requests to SignPath: `app` in step 1, then `installers` in
step 3. Each waits up to two hours for approval on signpath.io, and the job waits with it.
Approve the first. The second arrives about a minute later, once the installers are built
around the signed app.

If a request is denied or times out, the job fails before anything is uploaded, so the draft
is unchanged. Start a new run on the same tag:

```bash
gh workflow run release-windows.yml --ref v<version> -f publish=true
```

Re-running the failed job works too, unless the SignPath policy refuses re-runs.

### Settings

In SignPath, the project needs:

- the GitHub.com trusted build system linked to it
- a release-signing policy with approval on
- GitHub-hosted runners only (`runners.require_github_hosted`), which SignPath requires for
  open-source projects
- two artifact configurations, with the slugs `app` and `installers`:

```xml
<!-- app -->
<artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
  <parameters>
    <parameter name="version" required="true" />
  </parameters>
  <zip-file>
    <pe-file path="sqlmate-db.exe" product-name="SqlMate" product-version="${version}">
      <authenticode-sign />
    </pe-file>
  </zip-file>
</artifact-configuration>
```

```xml
<!-- installers -->
<artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
  <parameters>
    <parameter name="version" required="true" />
  </parameters>
  <zip-file>
    <pe-file path="SqlMate_*_x64-setup.exe" product-name="SqlMate" product-version="${version}">
      <authenticode-sign />
    </pe-file>
    <msi-file path="SqlMate_*_x64_en-US.msi">
      <authenticode-sign />
    </msi-file>
  </zip-file>
</artifact-configuration>
```

The product name and version in these rules must match the files. The workflow's
"Show the version details" step prints them for the app and the NSIS installer.

In GitHub, under **Settings → Secrets and variables → Actions**:

- the **secret** `SIGNPATH_API_TOKEN`: the API token of a SignPath user who can submit
  signing requests for the project
- the **variables** `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG` and
  `SIGNPATH_SIGNING_POLICY_SLUG`

Signing turns on when `SIGNPATH_PROJECT_SLUG` is set. Set all four together: with only some
of them, the signing steps run and fail. The workflow's `actions: read` permission is what
lets SignPath fetch the files to sign from the run's artifacts.

### Test runs

Start the workflow by hand with `publish` off:

```bash
gh workflow run release-windows.yml --ref <branch> -f publish=false
```

It builds, and signs when signing is on, exactly as a release would, but touches no release.
The installers and their `.sig` files are kept as the run's `windows-installers` artifact.
To check the updater signatures on a Mac:

```bash
gh run download <run-id> -n windows-installers -D <dir>
node scripts/verify-updater-signature.mjs <dir>/nsis/SqlMate_<version>_x64-setup.exe <dir>/msi/SqlMate_<version>_x64_en-US.msi
```

With signing on, the "Check the Windows signatures" step must show `Valid` for all three
files. On Windows, the installer's **Properties → Digital Signatures** tab shows the same.

### SmartScreen

No certificate, EV included, removes the SmartScreen warning at once; it fades as people
download the signed files.

## Configuring the AI (text-to-SQL) key

The AI text-to-SQL feature needs a Groq API key. The backend resolves it from the first
non-empty source (`resolve_groq_api_key` in `src-tauri/src/lib.rs`):

1. The `YOUR_GROQ_API_KEY` environment variable. During development this is loaded from a
   `.env` file by `dotenvy`; on an end-user machine it can be set as a normal user/system
   environment variable.
2. A `groq_api_key` field in `config.json` in the app config directory. This is the path
   for **installed** builds, which have no `.env` in their working directory.

On Windows the config file lives at:

```
%APPDATA%\com.sqlmate.db\config.json
```

with contents:

```json
{ "groq_api_key": "gsk_your_key_here" }
```

> Historically the key was read only from `.env` in the working directory, so text-to-SQL
> silently failed for installed users (this affected macOS too). The `config.json` fallback
> above fixes that. A future enhancement is a Settings UI to enter the key from inside the
> app (writing this same `config.json`), which fits naturally into the appearance/settings
> system currently under development.

## First Windows release checklist

1. Merge the Windows workflow and config to the default branch.
2. Bump the version in `package.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json`.
3. Push a version tag:

   ```powershell
   git tag v0.4.1
   git push origin v0.4.1
   ```

4. Wait for **both** `release-windows` and `release-macos` workflows to finish. Once signing
   is on, approve the two SignPath requests on signpath.io while `release-windows` runs (see
   [Two approvals per release](#two-approvals-per-release)).
5. Open the draft GitHub release — it should contain the `.exe`, `.msi`, `.dmg`, and `.app`,
   their `.sig` files and one `latest.json`.
6. Download the `.exe` and test it on a clean Windows machine. No certificate, EV included,
   removes the SmartScreen warning at once; it fades as people download the signed files.
7. Publish the release.
