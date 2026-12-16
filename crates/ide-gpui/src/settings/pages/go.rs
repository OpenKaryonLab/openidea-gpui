//! Languages & Frameworks › Go and its Build Tags and Go Modules (web: `LanguagePages.tsx` `GoPage`,
//! `GoModules.tsx`). Writing a `languages.*` key reconfigures the project's language servers:
//! gopls restarts on the new GOROOT, build tags and environment.

use super::sdk_picker;
use crate::settings::{Opt, PageSpec, Section, groups};
use ide_sdk::SdkKind;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.go", groups::LANGUAGES, "Go")
            .order(40)
            .keywords(&[
                "gopls",
                "goroot",
                "gopath",
                "gofumpt",
                "golang",
                "inlay hints",
                "parameter names",
                "type hints",
            ])
            .project_scope()
            .section(Section::new(
                "GOROOT",
                vec![
                    sdk_picker("Go SDK", SdkKind::Go, "languages.go.goroot", "Default (go on PATH)"),
                    Opt::text("languages.go.goroot", "GOROOT")
                        .hint("Go SDK used by gopls and the go run / test configurations."),
                ],
            ))
            .section(Section::new(
                "GOPATH",
                vec![Opt::text("languages.go.gopath", "Project GOPATH").hint("Empty: go env GOPATH.")],
            ))
            .section(Section::new(
                "Formatting",
                vec![
                    Opt::toggle("languages.go.gofumpt", "Format with gofumpt")
                        .hint("gopls applies gofumpt's stricter rules on top of gofmt when reformatting."),
                ],
            ))
            .section(Section::new(
                "Inlay Hints",
                vec![
                    Opt::toggle("languages.go.inlayHints.parameterNames", "Parameter names").hint(
                        "For all hints below: Editor › Inlay Hints still decides whether hints are shown at all, and options given for gopls under Language Servers win over these switches. Here: add(left: 1, right: 2).",
                    ),
                    Opt::toggle("languages.go.inlayHints.assignVariableTypes", "Types of assigned variables")
                        .hint("x := f() shows the type of x."),
                    Opt::toggle("languages.go.inlayHints.rangeVariableTypes", "Types of range variables")
                        .hint("for k, v := range m shows the types of k and v."),
                    Opt::toggle("languages.go.inlayHints.functionTypeParameters", "Inferred type arguments")
                        .hint("Map[int, string](x, f) when the call is written Map(x, f)."),
                    Opt::toggle("languages.go.inlayHints.compositeLiteralFields", "Struct field names")
                        .hint("P{A: 1, B: \"x\"} when the literal is written P{1, \"x\"}."),
                    Opt::toggle("languages.go.inlayHints.compositeLiteralTypes", "Types in composite literals")
                        .hint("The type of an element written without one, as in []P{{1}}."),
                    Opt::toggle("languages.go.inlayHints.constantValues", "Constant values")
                        .hint("const K = 1 << 3 shows = 8."),
                    Opt::toggle("languages.go.inlayHints.ignoredError", "Ignored errors")
                        .hint("os.Remove(name) shows // ignore error when the result is dropped."),
                ],
            )),
        PageSpec::new("languages.go.buildTags", groups::LANGUAGES, "Go › Build Tags")
            .order(41)
            .keywords(&["goos", "goarch", "cgo", "build constraints", "vendoring", "go modules"])
            .project_scope()
            .section(Section::new(
                "Build Tags",
                vec![
                    Opt::select(
                        "languages.go.buildTags.os",
                        "OS",
                        &[
                            ("", "Default"),
                            ("linux", "linux"),
                            ("darwin", "darwin"),
                            ("windows", "windows"),
                            ("freebsd", "freebsd"),
                            ("android", "android"),
                            ("ios", "ios"),
                            ("js", "js"),
                            ("wasip1", "wasip1"),
                        ],
                    ),
                    Opt::select(
                        "languages.go.buildTags.arch",
                        "Arch",
                        &[
                            ("", "Default"),
                            ("amd64", "amd64"),
                            ("arm64", "arm64"),
                            ("386", "386"),
                            ("arm", "arm"),
                            ("riscv64", "riscv64"),
                            ("wasm", "wasm"),
                        ],
                    ),
                    Opt::select(
                        "languages.go.buildTags.cgo",
                        "cgo",
                        &[("", "Default"), ("1", "Enabled"), ("0", "Disabled")],
                    ),
                    Opt::text("languages.go.buildTags.version", "Go version").hint("e.g. go1.22; empty: the SDK's."),
                    Opt::text("languages.go.buildTags.custom", "Custom tags")
                        .hint("Space-separated tags that count as set, e.g. integration debug"),
                    Opt::text("languages.go.buildTags.experiments", "GOEXPERIMENT"),
                ],
            ))
            .section(Section::new(
                "Go Modules",
                vec![
                    Opt::pairs("languages.go.modules.env", "Environment")
                        .hint("Passed to gopls and go commands, e.g. GOFLAGS=-mod=mod; GOPRIVATE=example.com"),
                    Opt::toggle(
                        "languages.go.modules.autoVendor",
                        "Index the vendor directory when the module vendors",
                    ),
                ],
            )),
    ]
}
