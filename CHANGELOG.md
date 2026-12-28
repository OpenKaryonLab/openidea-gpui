# Changelog

Each release's section here becomes its notes on the GitHub Releases page (`.github/workflows/release.yml` takes the section whose heading names the tag's version). Versions are those of `crates/ide-gpui/Cargo.toml`.

## [Unreleased]

### Languages

- Context actions that work without a language server: numbers, JSON objects, tags and attributes, Markdown lists and tables, CSS colours and shorthands, `.properties`, Python, PHP, Go, Ruby, shell and `Cargo.toml`. More of them for JavaScript and TypeScript.
- Postfix templates for Java, Go, C# and C/C++; the built-in ones can be edited. Surround With for PHP, Ruby and Swift, live templates for Django.
- Java: Move for classes, members and methods, Generate Javadoc, a JShell Console with the project's classpath, Cucumber steps linked to their definitions, SQL in `@NativeQuery` and `@NamedQuery` highlighted. A changed constant recompiles only the classes that use it.
- Maven, Gradle and sbt: linked sbt projects, an sbt tool window with projects, tasks and dependencies, `sbt Task` configurations, a fix for duplicate Maven dependencies, version catalog aliases in `findLibrary`.
- Android: a build variant chooser, the SDK in Settings, Logcat filters by age, crashes and stack traces.
- Android: previews of XML layouts and Compose functions, phones and emulators in the run device chooser, local unit tests, and build errors of resources, manifests, KSP and R8 in Problems.
- Dockerfile, PowerShell, R and Perl files are highlighted without a language server, and so are `go.mod`, AsciiDoc, Gherkin and Protocol Buffers text.
- .NET and Unity: a Solution pane, Add New Project, unused types greyed out, Unity tests and the Unity Console.
- Python: choose the file, class and framework in Create Test, requirements files read the way pip does, richer Quick Documentation. Go: Change Signature reorders and removes parameters, Go Playground, reads and writes in Find Usages, HTML in Go templates. PHP: generate constructors, accessors and magic methods.
- C and C++: configure, build and run CMake projects in a Docker container; Generate handles arrays, move-only fields and operators.
- XML: generate a DTD, and go to the class from the Java names in logging, JPA, Hibernate, JSF, Struts and TestNG files.
- GitHub workflows: jobs, contexts and functions, and Go to Definition on an action. GitLab CI jobs and stages, Makefile targets, problems in `.editorconfig`, quick fixes for JSON Schema.

### Editor

- Smart keys for attribute quotes, JSON commas, YAML lists, `${` in strings, Javadoc tags and Markdown tables. Pasting keeps YAML nesting and escapes text in JavaScript strings.
- Rename both tags of a pair, Export to HTML, Check RegExp, Find Usages in File, Bold, Italic and Code in Markdown.
- CamelHumps caret movement, Move Element Left/Right, Fill Paragraph, Unwrap/Remove, Complete Current Statement and Expression Type Info.
- Go to Declaration follows links and URLs, and finds declarations without a language server. A `language=` comment highlights the string below it in another language.
- Markdown: run code blocks and command lines from the gutter, Create Link, export to HTML.
- Inspection profiles can be copied, filtered, imported and exported.
- Custom file types with keywords and comments. A background image for one project.
- Vim mode in the commit message, more of `.ideavimrc`, and the input method is off outside Insert.
- Notebooks: split and merge cells, run the cells above or below.
- CSV and TSV files over 512 MB open read-only, page by page.

### Search and project

- Find in Files names the function of each result and can change case in a regex replacement with `\u`, `\l`, `\U`, `\L` and `\E`. Search Everywhere calculates and opens `file#L42`.
- Reformat File asks for the scope, imports and rearranging. Flatten Packages lists packages by their full name. The Bookmarks window lists breakpoints too.
- The symbol index takes less memory and loads faster.

### Git and version control

- Git Log filters by several branches. A single change can be committed from the gutter. Worktrees have a context menu, and Stash can group files by folder.
- Diff: Find in the left side, and one menu for whitespace, highlighting, soft wrap and scrolling.
- GitHub Issues: more filters and sorting. Subversion: incoming changes, working copies and a repository browser.

### Run, debug and test

- Set Next Statement, inline watches, Pin to Top in Variables, merged identical threads in a thread dump, Go core dumps.
- Import Tests from File, Show Diff for failed assertions, and gutter runs for Minitest, testify, Vitest 5, Terraform and OpenTofu.
- Coverage for Deno, Java, Spring and Go programs, an HTML report, and aggregated JaCoCo reports.

### Remote development

- Open a folder in WSL, or on an x86_64 Windows machine over SSH (#83).
- The IDE offers to rebuild a dev container when its configuration changes.

### HTTP client and databases

- Requests: completion and highlighting in `.http` files, cookies kept between requests, timeout and redirect tags, Go to the endpoint of a URL, and Move to another request file.
- Endpoints lists the routes of Django, Go (net/http, Gin, Chi, Gorilla mux) and Micronaut, and reads Laravel and Symfony routes the way the frameworks do.
- Database: add, duplicate and paste rows, copy rows as SQL INSERT, and Stop ends the running statement.
- Services: pull an image, Exec, Scale and Create Container.

### AI agents and plugins

- Agent Settings has a Providers tab. A conversation can be exported as Markdown, and Claude Code's suggested next prompt is accepted with Tab.
- Plugin API 1.24 to 1.26: plugins can provide the merge editor, open links of their hosts, add gutter buttons and labels, and extend the menus of commits, changed files, Maven and Gradle.
- Plugin pages show screenshots, and the marketplace sorts by downloads, name or date. The IDE asks before a plugin runs a tool that was installed after you allowed the plugin.

### Changed

- Enter in the "Other" answer to an agent starts a new line; Ctrl+Enter (Cmd+Enter on macOS) sends it.
- Coverage follows the file in the editor. Child debug sessions are grouped under their parent.

### Fixed

- The completion list opens when a plugin finishes loading while you type.
- Enter runs the chosen item of the Alt+Enter list in Python, YAML and JSON.
- Breakpoints and bookmarks keep their place when a file is reloaded. Resume waits until the debugger has the changed breakpoints.
- Autosave stays off after Keep My Version until you save the file yourself.
- A notebook cell no longer fails now and then with "Connection reset by peer" while the kernel starts.
- Accepting a side of a conflict records only the resolved files. A commit across repositories that stops midway says what was committed.
- Fields, buttons and dialogs have their proper colours in the light themes. Tooltips and menus show the shortcuts of your platform.
- External Libraries lists dependencies from imported BOMs and leaves out excluded folders.
- Git Log keeps commit messages readable in a small window. The debugger's toolbar and Logcat's buttons stay in reach there too.
- Coverage and the profiler use the project's Python interpreter.
- A file or test you open, or `@` you type to an agent, while the project is still being scanned waits for the file.
- Java to Kotlin always says what it could not convert.
- The gutter Run menu works from the keyboard, and Show Diff compares the full values of a failed pytest assertion.
- The refactoring cards and Local History work from the keyboard, and a refactoring that does nothing says why.
- C# solutions with many projects no longer flood the language server with requests.
- A restricted project cannot reach folders outside it. Keyboard shortcuts are no longer read from project settings.
- A failed reinstall of a tool keeps the version that was installed.
- QuickJS, which runs HTTP client scripts and Check RegExp, is updated for RUSTSEC-2026-0709.

## [0.3.0] - 2026-12-23

PHP, .NET and Unity support, remote development in a full window, the Agent window rebuilt around conversations, plugins that can extend most of the IDE, and a Russian interface.

### Languages

- .NET: run, watch, debug and test C#, F# and Visual Basic projects, a Unit Tests window, coverage, profiling, publishing, EF Core migrations, user secrets, T4 templates, CSharpier and `dotnet format`, schema completion for `launchSettings.json`; .NET assemblies open as decompiled C# or IL.
- Unity: attach to and control the Unity Editor, ShaderLab and HLSL completion, USS and UXML, assembly definitions, YAML assets and warnings about missing `.meta` files.
- PHP: PHPUnit and Pest with coverage, PHPStan, PHP-CS-Fixer and Laravel Pint, also with the interpreter of a container; Blade and Twig.
- New languages: Odin, WGSL, Assembly, ArkTS, Gleam, CFML, Protocol Buffers text format, ShaderLab and HLSL. Tree-sitter grammars for Scala and F#. Optional JSP server; shuck and markdown-oxide as fallback servers.
- Java: Maven tool window with profiles, lifecycle, plugins and dependencies; Method Hierarchy; navigation to packages, property keys, Spring XML and `web.xml`; SQL colours in MyBatis annotations; javac heap size and arguments in Settings.
- Gradle and sbt: tasks of the whole build, builds linked in IntelliJ IDEA, version catalog hover, Isolated Projects; Build Project and test results for sbt.
- Python: Change Signature with a project-wide preview, move symbols to another module, module to package and back, Pydantic field validators, `requirements.txt` from the imports, install the package of an unresolved import, memray and yappi.
- Rust: a console on evcxr, paste JSON as serde structs, run a standalone file with rustc, create a member crate, publishing order of a workspace.
- Go: check the project with `go vet`, structs from JSON, debugging on SSH, Docker and Compose targets, add a module from a dialog, inlay hint categories, inputs of gopls refactorings asked in the editor.
- TypeScript and JavaScript: an npm Scripts window, version mismatch explanations, JSX tags that close and rename together, Rearrange Code, Move to File, suites and tests in Structure. Svelte components are known to TypeScript.
- Ruby: Go to Test, Create Test, and new gems and apps on the chosen Ruby.
- Flutter: devices, hot reload, the widget inspector and one configuration on several devices.

### Editor

- Notebooks: run cells from the keyboard, see how long each took, with completion, hover, diagnostics and definitions in Python cells.
- Vim: window commands, `:split`, `:vsplit`, `:only`, `:close` and IntelliJ action ids.
- Colour schemes for single languages, theme plugins that colour the editor, background images and project colours.
- CSV and TSV files as a grid, named macros, Reformat only changed text, custom postfix templates, Override File Type.
- Extend Selection by statement groups, Inheritors in Code Vision, colours of CSS and Tailwind classes, occurrences of the selection on the scrollbar.
- Structural search, and Show Diff for duplicates.

### Git and version control

- Commit window: a staging area with drag and drop, reformatting, and messages written by the coding agent.
- Git Log: branch colours, containing branches, comparing branches, Compare with Branch or Revision.
- Diff: word highlights, zoom, a file counter, Local History for a selection; Compare Directories also reads archives.
- Merge: Java import conflicts are resolved automatically.
- GitHub Issues, with a branch from an issue. Changelists, confirmations and issue links have their settings.
- Subversion: a menu of its own and checkout from Get from Version Control.
- SSH, Git and Subversion ask for passwords in a dialog, and SSH key passphrases can be remembered.

### Remote development

- Open a folder on another machine over SSH, or a project in its dev container, in a full IDE window. The connection comes back after a drop and unsaved text is kept.
- Ports lists what programs on the remote machine listen on and forwards it.
- Closing a remote window asks whether to keep its backend running.
- Remote Host browses SSH hosts as well as deployment servers, groups servers, and compares and syncs files.

### AI agents

- Conversations show edit previews, a summary of what each turn changed, plans, background tasks and notices; the changed files are listed above the composer.
- Agent Setup installs and updates agent CLIs, also on remote hosts. New built-in agents: Google Antigravity, Jcode and CodeBuddy Code.
- Fork a running task, import earlier sessions, run attempts in separate worktrees, and drop files, pictures and PDFs into the composer.
- Automations have a group of their own and can set effort and context window. Commands can be blocked per project.
- MCP: find implementations, type hierarchy, test run points, Git Log filters and permissions for single tools.
- While an agent tab is in front, agents can read the last editor selection.

### Plugins

- Plugins can add tool windows, settings pages, run configuration types, editor decorations, hover cards, panes in the Project view, Git branch commands, database menus, clone sources and rename providers.
- Linked plugins reload when their files change.

### Tools

- Database: columns in the tree, table sizes, WHERE and ORDER BY in tables, diagrams of foreign keys, table colours, a Record, Value and Aggregates panel, column lists for `SELECT *`, SQL scripts on several data sources, Windows sign-in for SQL Server.
- HTTP client: pre-request and response scripts, `import` and `run`, Copy as cURL and JSON checks. An Endpoints window lists the project's HTTP endpoints.
- Docker: container terminals, Push Image, live charts, and CPU and memory limits of dev containers.
- Run and debug: a Run Targets page, import of JetBrains run configurations, environment files, exception filters before the first session, marked objects, heap and thread inspection, Java Flight Recorder.
- Android and Xcode: Android debugging on the active device and Xcode test schemes.
- Terminal: inline images, detachable panels, and new tabs that find the project's SDKs.

### Workbench and settings

- The main menu, settings, dialogs and tool windows are available in Russian.
- Linux and Windows: Ctrl shortcuts for the actions that needed Super, and keymaps of other editors.
- Switch between project windows, hide or maximize tool windows, Quick Lists, context menus that filter as you type, and contexts restored with the branch.
- Find in Files: scopes, recent masks, import filter and export.
- Settings import from JetBrains IDEs and sync through WebDAV or a folder of a repository.

### Changed

- The Build tool window opens only when a build has errors.
- The preview tab is off by default.
- Trusted projects use their own TypeScript.

### Performance

- Faster indexing, file watching, search, Git status, blame, Git Log refresh and terminal output, with less memory.
- Java modules compile in parallel.
- Language servers of front-end projects use less memory.

### Fixed

- Git: case-only renames, decomposed file names on macOS, commit message encodings, partial clones, LFS images, and nested or symlinked repositories.
- Files: saving keeps links, permissions and extended attributes; copy, paste and undo no longer lose or alter files.
- Settings: an invalid value is dropped with a warning instead of the whole file.
- A debugger stop in a background tab is no longer hidden behind a tool window.
- The Gradle and Maven windows no longer stay empty after a project is trusted.
- Open in New Window opens only the chosen file, not the other window's tabs.
- Agent View Options changed in quick succession keep the last choice.
- The usages list stays open when a replace finishes, tabs of files missing from a replaced folder close, and the merge resolver no longer shows an error in place of a conflict.
- A background event that arrives while the app quits no longer crashes it.
- Agents: imported sessions open with their history, and a hanging version check no longer stops the agents from loading.
- Agents: the settings list of an agent no longer stays marked as refreshing when its answer arrives late.
- Agents: a rollback never writes through a symlink.
- Database: scripts are split correctly around literals and routine bodies, a console keeps its transaction and temporary tables, and Stop cancels at once.
- .NET: the Unit Tests window lists the tests of a project that was just trusted.
- Remote Host shows an SSH configuration as soon as it is added.
- Database: a data source added while the list is still being read no longer disappears from it.
- Database, Windows: a data source is saved also while its file is being read.
- Plugins: a question asked from a plugin's settings page appears above Settings.
- Notebooks: a long output no longer stops the kernel, and a notebook changed on disk is reloaded.
- Switching the GitHub account of a project twice in a row keeps the last choice.
- Security: plugins run on wasmtime 51.0.2, with the fixes of RUSTSEC-2026-0633 to 0648.
- Files the IDE compiles and scripts it writes are in a temporary folder only the current user can open; downloaded tools need HTTPS and a checksum.
- Windows: Stop sends Ctrl+C before ending a console program, a cancelled Git command also ends what its hooks started, and Open in Associated Application works.

## [0.2.0] - 2026-12-08

Language support, Git and GitLab, Settings, mobile and C/C++ tooling for the native app. This release also removes the old Tauri app and web frontend from the repository.

### Languages

- Rust and Cargo: Rust expressions under lldb-dap, rebuild over a running debuggee, a Cargo run form, nextest, doctests and benches (#186).
- Go: test and benchmark gutter, go.mod actions, Delve goroutines, remote and core-dump debugging, gopls assists (#203).
- Kotlin and Gradle: Gradle tool window, dependency analyzer, build script assists, Go to Test, Kotest, Kotlin Multiplatform and exception breakpoints (#204).
- Python: interpreter in the status bar, runs and tests, debugpy, environments, packages, console, plots, intentions and New Python Project (#205).
- TypeScript: TSX, code intelligence through vtsls, `tsc` project errors and running `.ts` files (#208).
- YAML: schemas, navigation, Structure, Helm and a schema widget (#210).
- Ruby: code intelligence, tests, debugging, Bundler, Rails navigation and the IRB console (#312).
- Swift packages: sourcekit-lsp, gutter runs and test tree, debugging, build, dependencies, SwiftLint and coverage (#313).

### Git and GitLab

- Git and GitHub: remotes, tags, annotate, accounts, clone, share, worktrees, patches, rebase plan, submodules, directory and image diff, Actions and pull requests (#131).
- GitLab: accounts, clone, share, merge requests, pipelines, references and snippets (#209).

### Settings

- A Settings window (Cmd+, / Ctrl+Alt+S) with a page tree, search, Global and This project scopes, and Reset, Cancel, Apply and OK (#207).

### Workbench

- New themes (Solarized Light and Dark, High Contrast, red-green vision adjustment), rainbow brackets, memory indicator, background image, view modes, toolbar dialog and Vim support (#211).
- Rerun while a configuration is starting, single instance per data directory, recovered files that are gone from disk, Problems and double Shift (#206).

### Integrations

- Project trust, What's New, Run Anything, scratch files, HTTP client, database, Docker, MCP, templates, deployment, notebooks and plugins (#202).

### AI agents

- The Agent window gains a conversation view and a task list (#311).
- Automations and session schedules in the Agent window (#351).

### Mobile

- Logcat tool window, Android emulators, run and debug on a device, and the iOS Simulator log (#315).

### C and C++

- CMake, Make and Meson projects, clangd, tests, debugging and memory checks (#356).

### Fixes

- Go, YAML, TypeScript, Python, Kotlin and Gradle: fixed crashes on non-ASCII text, wrong targets for dependency updates, Go to Test, golangci-lint and pprof, run and debug configurations with program arguments and working directories, the Python console, intentions and packages, ktlint, inspections and the thread dump (#338, #339, #340, #341, #352, #353, #354, #355).
- Rust: Debug from the Cargo window and gutter, Cargo window reload, completion sources, debugging nextest and toolchain test configs, the stop-running-binary prompt, RUST_BACKTRACE, debugger views per session, native watchpoints, JVM attach and late auto-imports (#366, #373, #375).
- Git, GitHub and GitLab: Share, remotes, push, directory compare, image diff, pull requests, Create and Apply Patch, rebase plan, rebase and merge abort, Apply Suggestion, accounts and merge request titles (#362, #365, #367).
- Settings and Workbench: settings sync, project scope, keymap, list fields, editor font size, Vim engine, Presentation mode, toolbar dialog and dialogs in Zen modes (#359, #363).
- Integrations: database, MCP and trust dialogs, deployment secrets, plugin consent, workspace, notebooks, Run Anything and Remote Host (#357, #358).
- Single instance, recovered files, Save As, encodings and macOS signing entitlements (#364).
- Swift: with Swift 6.3 and later, Build no longer lists the build tool's "failed with a nonzero exit code" and "Build failed" lines as errors of their own next to the compiler's errors.

### Removed

- The old Tauri desktop app, its web frontend and the crates only it used. The native GPUI app is the only app this repository ships (#377).

### Build and release

- Releases are built by GitHub Actions instead of on a local machine: the macOS arm64 DMG as before, and a Linux x86_64 tarball (binary, desktop entry, icon and an `install.sh` for `~/.local`), each with a `.sha256` file (#314).
- The app builds on Linux. On Linux it keeps its settings in `~/.config/io.github.pecnikas.openidea-gpui` and its data in `~/.local/share/io.github.pecnikas.openidea-gpui` (or under `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME`), and its windows carry the app id `io.github.pecnikas.openidea-gpui`, so desktops match them to the desktop entry. The Linux build is compiled and its tests run in CI; it has not been tried on a Linux desktop yet (#314).
- CI moves to `macos-15`, runs the Subversion and remaining workspace tests, and a release reuses an existing draft (#317).
- GitHub Actions dependencies updated (#316).

## [0.1.1] - 2026-12-07

Small follow-up to 0.1.0.

### Changed

- The app now names itself OpenIDEA GPUI on the welcome screen, in window titles and in the macOS app menu.
- New app identity `io.github.pecnikas.openidea-gpui` (bundle id and settings folder). On the first start, 0.1.1 moves the 0.1.0 folder `~/Library/Application Support/ai.l0ng.openidea.gpui` to `~/Library/Application Support/io.github.pecnikas.openidea-gpui`, so settings, recent projects, local history and bookmarks carry over. The official OpenIDEA app's folder is never touched.
- Python tools installed into the old folder (ruff, the Python language servers) are reinstalled on demand, because their venvs pointed at the old path.

### Upgrading from 0.1.0

- Quit 0.1.0 before the first start of 0.1.1.
- macOS sees 0.1.1 as a new app: privacy prompts and saved window state start fresh, and the first start reads the login shell PATH once more.

Tested on macOS 27.2.1 (Apple Silicon).

## [0.1.0] - 2026-12-07

First release of OpenIDEA GPUI, an unofficial native front end for OpenIDEA, drawn with GPUI instead of a WebView. It reuses OpenIDEA's Rust backend crates, with some changes for Java, Kotlin and Gradle, so editing, language servers, debugging, git and search come from the official app. This is not a release of the OpenIDEA project.

### Highlights

- Native window, no WebView: GPU-drawn editor, tool windows, popups and dialogs.
- Rust, Go, Kotlin and Java support, including Gradle multi-module projects.
- Side-by-side diff viewer with hunk staging, Commit window with Shelf and Stash, Git Log, inline blame.
- Debugger with breakpoints dialog and session tabs, run configurations, test tree, terminal with splits and find.
- Search Everywhere, Find in Files, Structure, Bookmarks, TODO, Problems.
- Several project windows in one process; unsaved files are recovered after a crash.
- Own settings folder (`~/Library/Application Support/ai.l0ng.openidea.gpui`), so it runs next to the official OpenIDEA without sharing its state.

### Parity with the WebView version

Tracked in a matrix of 171 rows, each one a visible element or behaviour of the WebView app.

- Core rows (134): 128 seen working on screen in the release build.
- All rows (171): 163 done, 8 partial.
- The other 6 core rows are partial: they need a check by hand and have not had one yet: multiple carets with held modifiers (Alt+Shift+click, rectangular selection by mouse), tab-list type-ahead, mouse buttons 4/5 and swipe for Back/Forward, double Shift, speed search in the tree, GitHub checks in Git Log.

### Known limits

- Tested on macOS 27.2.1 (Apple Silicon) only.
- Not notarized, ad-hoc signed.
- Rust debugging through lldb-dap uses C syntax for conditions and expressions.
- Run on a running configuration opens a second tab.
- No settings window, plugins, databases, Docker, notebooks or remote development in this version.
- Refactorings beyond rename and Local History are included but were outside the parity matrix and are not checked on screen.

### Credits

Based on OpenIDEA by l0ng-ai (Apache-2.0), built on GPUI from Zed and gpui-component by Longbridge (both Apache-2.0). Not affiliated with or endorsed by the OpenIDEA authors. See NOTICE and THIRD_PARTY_LICENSES.md.

[Unreleased]: https://github.com/Pecnikas/openidea-gpui/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.3.0
[0.2.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.2.0
[0.1.1]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.1
[0.1.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.0
