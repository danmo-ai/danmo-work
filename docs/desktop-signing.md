# Desktop signing, notarization, and updater payloads

Releases ship the **native** shell. `make pack-native-macos` (CI job
`macOS desktop (native)`) assembles `Danmo Work.app`, signs it with a
Developer ID Application certificate and notarizes it with Apple. Without the
secrets below it still builds, but the bundle is only ad-hoc signed and
recipients must right-click → Open.

## Required repo secrets

| Secret | Purpose |
|--------|---------|
| `APPLE_CERTIFICATE` | Developer ID Application `.p12`, single-line base64 |
| `APPLE_CERTIFICATE_PASSWORD` | Password used when exporting the `.p12` |
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Foo (TEAMID)` — must match the cert CN |
| `APPLE_ID` | Apple ID email for notarization |
| `APPLE_PASSWORD` | App-specific password (`abcd-efgh-ijkl-mnop`) |
| `APPLE_TEAM_ID` | 10-character Team ID |

`scripts/ci_import_apple_cert.sh` imports the p12 into a throwaway keychain on
the runner and exports `APPLE_*` to later steps. It skips cleanly when
`APPLE_CERTIFICATE` is unset.

`TAURI_SIGNING_PRIVATE_KEY` signs the native updater payloads (`.sig` +
`latest.json`); the same minisign key as the legacy Tauri updater keeps old
installs updating onto the native app.

## Signing order is the whole game

Signing seals the bundle contents. Touching anything inside a signed bundle
afterwards voids the Developer ID signature *and* the notarization ticket, and
the failure mode is a green CI run plus a "Danmo Work.app is damaged and can't be
opened" dialog for users.

`scripts/pack_native_macos.sh` assembles the payload first and then signs
**inner to outer**:

1. The Rust backend (`Contents/MacOS/danmo-work-backend`), the macOS input helper
   (`Contents/MacOS/dq-darwin-input`) and the bundled ripgrep
   (`Contents/Resources/rg/rg`) each get their own Developer ID signature.
   They are real Mach-O binaries: unsigned under hardened runtime the kernel
   refuses to execute them (the grep engine and input helper silently stop
   working) and notarization rejects the bundle.
2. The `.app` is signed last, with `native/packaging/entitlements.plist`.
3. The script verifies the app and every Mach-O under `Contents/MacOS` and
   `Contents/Resources` carries a `Developer ID Application` authority, and
   fails the job otherwise.
4. The DMG (with the Chinese install notes) is built from the signed `.app` and
   is notarized and stapled separately — the app's ticket does not cover it.

`entitlements.plist` is intentionally empty: the app is not sandboxed, and the
backend, `rg` and `dq-darwin-input` are signed individually rather than
inheriting anything. Add a key only when `notarytool` names it in a rejection.

## Timing

The macOS job builds the Rust backend + native shell (~10 minutes cold) and then notarizes
`.app` and `.dmg`. Apple's notary queue has been observed taking 33 minutes. The
job is capped at `timeout-minutes: 90` — a long "Build macOS native package"
step is usually the queue, not a hang.

## Verifying a published build

```bash
# app carries a notarization ticket that validates offline
xcrun stapler validate "/Applications/Danmo Work.app"
spctl -a -vvv "/Applications/Danmo Work.app"   # → accepted / Notarized Developer ID
# every nested binary is signed with the same identity
codesign -dv --verbose=2 "/Applications/Danmo Work.app/Contents/MacOS/danmo-work-backend"
```

## Updater

The native shell updates itself through the same Tauri manifest
(`latest.json`) and the same minisign key (`TAURI_SIGNING_PRIVATE_KEY`, pubkey
in `native/packaging/keys/updater.key.pub` → `native/src/updater.rs`). That is
deliberate: existing Tauri installs keep auto-updating and land on the native
app instead of being stranded.

Pack scripts produce and sign the payloads when the key is present:

| Platform | Payload | latest.json key |
|----------|---------|-----------------|
| macOS | `Danmo.Work_<v>_<arch>.app.tar.gz` + `.sig` (signed `.app`) | `darwin-aarch64` / `darwin-x86_64` |
| Linux | `Danmo.Work_<v>_<arch>.AppImage` + `.sig` | `linux-x86_64` / `linux-aarch64` |
| Windows | `Danmo.Work_<v>_x64.nsis.zip` + `.sig` (contains the setup) | `windows-x86_64` |

`publish-release` regenerates `latest.json` with
`scripts/generate_updater_latest_json.sh` and attaches it to the release; the
Gitee sync republishes it on the rolling `updater` tag. GitHub
`releases/latest/download/latest.json` is the first endpoint the clients read;
the Gitee manifest is the fallback.

Signing runs through `tauri signer sign` (`@tauri-apps/cli`) in the pack
scripts — only the CLI is installed in CI, not the Tauri app. Rotation means
updating the secret, `native/packaging/keys/updater.key.pub`, and
`PUBLIC_KEY_B64` in `native/src/updater.rs` together.

Windows Authenticode rewrites the setup `.exe` after the pack step. The native
updater downloads `Danmo.Work_<v>_x64.nsis.zip`, so CI runs
`scripts/ci_resign_windows_updater.sh` after SignPath: it rebuilds that zip
from the signed installer and refreshes the minisign `.sig`. Without SignPath
the pack-time zip and signature are already the published payload.