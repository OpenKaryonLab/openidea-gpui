<p align="center">
  <img src="packaging/macos/AppIcon.png" alt="OpenIDEA GPUI" width="128">
</p>

# OpenIDEA GPUI

OpenIDEA GPUI is a native desktop front end for [OpenIDEA](https://github.com/l0ng-ai/openidea), the Rust IDE that follows the IntelliJ IDEA way of working. It is drawn with GPUI, the GPU UI framework from Zed (vendored here together with gpui-component), and it replaces the old Tauri/WebView front end, which has been removed from this tree. The backend is still OpenIDEA's: the `ide-*` Rust crates for editing, language servers, debugging, git, search and running code are reused, with some changes for Java, Kotlin and Gradle support in ide-host, ide-lsp, ide-sdk and ide-build. The new code is in `crates/ide-gpui`.

This is an unofficial build, not a release of the OpenIDEA project; the OpenIDEA name refers to the upstream project.

![OpenIDEA GPUI with a Rust project open](.github/screenshot.png)

## Status

Version 0.2.0. Tested on macOS 27.2.1 (Apple Silicon). A Linux x86_64 build is compiled and its tests run in CI, but it has not been tried on a Linux desktop.

The work was tracked against a matrix of 171 rows. Each row is one visible element or behaviour of the old WebView version (tab strip, completion popup, Git Log columns, and so on). 134 of the rows are "core": things a developer meets within a normal hour of editing, running, debugging or committing.

- Core rows: 128 of 134 are done and were seen working on screen.
- All rows: 163 of 171 are done, 8 are partial.

"Seen on screen" means the row was exercised in the running release build (clicking, typing, looking at the result), not only covered by a unit test. A few inputs could not be driven by the test tooling, so six core rows are checked by hand only and are not counted as done:

- multiple carets with held modifiers (Alt+Shift+click, rectangular selection by mouse)
- type-ahead in the tab overflow list
- Back/Forward with mouse buttons 4/5 and trackpad swipe
- Search Everywhere opened by double Shift
- typing in the project tree to filter (speed search)
- GitHub check marks in the Git Log (need a github.com remote)

The two non-core partial rows are dragging tabs to reorder or split (the insertion line is unchecked) and Alt-drag to copy in the project tree. There is also a list of known smaller defects that I have not fixed yet; see Known limits.

## What works

- Editor: syntax highlighting, completion with documentation, hover, signature help, inlay hints, quick fixes, go to definition and implementations, rename, find usages, multiple carets, soft wrap, whitespace display, snippets, indent handling, large-file mode, font zoom (see Status for the rows checked by hand). Refactorings other than rename (Safe Delete, Pull Up/Push Down, Extract Method/Variable/Constant/Interface, Inline, Move, Change Signature) and Local History are included but were outside the parity matrix, so they are not checked on screen.
- Languages: Rust, Go, Kotlin and Java, including Gradle multi-module projects (module rows in the project tree, External Libraries, Scratches). Run and debug configurations for these, with the gutter run icons.
- Navigation: tabs (pinned, preview, overflow, drag), Search Everywhere, Go to File, Recent Files and Locations, project tree with compact packages and speed search, Structure, Bookmarks, TODO, Problems (see Status for the rows checked by hand).
- Diff viewer: side by side with hunk staging, and file history and history for a selection.
- Git: Commit window with Shelf and Stash tabs, Git Log, blame in the editor, branches and file history.
- Run and debug: run configurations, console with find/soft-wrap/scroll-to-end, debugger session tabs, breakpoints dialog, conditional/log/hit-count breakpoints, test tree with export.
- Terminal: tabs, split right/down, find, shell integration through the OpenIDEA terminal crate.
- Search: Find in Files with masks and history, Search Everywhere.
- Windows: several project windows in one process; recovery of unsaved files after a crash.

## Roadmap

What is not in the native app yet is tracked as GitHub issues grouped in milestones, and each milestone has an epic issue that lists its issues. Each milestone below that says "merged" had its work land in the pull request named there; "done" means the planned work is finished; "Open" lists the planned work that remains, and "Review follow-ups" lists what code review left to fix.

| Milestone | Epic | State |
| --- | --- | --- |
| [Go](https://github.com/Pecnikas/openidea-gpui/milestone/3) | [#123](https://github.com/Pecnikas/openidea-gpui/issues/123) | done (#203). Review follow-ups: [#342](https://github.com/Pecnikas/openidea-gpui/issues/342) |
| [Git + GitHub](https://github.com/Pecnikas/openidea-gpui/milestone/4) | [#124](https://github.com/Pecnikas/openidea-gpui/issues/124) | done (#131). Review follow-ups: [#324](https://github.com/Pecnikas/openidea-gpui/issues/324), [#330](https://github.com/Pecnikas/openidea-gpui/issues/330) |
| [GitLab](https://github.com/Pecnikas/openidea-gpui/milestone/5) | [#125](https://github.com/Pecnikas/openidea-gpui/issues/125) | done (#209). Review follow-ups: [#325](https://github.com/Pecnikas/openidea-gpui/issues/325), [#370](https://github.com/Pecnikas/openidea-gpui/issues/370), [#371](https://github.com/Pecnikas/openidea-gpui/issues/371) |
| [Workbench + look](https://github.com/Pecnikas/openidea-gpui/milestone/8) | [#128](https://github.com/Pecnikas/openidea-gpui/issues/128) | done (#211). Review follow-ups: [#327](https://github.com/Pecnikas/openidea-gpui/issues/327) |
| [Kotlin + Gradle](https://github.com/Pecnikas/openidea-gpui/milestone/1) | [#121](https://github.com/Pecnikas/openidea-gpui/issues/121) | merged #204. Open: [#7](https://github.com/Pecnikas/openidea-gpui/issues/7), [#17](https://github.com/Pecnikas/openidea-gpui/issues/17), [#116](https://github.com/Pecnikas/openidea-gpui/issues/116), [#117](https://github.com/Pecnikas/openidea-gpui/issues/117) (coroutine debugger, Java to Kotlin, Change Signature and Extract Interface dialogs, evaluate expression). Review follow-ups: [#347](https://github.com/Pecnikas/openidea-gpui/issues/347), [#360](https://github.com/Pecnikas/openidea-gpui/issues/360), [#361](https://github.com/Pecnikas/openidea-gpui/issues/361) |
| [Rust + Cargo](https://github.com/Pecnikas/openidea-gpui/milestone/2) | [#122](https://github.com/Pecnikas/openidea-gpui/issues/122) | merged #186. Open: [#22](https://github.com/Pecnikas/openidea-gpui/issues/22), [#23](https://github.com/Pecnikas/openidea-gpui/issues/23) (coverage with cargo-llvm-cov, profiling with perf). Review follow-ups: [#346](https://github.com/Pecnikas/openidea-gpui/issues/346), [#374](https://github.com/Pecnikas/openidea-gpui/issues/374) |
| [Python](https://github.com/Pecnikas/openidea-gpui/milestone/10) | [#169](https://github.com/Pecnikas/openidea-gpui/issues/169) | merged #205. Open: [#159](https://github.com/Pecnikas/openidea-gpui/issues/159), [#160](https://github.com/Pecnikas/openidea-gpui/issues/160), [#161](https://github.com/Pecnikas/openidea-gpui/issues/161), [#163](https://github.com/Pecnikas/openidea-gpui/issues/163) (coverage, profiling, Settings pages, Go to Test). Review follow-ups: [#345](https://github.com/Pecnikas/openidea-gpui/issues/345) |
| [Settings](https://github.com/Pecnikas/openidea-gpui/milestone/6) | [#126](https://github.com/Pecnikas/openidea-gpui/issues/126) | merged #207. Open: [#70](https://github.com/Pecnikas/openidea-gpui/issues/70), [#72](https://github.com/Pecnikas/openidea-gpui/issues/72), [#73](https://github.com/Pecnikas/openidea-gpui/issues/73), [#74](https://github.com/Pecnikas/openidea-gpui/issues/74), [#75](https://github.com/Pecnikas/openidea-gpui/issues/75), [#76](https://github.com/Pecnikas/openidea-gpui/issues/76) (the remaining pages). Review follow-ups: [#326](https://github.com/Pecnikas/openidea-gpui/issues/326), [#331](https://github.com/Pecnikas/openidea-gpui/issues/331), [#332](https://github.com/Pecnikas/openidea-gpui/issues/332), [#333](https://github.com/Pecnikas/openidea-gpui/issues/333), [#334](https://github.com/Pecnikas/openidea-gpui/issues/334), [#335](https://github.com/Pecnikas/openidea-gpui/issues/335), [#336](https://github.com/Pecnikas/openidea-gpui/issues/336), [#337](https://github.com/Pecnikas/openidea-gpui/issues/337) |
| [Integrations](https://github.com/Pecnikas/openidea-gpui/milestone/7) | [#127](https://github.com/Pecnikas/openidea-gpui/issues/127) | merged #202. Open: [#83](https://github.com/Pecnikas/openidea-gpui/issues/83) (remote development). Review follow-ups: [#329](https://github.com/Pecnikas/openidea-gpui/issues/329), [#368](https://github.com/Pecnikas/openidea-gpui/issues/368), [#369](https://github.com/Pecnikas/openidea-gpui/issues/369) |
| [Parity follow-ups](https://github.com/Pecnikas/openidea-gpui/milestone/9) | [#129](https://github.com/Pecnikas/openidea-gpui/issues/129) | merged #206. Open: the manual checks ([#99](https://github.com/Pecnikas/openidea-gpui/issues/99), [#100](https://github.com/Pecnikas/openidea-gpui/issues/100), [#101](https://github.com/Pecnikas/openidea-gpui/issues/101), [#102](https://github.com/Pecnikas/openidea-gpui/issues/102), [#103](https://github.com/Pecnikas/openidea-gpui/issues/103), [#104](https://github.com/Pecnikas/openidea-gpui/issues/104), [#105](https://github.com/Pecnikas/openidea-gpui/issues/105), [#106](https://github.com/Pecnikas/openidea-gpui/issues/106), [#107](https://github.com/Pecnikas/openidea-gpui/issues/107)), [#112](https://github.com/Pecnikas/openidea-gpui/issues/112) notarized build (bundle.sh supports Developer ID, the workflow needs Apple credentials), [#113](https://github.com/Pecnikas/openidea-gpui/issues/113) Windows build (a Linux x86_64 build and CI and release workflows on GitHub Actions came in #314 and #317). Review follow-ups: [#328](https://github.com/Pecnikas/openidea-gpui/issues/328), [#322](https://github.com/Pecnikas/openidea-gpui/issues/322) (CI and releases) |
| [YAML](https://github.com/Pecnikas/openidea-gpui/milestone/13) | [#201](https://github.com/Pecnikas/openidea-gpui/issues/201) | merged #210. Open: [#197](https://github.com/Pecnikas/openidea-gpui/issues/197) (Docker Compose service references and gutter run icons). Review follow-ups: [#344](https://github.com/Pecnikas/openidea-gpui/issues/344), [#350](https://github.com/Pecnikas/openidea-gpui/issues/350) |
| [TypeScript](https://github.com/Pecnikas/openidea-gpui/milestone/11) | [#168](https://github.com/Pecnikas/openidea-gpui/issues/168) | merged #208. Open: [#135](https://github.com/Pecnikas/openidea-gpui/issues/135), [#136](https://github.com/Pecnikas/openidea-gpui/issues/136), [#139](https://github.com/Pecnikas/openidea-gpui/issues/139), [#144](https://github.com/Pecnikas/openidea-gpui/issues/144), [#146](https://github.com/Pecnikas/openidea-gpui/issues/146), [#148](https://github.com/Pecnikas/openidea-gpui/issues/148), [#150](https://github.com/Pecnikas/openidea-gpui/issues/150), [#152](https://github.com/Pecnikas/openidea-gpui/issues/152), [#154](https://github.com/Pecnikas/openidea-gpui/issues/154), [#155](https://github.com/Pecnikas/openidea-gpui/issues/155), [#157](https://github.com/Pecnikas/openidea-gpui/issues/157) (for example Run and Debug a .ts file, Vitest and Jest, source-map debugging, coverage). Review follow-ups: [#343](https://github.com/Pecnikas/openidea-gpui/issues/343), [#348](https://github.com/Pecnikas/openidea-gpui/issues/348), [#349](https://github.com/Pecnikas/openidea-gpui/issues/349) |
| [JavaScript](https://github.com/Pecnikas/openidea-gpui/milestone/12) | [#185](https://github.com/Pecnikas/openidea-gpui/issues/185) | not started. Open: [#170](https://github.com/Pecnikas/openidea-gpui/issues/170), [#171](https://github.com/Pecnikas/openidea-gpui/issues/171), [#172](https://github.com/Pecnikas/openidea-gpui/issues/172), [#173](https://github.com/Pecnikas/openidea-gpui/issues/173), [#174](https://github.com/Pecnikas/openidea-gpui/issues/174), [#175](https://github.com/Pecnikas/openidea-gpui/issues/175), [#176](https://github.com/Pecnikas/openidea-gpui/issues/176), [#177](https://github.com/Pecnikas/openidea-gpui/issues/177), [#178](https://github.com/Pecnikas/openidea-gpui/issues/178), [#179](https://github.com/Pecnikas/openidea-gpui/issues/179), [#180](https://github.com/Pecnikas/openidea-gpui/issues/180), [#181](https://github.com/Pecnikas/openidea-gpui/issues/181), [#182](https://github.com/Pecnikas/openidea-gpui/issues/182), [#183](https://github.com/Pecnikas/openidea-gpui/issues/183), [#184](https://github.com/Pecnikas/openidea-gpui/issues/184) (code intelligence, run, test, debug, ESLint and Prettier, npm, coverage, profiling, templates) |
| [Swift](https://github.com/Pecnikas/openidea-gpui/milestone/18) | [#287](https://github.com/Pecnikas/openidea-gpui/issues/287) | merged #313: Swift packages with sourcekit-lsp, build, run, test and debug, dependencies, coverage. Open: [#276](https://github.com/Pecnikas/openidea-gpui/issues/276) (Swift Error breakpoint), [#278](https://github.com/Pecnikas/openidea-gpui/issues/278) (New Swift Package), [#279](https://github.com/Pecnikas/openidea-gpui/issues/279), [#280](https://github.com/Pecnikas/openidea-gpui/issues/280), [#281](https://github.com/Pecnikas/openidea-gpui/issues/281), [#282](https://github.com/Pecnikas/openidea-gpui/issues/282), [#283](https://github.com/Pecnikas/openidea-gpui/issues/283), [#284](https://github.com/Pecnikas/openidea-gpui/issues/284), [#285](https://github.com/Pecnikas/openidea-gpui/issues/285), [#286](https://github.com/Pecnikas/openidea-gpui/issues/286) (Xcode project support). Review follow-ups: [#321](https://github.com/Pecnikas/openidea-gpui/issues/321) |
| [Ruby](https://github.com/Pecnikas/openidea-gpui/milestone/14) | [#246](https://github.com/Pecnikas/openidea-gpui/issues/246) | merged #312: code intelligence (ruby-lsp, RuboCop), Minitest and RSpec runs and test tree, rdbg debugging, Rake tasks, Bundler (Gemfile banner, bundle install), Rails navigation, IRB console. Open: [#239](https://github.com/Pecnikas/openidea-gpui/issues/239), [#240](https://github.com/Pecnikas/openidea-gpui/issues/240), [#241](https://github.com/Pecnikas/openidea-gpui/issues/241), [#242](https://github.com/Pecnikas/openidea-gpui/issues/242) (Go to Test, SimpleCov coverage, New Project, Settings page). Serious review findings: [#319](https://github.com/Pecnikas/openidea-gpui/issues/319). Review follow-ups: [#320](https://github.com/Pecnikas/openidea-gpui/issues/320) |
| [Mobile](https://github.com/Pecnikas/openidea-gpui/milestone/15) | [#227](https://github.com/Pecnikas/openidea-gpui/issues/227) | merged #315: Logcat, Android emulators, run and debug on a device, iOS Simulator log. Open: [#218](https://github.com/Pecnikas/openidea-gpui/issues/218) (Attach Debugger to Android Process), [#220](https://github.com/Pecnikas/openidea-gpui/issues/220), [#221](https://github.com/Pecnikas/openidea-gpui/issues/221) (iOS Xcode run, debug and actions), [#222](https://github.com/Pecnikas/openidea-gpui/issues/222), [#223](https://github.com/Pecnikas/openidea-gpui/issues/223), [#224](https://github.com/Pecnikas/openidea-gpui/issues/224), [#225](https://github.com/Pecnikas/openidea-gpui/issues/225), [#226](https://github.com/Pecnikas/openidea-gpui/issues/226) (Flutter). Review follow-ups: [#323](https://github.com/Pecnikas/openidea-gpui/issues/323) |
| [AI agents](https://github.com/Pecnikas/openidea-gpui/milestone/16) | [#265](https://github.com/Pecnikas/openidea-gpui/issues/265) | merged #311: Agent window test rig, conversation with Markdown and tool cards, task list, approvals, task changes with diffs, session import, agent plugins page, agent automations and session schedules (#351). 20 issues closed. Open: [#253](https://github.com/Pecnikas/openidea-gpui/issues/253) (generate a commit message with an agent). Review follow-ups: [#318](https://github.com/Pecnikas/openidea-gpui/issues/318) |
| [C/C++](https://github.com/Pecnikas/openidea-gpui/milestone/17) | [#310](https://github.com/Pecnikas/openidea-gpui/issues/310) | merged #356: CMake projects (configure, presets and profiles, targets), clangd code intelligence, Switch Header/Source, GoogleTest, Catch2, doctest and CTest test tree, LLDB and GDB debugging with Memory View, disassembly, watchpoints, Attach to Process, core dumps and remote GDB, sanitizer reports, Valgrind Memcheck, Makefile and Meson projects, New C/C++ Project. All 22 issues closed |

One more set of review follow-ups spans several areas: [#372](https://github.com/Pecnikas/openidea-gpui/issues/372).

I plan language work for the languages in the table above. Other languages, frameworks and Maven are out of scope, and I list them in [#114](https://github.com/Pecnikas/openidea-gpui/issues/114).

## Install

### macOS (Apple Silicon)

1. From the latest release on the Releases page, download `OpenIDEA-GPUI-<version>-macos-arm64.dmg` and its `.dmg.sha256` file. In the download folder, check the file:

```sh
shasum -a 256 -c OpenIDEA-GPUI-*-macos-arm64.dmg.sha256
```

2. Drag OpenIDEA GPUI to Applications.
3. The app is not notarized and is signed ad hoc only, so Gatekeeper blocks the first launch. Open the app once and close the warning, then go to System Settings > Privacy & Security and click Open Anyway. Or remove the quarantine flag:

```sh
xattr -dr com.apple.quarantine "/Applications/OpenIDEA GPUI.app"
```

### Linux (x86_64)

From a release that has one (0.1.1 and earlier are macOS only), download `OpenIDEA-GPUI-<version>-linux-x86_64.tar.gz` and its `.tar.gz.sha256` file, check and unpack it:

```sh
sha256sum -c OpenIDEA-GPUI-*-linux-x86_64.tar.gz.sha256
tar xzf OpenIDEA-GPUI-*-linux-x86_64.tar.gz
```

Run `openidea-gpui` from the unpacked folder, or run its `install.sh`, which copies `openidea-gpui` and `openidea-server` to `~/.local/bin` and adds the menu entry and the icon under `~/.local/share` (`sudo PREFIX=/usr/local ./install.sh` installs system-wide). The app needs glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36 or newer), X11 or Wayland, and a Vulkan driver.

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

## Editor and project shortcuts

- With Vim off, choose **Edit → Macros → Start Recording Macro**. Type text in the editor and
  use navigation or deletion keys. Choose **Stop Recording Macro** and **Play Last Macro**.
  Use **Name Last Macro** to keep it across restarts. Search for the name in **Find Action**
  to play or delete it, or in **Settings → Keymap** to assign a shortcut.
- **Code → Reformat Changed Text** compares the live document with the tracked version at HEAD.
  The formatter must support range formatting. One Undo restores all the original changes.
- Enable **File Nesting** in the Project tree options. **File Nesting Rules** accepts comma-separated
  parent and child suffixes such as `.js=.js.map, .css=.css.map`. The chevron folds generated files.
  Selecting, moving or deleting a parent still acts only on the selected file.
- Open **Background Tasks** in the status bar to pause or resume an active indexing pass.
  Already indexed files stay searchable.

## Comparing files

Run `openidea-gpui diff LEFT RIGHT` for a read-only two-file comparison. Use
`openidea-gpui diff LEFT ORIGINAL RIGHT` to see both versions against the original in the middle.
`--diff` also works. Choose **File → Compare Files** or select two or three files in the
Project tree and choose **Compare Files**. The tree uses the displayed row order. Use the up and down arrows on the comparison toolbar
to visit differences on either side.

Right-click in an editor and choose **Compare with Clipboard** to compare copied text with the
selection or, when nothing is selected, the complete in-memory document.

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

## Data locations

On macOS the app keeps its settings and its data in `~/Library/Application Support/io.github.pecnikas.openidea-gpui`. On Linux it keeps its settings in `~/.config/io.github.pecnikas.openidea-gpui` and its data in `~/.local/share/io.github.pecnikas.openidea-gpui` (`$XDG_CONFIG_HOME` and `$XDG_DATA_HOME` move them). The folder name is the app identity `io.github.pecnikas.openidea-gpui`. Version 0.1.0 used `ai.l0ng.openidea.gpui`; 0.1.1 moves that folder to the new name on first start (only when the new folder does not exist yet and no override variable is set); the official OpenIDEA app uses `ai.l0ng.openidea`, and the GPUI build never reads or writes that one, so both can be installed and run side by side without sharing settings, keymaps or state.

Quit 0.1.0 before the first start of 0.1.1, because the folder is moved on that start. macOS treats 0.1.1 as a new app, so privacy permission prompts and saved window state start fresh. The first start also reads the login shell PATH again (a one-time cache under `~/Library/Caches`).

On macOS configuration and data share that folder by default. On any platform, move them separately with these environment variables (absolute paths only):

- `OPENIDEA_GPUI_CONFIG_DIR` for configuration
- `OPENIDEA_GPUI_DATA_DIR` for data (UI state, recovery files, caches)

On Linux and macOS a second launch of the same binary hands its arguments to the running process and exits. A folder opens as a window (or brings its window forward), and a file opens in the window whose project contains it. Set `OPENIDEA_GPUI_NEW_INSTANCE=1` to start a separate process.

Things that live outside these folders are shared with any other tool, as usual: your projects, the per-project `.openidea/` folder, and toolchain folders such as `~/.cargo` and `~/go` that language support reads.

## Known limits

- Releases target macOS on Apple Silicon and Linux x86_64. The experimental Windows workflow still needs validation on a Windows desktop.
- Releases so far are ad-hoc signed and not notarized; `packaging/macos/bundle.sh` can sign with a Developer ID and notarize (see Build from source).
- On Linux and Windows, use Ctrl+S to save, Ctrl+F to find, Ctrl+Shift+F to search the project, and Ctrl+Alt+Shift+O to open a folder. Some shortcuts still use Super or the Windows key and some menus show macOS symbols.
- The six manual-only rows and two partial rows listed under Status.
- Without CodeLLDB, Rust is debugged with lldb-dap, which evaluates C: Rust conditions and watches are refused with a message, and CodeLLDB is offered for installation.
- Run while the same configuration runs opens a second tab instead of replacing it.
- On Windows a second launch starts a second process. New Window, Open in New Window and several folder arguments share one process.
- A recovered file that no longer exists on disk is not restored into a tab.
- Rebuilding over a debuggee that still runs can hang lldb-dap when the program was started by Run or from a terminal.
- Not in this version: remote development ([#83](https://github.com/Pecnikas/openidea-gpui/issues/83)). See Roadmap.
- Refactorings beyond rename and Local History are included but were outside the parity matrix and are not checked on screen.
- YAML files of a project inside a folder whose name starts with a dot (`~/.dotfiles/ci`) get no SchemaStore schema by their name: yaml-language-server's patterns skip such folders. Pick the schema in the status bar's schema widget; the choice is kept in the project settings.

## Relationship to upstream

This is derived from [l0ng-ai/openidea](https://github.com/l0ng-ai/openidea) at commit 304674d0f. It is not affiliated with or endorsed by the OpenIDEA authors. The original Tauri/WebView app and its web frontend were removed from this tree; the native GPUI app is the only app; some backend crates carry changes; `git log 304674d0f..` lists every change on top of upstream. Please report problems with this fork in this repository's issues, not upstream. If a bug is in a backend crate that upstream also ships, say so and I will check it against upstream.

## License and credits

Apache-2.0, see [LICENSE](LICENSE). [NOTICE](NOTICE) is kept and extended. Third-party assets (icons, fonts, grammars) are listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).

Vendored in `vendor/`:

- `vendor/gpui-pre`: GPUI (`gpui-pre` 0.3.15 from crates.io, library name `gpui`), the GPU UI framework from Zed, Apache-2.0.
- `vendor/gpui-base` and `vendor/gpui-component`: version 0.12.0 of the [gpui-component](https://github.com/longbridge/gpui-component) crates by Longbridge, Apache-2.0.

Each folder keeps its `LICENSE-APACHE` and an `OPENIDEA.md` with origin and changes; local patches are listed in `vendor/README.md`. OpenIDEA is by its contributors; the IntelliJ icons and test data belong to JetBrains s.r.o. (Apache-2.0), see NOTICE. IntelliJ IDEA is a trademark of JetBrains s.r.o.; this project is not affiliated with it.
