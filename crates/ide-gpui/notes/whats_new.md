## 0.3.0

### KaryoForge

- A dedicated settings profile and launcher keep KaryoForge separate from OpenIDEA.
- Linux builds reuse editor text and reduce background work during scrolling.
- See Help > About KaryoForge for the build number and project credits.

### Upstream highlights from Pecnikas/openidea-gpui

### More languages, remote windows and a new Agent window

- PHP, .NET and Unity projects, with runs, tests and debugging. New: Odin, WGSL, Assembly, ArkTS, Gleam and CFML.
- Open a folder over SSH or a project in its dev container in a full IDE window.
- Agent conversations show edits, plans and what each turn changed. Agent Setup installs the agents' command-line tools.
- A staging area in the Commit window, branch colours in the Git Log, GitHub Issues.
- Maven tool window, Unit Tests window for .NET, HTTP Endpoints window, npm Scripts window.
- Plugins can add tool windows, settings pages, run configurations and editor decorations.
- The interface is available in Russian (Settings > Language and Region).

## 0.2.0

### More languages and tools

- Python, TypeScript, YAML, Ruby, Swift packages and C/C++ (CMake, Make and Meson), with runs, tests and debugging.
- Deeper Rust, Go, Kotlin and Gradle support: test gutters, build tool windows and more debugger features.
- Git and GitHub: remotes, tags, annotate, worktrees, patches, rebase plans, pull requests. GitLab merge requests, pipelines and snippets.
- A Settings window with search and Global and This project scopes.
- New themes, Vim mode, rainbow brackets, scratch files, the HTTP client, database, Docker and MCP tools.
- Mobile: Logcat, Android emulators and the iOS Simulator log.
- A Linux x86_64 build alongside the original desktop build.

## 0.1.1

### OpenIDEA GPUI has its own name

- The Welcome screen, the window titles and the application menu say OpenIDEA GPUI.
- Settings and data move to their own folder (`io.github.pecnikas.openidea-gpui`). On the first start the folder of 0.1.0 is renamed; the folder of the upstream desktop app is never touched.
- Python tool environments that pointed at the old folder are set up again when needed.

## 0.1.0

### The first standalone build

- A native front end drawn with GPUI for the OpenIDEA backend: editor, project tree, Git, run and debug, terminal and search.
- Rust, Go, Kotlin and Java, including Gradle multi-module projects.
- Several project windows in one process, and recovery of unsaved files after a crash.
