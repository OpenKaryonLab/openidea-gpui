# Packages and releases

How to build the macOS, Linux and Windows packages, sign them and publish a release.

## Building

You need the Rust toolchain pinned in `mise.toml` (currently 1.100.0 with rustfmt and clippy; `mise install rust` sets it up). A clean build takes a long time: gpui, gpui-component and the OpenIDEA crates are compiled from source. Later builds are incremental.

The Linux and macOS packages include `openidea-server` beside the desktop executable for remote hosts with the same operating system and CPU architecture. Build both binaries from the same checkout before packaging.

On macOS you also need the Xcode command line tools (`xcode-select --install`). GPUI's shaders are compiled at run time.

```sh
cargo build --release -p ide-gpui -p ide-host --bin openidea-gpui --bin openidea-server
packaging/macos/bundle.sh          # dist/OpenIDEA GPUI.app
packaging/macos/bundle.sh --dmg    # also writes a .dmg and its .sha256
```

For a release that opens without the Gatekeeper warning, sign it with a Developer ID and notarize it (Apple Developer account needed):

```sh
xcrun notarytool store-credentials openidea-notary --apple-id <id> --team-id <TEAMID>   # once
DEVELOPER_ID="Developer ID Application: <Name> (<TEAMID>)" NOTARY_PROFILE=openidea-notary \
  packaging/macos/bundle.sh --dmg
```

The script signs with the hardened runtime, notarizes the app and the .dmg, staples both tickets and checks them with `stapler validate` and `spctl --assess`. Without these variables it signs ad hoc as before.

On Linux you need a C toolchain, `pkg-config` and the development files of the libraries GPUI links against. On Debian or Ubuntu:

```sh
sudo apt-get install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev
cargo build --release -p ide-gpui -p ide-host --bin openidea-gpui --bin openidea-server
packaging/linux/package.sh         # dist/OpenIDEA-GPUI-<version>-linux-<arch>.tar.gz and its .sha256
```

The experimental Windows x86_64 build uses the MSVC toolchain and PowerShell 7. The manual **Windows package and smoke test** workflow unpacks the ZIP, runs a Rust project with Ctrl+R, opens and cancels the folder dialog, and checks a command in the integrated terminal. It saves screenshots as a workflow artifact. To build the ZIP locally, run

```powershell
cargo build --release --locked -p ide-gpui
./packaging/windows/package.ps1
```

Tests: `cargo test -p ide-host -p ide-lsp -p ide-gpui`. The GPUI tests open windows, so on a Linux machine without a display run them under `xvfb-run`. On Linux some GPUI tests still fail, mostly because they press macOS shortcuts; they are listed with the reason in `.github/linux-test-skips.txt`, which CI skips. The tests that need real language servers are `#[ignore]`d; the Real-server e2e workflow runs them.

CI (`.github/workflows/ci.yml`) builds and tests every push and pull request to `main` on Linux and builds on macOS arm64. The Real-server e2e workflow (`.github/workflows/e2e.yml`) runs nightly and by hand: rust-analyzer, gopls, jdtls, kotlin-lsp and Gradle against the projects in `fixtures/`.

## Releases

Releases are built by GitHub Actions (`.github/workflows/release.yml`), not on a local machine:

1. Set the version in `crates/ide-gpui/Cargo.toml` (and `Cargo.lock`, which `cargo build` updates), rename the `Unreleased` section of `CHANGELOG.md` to that version with the date, and merge to `main`.
2. Tag the merge commit and push the tag:

```sh
git tag v0.1.2
git push origin v0.1.2
```

3. The workflow checks that the tag matches the crate version, builds the macOS arm64 DMG (app bundle with its icon, by `packaging/macos/bundle.sh`) and the Linux x86_64 tarball (`packaging/linux/package.sh`), writes a `.sha256` for each, and publishes the GitHub Release with the version's `CHANGELOG.md` section as notes (or the tag message when there is none). A tag with a suffix, such as `v0.1.2-rc.1`, makes a prerelease.

Run by hand (Actions > Release > Run workflow), it builds the chosen branch or tag: with an empty release tag it is a dry run and the files are kept as workflow artifacts only; with a release tag it uploads the files into that release, and makes it as a draft when it does not exist yet. Running it again for a published release replaces its files and keeps its notes.

To enable Developer ID signing, add the repository secrets `APPLE_CERT_P12` (base64 of the Developer ID Application certificate and private key exported as a .p12), `APPLE_CERT_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID` and `APPLE_APP_PASSWORD` (an app-specific password). Restrict release tag creation to trusted maintainers and set the Actions variable `MACOS_SIGN_RELEASE` to `true`. A signed release must run from the matching tag. The workflow imports the certificate into a temporary keychain and verifies both stapled tickets before uploading. Missing credentials or a rejected submission fail the release. Dry runs and builds with signing disabled use ad hoc signing.

