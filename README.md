# KaryoForge

KaryoForge is a local-first IDE for software development and data analysis
from [OpenKaryon](https://github.com/OpenKaryon). It is written in Rust and
uses GPUI for its desktop interface.

KaryoForge is based on [OpenIDEA GPUI by Pecnikas](https://github.com/Pecnikas/openidea-gpui),
which is itself based on [OpenIDEA](https://github.com/l0ng-ai/openidea).
We maintain KaryoForge independently and bring in selected changes from both
upstream projects.

The earlier edition built on IntelliJ IDEA Community is archived in
[karyoforge-legacy](https://github.com/OpenKaryon/karyoforge-legacy).

## Available in this repository

You can edit and debug code, run tests, review Git changes, work with Jupyter
notebooks and query databases in the same project. Language support depends
on the interpreters, toolchains and language servers available on your system.

KaryoForge adds a lightweight Python analysis profile that prefers `ty`,
an importer for JetBrains run configurations and Linux rendering optimizations
that reuse previously drawn text when scrolling. The importer lets you review
each configuration before saving it. It does not import the entire project model.

The desktop profile is `org.openkaryon.karyoforge-gpui`. User settings and
caches are separate from OpenIDEA. Both applications use the same
`.openidea/` directory inside a project.

- [Desktop settings, data locations and known limits](crates/ide-gpui/README.md)
- [Editing and navigation](docs/en/guide/editor.mdx)
- [Code completion and language servers](docs/en/guide/code-intelligence.mdx)
- [Python development](docs/en/languages/python.mdx)
- [Python environments and JetBrains run configuration import](packaging/karyoforge/README.md#python-and-project-migration)
- [Jupyter notebooks](docs/en/guide/notebook.mdx)
- [Databases and SQL](docs/en/guide/database.mdx)
- [Run configurations](docs/en/guide/run.mdx), [debugging](docs/en/guide/debugging.mdx) and [testing](docs/en/guide/testing.mdx)
- [Version control](docs/en/guide/vcs.mdx)
- [Remote development over SSH](docs/en/guide/remote/ssh.mdx)
- [Plugins](plugins/README.md) and [themes](plugins/themes.md)
- [Linux packaging and software rendering](packaging/karyoforge/README.md)
- [Contribution guidelines](CONTRIBUTING.md)

## Local commands

Install the Rust toolchain pinned in [mise.toml](mise.toml) and the
[build dependencies for your platform](docs/en/contribute/setup.mdx).

```sh
git clone https://github.com/OpenKaryon/karyoforge.git
cd karyoforge
cargo run --locked --release -p ide-gpui --bin openidea-gpui
```

The Cargo binary retains the upstream name `openidea-gpui`. The
[KaryoForge Linux build](packaging/karyoforge/README.md#build-a-release-with-docker-on-x86-64-linux)
applies additional rendering patches and packages the desktop launcher as
`karyoforge`. Run `./install.sh` from the extracted directory for a desktop entry
and a compatibility alias named `karyoforge-gpui`. The private application
directory also contains `openidea-server`. See [packages](packaging/README.md)
and [KaryoForge releases](https://github.com/OpenKaryon/karyoforge/releases). For local builds and tests with
limited disk space, see [build storage limits](packaging/karyoforge/README.md#bounded-local-linux-builds).

For Python projects, select an interpreter in **Settings → Python**. Install
`ipykernel` in that environment to run notebook cells and `debugpy` to debug
Python code.

KaryoForge uses the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE) and
[third-party licenses](THIRD_PARTY_LICENSES.md) for attribution.
