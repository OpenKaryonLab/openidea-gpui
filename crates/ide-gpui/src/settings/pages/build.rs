//! Build, Execution, Deployment (web: `pages/execution.tsx`, `pages/toolchains.tsx`): SDKs,
//! Compiler, Console, Debugger (Data Views, Stepping) and Run/Debug. The debugger options are read when a
//! session starts, the console ones when a console opens.

use super::{
    sdk_picker,
    toolchain_download::{Manager, option},
};
use crate::settings::{Opt, PageSpec, Section, groups};
use ide_sdk::SdkKind;

const BUILD_WINDOW_WHEN: &[(&str, &str)] = &[("always", "Always"), ("onError", "Only on errors"), ("never", "Never")];

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("build.sdks", groups::BUILD, "SDKs")
            .order(0)
            .keywords(&[
                "jdk",
                "toolchain",
                "go sdk",
                "rust toolchain",
                "add jdk",
                "download jdk",
                "download go",
                "download rust",
                "platform settings",
            ])
            .section(Section::new(
                "JDKs",
                vec![
                    Opt::list("languages.java.addedJdks", "JDKs added from disk")
                        .hint("Comma-separated JDK homes for all projects. Apply, then select the JDK in the picker."),
                    sdk_picker("Detected JDKs", SdkKind::Jdk, "languages.java.jdk", "Auto (per module)"),
                    super::jdk_download(),
                ],
            ))
            .section(Section::new(
                "Toolchains",
                vec![
                    sdk_picker("Go SDK", SdkKind::Go, "languages.go.goroot", "Default (go on PATH)"),
                    option(Manager::Go),
                    sdk_picker("Rust toolchain", SdkKind::Rust, "languages.rust.toolchain", "Default (rustup / PATH)"),
                    option(Manager::Rustup),
                ],
            )),
        PageSpec::new("build.compiler", groups::BUILD, "Compiler")
            .order(24)
            .project_scope()
            .keywords(&["build tool window", "open build tool window", "focus build tool window", "before launch"])
            .section(Section::plain(vec![
                Opt::select("build.openToolWindow", "Open Build tool window", BUILD_WINDOW_WHEN)
                    .hint("Explicit builds. Run/Debug before-launch builds stay hidden until they fail."),
                Opt::select("build.focusToolWindow", "Focus Build tool window", BUILD_WINDOW_WHEN)
                    .hint("When Build opens, whether it takes keyboard focus from the editor."),
            ])),
        PageSpec::new("build.console", groups::BUILD, "Console")
            .order(30)
            .keywords(&["output", "encoding", "soft wrap", "console wrap"])
            .section(Section::plain(vec![
                Opt::toggle("console.softWrap", "Use soft wraps in console")
                    .hint("Run and Debug consoles opened from now on start wrapped."),
                Opt::text("console.encoding", "Default encoding").hint("Of the output of run processes; empty: UTF-8."),
            ])),
        PageSpec::new("build.debugger", groups::BUILD, "Debugger")
            .order(40)
            .keywords(&[
                "gdb",
                "lldb",
                "native debugger",
                "step into",
                "step filters",
                "data views",
                "inline values",
                "breakpoints",
                "hotswap",
                "reload classes",
            ])
            .section(Section::new(
                "Breakpoints",
                vec![
                    Opt::toggle("debugger.showOnBreakpoint", "Show debug window on breakpoint"),
                    Opt::toggle("debugger.variablesOnBreakpoint", "Show Threads & Variables on breakpoint")
                        .hint("A stop switches the Debug window to its Threads & Variables tab."),
                    Opt::toggle("debugger.focusAppOnBreakpoint", "Focus application on breakpoint")
                        .hint("A stop brings the IDE in front of the other applications."),
                    Opt::toggle("debugger.hideOnTermination", "Hide debug window on process termination")
                        .hint("When the last debug session ends."),
                ],
            ))
            .section(Section::new(
                "Data Views",
                vec![
                    Opt::toggle("debugger.inlineValues", "Show values inline")
                        .hint("The values of the locals after the lines of the suspended frame."),
                    Opt::toggle("debugger.sortValues", "Sort values alphabetically")
                        .hint("Variables expanded from now on; array elements keep their index order."),
                    Opt::toggle("debugger.valueTooltip", "Show value tooltip")
                        .hint("Hovering a name while suspended shows its value."),
                ],
            ))
            .section(Section::new(
                "Stepping",
                vec![
                    Opt::toggle("debugger.skipLibraryCode", "Do not step into library scripts")
                        .hint("Python (Just My Code) and JavaScript (Node internals and node_modules)."),
                    Opt::toggle("debugger.stepping.skipClassesEnabled", "Do not step into the classes"),
                    Opt::list("debugger.stepping.skipClasses", "Classes").hint(
                        "Comma-separated patterns, e.g. java.*, org.junit.*; $JDK and $Libraries for all of them.",
                    ),
                    Opt::toggle("debugger.stepping.skipSynthetics", "Skip synthetic methods"),
                    Opt::toggle("debugger.stepping.skipConstructors", "Skip constructors"),
                    Opt::toggle("debugger.stepping.skipStaticInitializers", "Skip static initializers"),
                ],
            ))
            .section(Section::new(
                "Built-in Server",
                vec![
                    Opt::toggle("debugger.builtInServer", "Open files from links to this computer").hint(
                        "http://localhost:63342/api/file/<path>:<line> opens the file in its project; a web page asks first.",
                    ),
                    Opt::int("debugger.builtInServerPort", "Port", 1024, 65_535)
                        .hint("The next free port when it is taken."),
                ],
            ))
            .section(Section::new(
                "HotSwap",
                vec![
                    Opt::select(
                        "debugger.hotSwapAfterCompile",
                        "Reload classes after compilation",
                        &[("ask", "Ask"), ("always", "Always"), ("never", "Never")],
                    )
                    .hint("After Build Project, into Java debug sessions that can reload classes."),
                ],
            ))
            .section(Section::new(
                "Python",
                vec![
                    Opt::toggle(
                        "debugger.python.attachSubprocess",
                        "Attach to subprocess automatically while debugging",
                    ),
                    Opt::toggle("debugger.python.gevent", "Gevent compatible"),
                ],
            ))
            .section(Section::new(
                "C/C++",
                vec![
                    Opt::text("debugger.cpp.gdbExecutable", "GDB executable").hint("Empty: gdb on PATH."),
                    Opt::text("debugger.cpp.lldbDapExecutable", "lldb-dap executable").hint("Empty: lldb-dap on PATH."),
                ],
            )),
        PageSpec::new("build.run", groups::BUILD, "Run/Debug")
            .order(50)
            .keywords(&["terminate", "stop", "run configurations"])
            .section(Section::plain(vec![
                Opt::toggle("run.confirmRerun", "Confirm rerun with process termination")
                    .hint("Rerunning a configuration whose process still runs asks first."),
                Opt::int("run.terminationTimeoutMs", "Termination timeout (ms)", 0, 600_000)
                    .hint("Stop waits this long after asking the process to quit before killing it."),
            ])),
    ]
}
