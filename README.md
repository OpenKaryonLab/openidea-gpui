<div align="center">
  <img src="packaging/macos/AppIcon.png" alt="" width="112">
  <h1>OpenIDEA GPUI</h1>
  <p><b>A native IDE that works like IntelliJ IDEA, written in Rust and drawn on the GPU.</b></p>
  <p>
    <a href="https://github.com/Pecnikas/openidea-gpui/releases/latest"><img src="https://img.shields.io/github/v/release/Pecnikas/openidea-gpui" alt="Latest release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/Pecnikas/openidea-gpui" alt="Apache-2.0"></a>
  </p>
  <p><a href="#install">Install</a> · <a href="#features">Features</a> · <a href="#build-from-source">Build</a> · <a href="CONTRIBUTING.md">Contribute</a> · <a href="CHANGELOG.md">Changelog</a></p>
</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/screenshot-dark.png">
  <img src=".github/screenshot.png" alt="A Rust project open in OpenIDEA GPUI, with inlay hints, quick documentation and program output">
</picture>

## In numbers

| | |
| --- | --- |
| **0.2 s** | to open a project window |
| **344 MB** | of memory with a 4,700-file project open |
| **216 MB** | Linux download, app and remote server, no JVM or browser engine |
| **111** | languages and file formats |
| **89** | language servers and **15** debug adapters, preconfigured |
| **12,500+** | automated tests |

<sub>Speed and memory: version 0.3.0 on Linux, 4 vCPU at 2.1 GHz, software rendering, median of 5 warm starts, language servers not counted.</sub>

## Features

- **Editor**: completion, inlay hints, quick fixes, refactorings, multiple carets, live templates, Vim mode
- **Navigation**: Search Everywhere, Find in Files, usages, structure, call and type hierarchy
- **Run and debug**: gutter icons, run configurations, test tree, breakpoints with conditions, coverage, profiler
- **Git**: commit by hunk, log, branches, interactive rebase, three-way merge, shelf, blame, GitHub and GitLab reviews
- **Built-in tools**: terminal, database client, HTTP client, Docker, notebooks, SSH deployment
- **AI agents**: coding agents with approvals and reviewable diffs, plus an MCP server that lets them use the IDE
- **Yours to shape**: light and dark themes, a configurable keymap, WebAssembly plugins

**Languages with run, test and debug support:** Rust, Go, Java, Kotlin, Python, TypeScript, JavaScript, C, C++, Swift and Ruby.

## Install

Download the latest build from [Releases](https://github.com/Pecnikas/openidea-gpui/releases/latest).

**macOS** (Apple silicon): open the `.dmg` and drag the app to Applications. On the first launch, allow it in **System Settings → Privacy & Security → Open Anyway**.

**Linux** (x86_64, glibc 2.35+, Vulkan):

```sh
tar xzf OpenIDEA-GPUI-*-linux-x86_64.tar.gz
cd openidea-gpui-*/ && ./install.sh
```

## Build from source

You need Rust 1.100 and, on macOS, the Xcode command line tools. Linux packages are listed in [packaging](packaging/README.md).

```sh
git clone https://github.com/Pecnikas/openidea-gpui
cd openidea-gpui
cargo run --release -p ide-gpui
```

## Documentation

- [App reference](crates/ide-gpui/README.md): data folders, environment variables, command line
- [Plugins](plugins/README.md) and [themes](plugins/themes.md)
- [Packages and releases](packaging/README.md)
- [Contributing](CONTRIBUTING.md)

## License

[Apache 2.0](LICENSE). A fork of [OpenIDEA](https://github.com/l0ng-ai/openidea), built with [GPUI](https://www.gpui.rs) and [gpui-component](https://github.com/longbridge/gpui-component). Independent of the OpenIDEA project and of JetBrains; see [NOTICE](NOTICE) and [third-party licenses](THIRD_PARTY_LICENSES.md).
