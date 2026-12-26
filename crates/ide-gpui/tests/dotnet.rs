//! .NET commands: Publish from the project tree, and `dotnet format` with the installed SDK.

mod common;

use common::{Rig, rig_with, skipped};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext};
use ide_gpui::build::Job;
use ide_gpui::dotnetcmds::{self, Command, DotnetDialog};
use std::path::PathBuf;

const PROJECT: &[u8] = b"<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework></PropertyGroup></Project>";
const PROFILE: &[u8] = b"<Project><PropertyGroup><WebPublishMethod>FileSystem</WebPublishMethod><LastUsedBuildConfiguration>Debug</LastUsedBuildConfiguration><PublishDir>out</PublishDir></PropertyGroup></Project>";

fn run(rig: &mut Rig, command: Command, file: Option<PathBuf>) {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| dotnetcmds::run(w, command, file, window, cx)));
}

fn dialog(rig: &mut Rig) -> Entity<DotnetDialog> {
    let ws = rig.ws.clone();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<DotnetDialog>().is_some()));
    rig.cx.run_until_parked();
    ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<DotnetDialog>()).unwrap()
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
}

fn last_job(rig: &Rig) -> Job {
    rig.ws.read_with(&rig.cx, |w, cx| w.build().read(cx).last_job().clone())
}

#[gpui_kit::test]
fn publishing_from_the_tree_uses_the_profile_or_the_fields(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("App.csproj", PROJECT), ("Properties/PublishProfiles/Folder.pubxml", PROFILE)]);
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("App.csproj");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let t = tree.clone();
    rig.until("the project file", |cx| t.read_with(cx, |t, _| t.visible().iter().any(|n| n == "App.csproj")));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    // Only now: rows that arrive while the window is drawn move the file.
    let rows = tree.read_with(&rig.cx, |t, _| t.visible());
    let index = rows.iter().position(|n| n == "App.csproj").unwrap();
    let row: &'static str = format!("tree-row-{index}").leak();
    let at = rig.cx.debug_bounds(row).unwrap_or_else(|| panic!("no {row}")).center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    let publish = dotnetcmds::COMMANDS.iter().position(|c| *c == Command::Publish).unwrap();
    click(&mut rig, format!("tree-menu-{}", ide_gpui::tree::cmd::DOTNET + publish).leak());

    let shown = dialog(&mut rig);
    let job = |rig: &Rig, d: &Entity<DotnetDialog>| d.read_with(&rig.cx, |d, cx| d.job(cx));
    let publish = |options: &[&str]| Job::DotnetPublish {
        file: file.clone(),
        options: options.iter().map(|o| (*o).to_owned()).collect(),
    };
    assert_eq!(job(&rig, &shown), publish(&["-p:PublishProfile=Folder", "--configuration", "Debug"]));
    rig.cx.update(|_, cx| shown.update(cx, |d, cx| d.choose_profile(None, cx)));
    assert_eq!(job(&rig, &shown), publish(&["--configuration", "Release"]));
    click(&mut rig, "dotnet-ok");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<DotnetDialog>().is_none()), "the dialog closed");
    assert_eq!(last_job(&rig), publish(&["--configuration", "Release"]));
    let build = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    rig.cx.update(|_, cx| build.update(cx, |b, cx| b.stop(cx)));
    rig.until("the build to stop", |cx| build.read_with(cx, |b, _| !b.is_running()));
}

#[gpui_kit::test]
fn dotnet_format_verifies_then_rewrites_the_project(cx: &mut TestAppContext) {
    if std::process::Command::new("dotnet").arg("--version").output().is_err() {
        return skipped("dotnet is not installed");
    }
    let ugly = b"class P\n{\n        static void Main() { }\n}\n";
    let mut rig = rig_with(cx, &[("App.csproj", PROJECT), ("Program.cs", ugly)]);
    rig.trust();
    let source = rig.project().join("Program.cs");
    let build = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    let mut finish = |command| {
        // The only project is taken without asking.
        run(&mut rig, command, None);
        let b = build.clone();
        let verify = command == Command::Verify;
        rig.until("dotnet format", |cx| {
            b.read_with(cx, |b, _| {
                !b.is_running() && matches!(b.last_job(), Job::DotnetFormat { verify: v, .. } if *v == verify)
            })
        });
        build
            .read_with(&rig.cx, |b, _| (b.outcome().unwrap_or_default(), b.messages().iter().any(|m| m.path.is_some())))
    };
    let (outcome, located) = finish(Command::Verify);
    assert!(outcome.contains("error") || outcome.contains("failed"), "{outcome}");
    assert!(located, "the message opens the file");
    assert_eq!(std::fs::read(&source).unwrap(), ugly, "verifying changes nothing");
    let (outcome, _) = finish(Command::Format);
    assert!(!outcome.contains("error") && !outcome.contains("failed"), "{outcome}");
    assert!(std::fs::read_to_string(&source).unwrap().contains("\n    static void Main() { }"));
}

const TICKS: &str = "class P\n{\n    static void Main(string[] args)\n    {\n        var who = args.Length > 0 ? args[0] : \"nobody\";\n        System.Console.WriteLine($\"hello {who} {System.Environment.GetEnvironmentVariable(\"MODE\")}\");\n    }\n}\n";
const SETTINGS: &[u8] = br#"{"profiles":{"Dev":{"commandName":"Project","commandLineArgs":"\"Ada L\"","environmentVariables":{"MODE":"dev"}}}}"#;

/// The detected configuration of the project's Dev launch profile, once the Run tool window lists it.
fn dev_profile(rig: &mut Rig) -> ide_run::RunConfig {
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let r = run.clone();
    let named = |c: &&ide_run::RunConfig| c.name == "App: Dev";
    rig.until("the detected configuration", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| named(&c))));
    run.read_with(&rig.cx, |r, _| r.configs().iter().find(named).unwrap().clone())
}

#[gpui_kit::test]
fn a_detected_project_is_built_then_runs_with_its_launch_profile(cx: &mut TestAppContext) {
    if std::process::Command::new("dotnet").arg("--version").output().is_err() {
        return skipped("dotnet is not installed");
    }
    let files =
        [("App.csproj", PROJECT), ("Program.cs", TICKS.as_bytes()), ("Properties/launchSettings.json", SETTINGS)];
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let config = dev_profile(&mut rig);
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let r = run.clone();
    let text = |r: &ide_gpui::run::Run, cx: &gpui_kit::App| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default();
    rig.until("the program's end", |cx| r.read_with(cx, |r, cx| text(r, cx).contains("Process finished")));
    let text = run.read_with(&rig.cx, |r, cx| text(r, cx));
    assert!(text.contains("hello Ada L dev"), "{text}");
    assert!(matches!(last_job(&rig), Job::DotnetBuild { .. }), "the Build window built it first");
}

#[gpui_kit::test]
fn a_breakpoint_stops_a_detected_project(cx: &mut TestAppContext) {
    let found = |name: &str| {
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
    };
    if !found("dotnet") || !found("netcoredbg") {
        return skipped("needs dotnet and netcoredbg");
    }
    let files =
        [("App.csproj", PROJECT), ("Program.cs", TICKS.as_bytes()), ("Properties/launchSettings.json", SETTINGS)];
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let config = dev_profile(&mut rig);
    let source = dunce::canonicalize(rig.project()).unwrap().join("Program.cs");
    let line = TICKS.lines().position(|l| l.contains("WriteLine")).unwrap() as u32;
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&source, line, cx)));
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && !d.frame_list().is_empty()) || d.message().is_some())
    });
    let (failed, top) = dbg.read_with(&rig.cx, |d, _| {
        (d.message().map(str::to_owned), d.frame_list().first().map(|f| (f.name.clone(), f.line)))
    });
    assert!(failed.is_none(), "{failed:?}");
    let (name, at) = top.unwrap();
    assert!(name.contains("Main") && at == line, "{name} {at}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

/// Typing the third slash above a method inserts Roslyn's stub with the caret in the summary; one undo takes it back, and
/// Enter in the summary keeps the next line documentation.
#[gpui_kit::test]
#[ignore = "needs roslyn-language-server on PATH"]
fn three_slashes_insert_the_documentation_stub(cx: &mut TestAppContext) {
    let source = "public class Shop\n{\n    //\n    public int Add(int a, int b) => a + b;\n}\n";
    let mut rig = rig_with(cx, &[("App.csproj", PROJECT), ("Shop.cs", source.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("Shop.cs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    // Until the server has the file's symbols, it is still loading the project.
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (ready, mut asked) = (std::rc::Rc::new(std::cell::Cell::new(false)), std::time::Instant::now());
    let got = ready.clone();
    rig.until("the server", move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(1) {
            asked = std::time::Instant::now();
            let (file, got) = (file.clone(), got.clone());
            cx.update(|_, cx| {
                let symbols = backend.call(cx, move |host, w| async move {
                    let doc = ide_host::ops::doc::doc_open(&host, &w, file).await?.id;
                    host.project(&w)?.lsp.document_symbols(doc).await
                });
                cx.spawn(async move |_| got.set(symbols.await.is_ok_and(|s| s.is_some_and(|s| !s.is_empty())))).detach()
            });
        }
        ready.get()
    });
    let at = source.find("//").unwrap() + 2;
    let stub = source.replacen(
        "//\n",
        "/// <summary>\n    /// \n    /// </summary>\n    /// <param name=\"a\"></param>\n    /// <param name=\"b\"></param>\n    /// <returns></returns>\n",
        1,
    );
    let text = |s: &gpui_kit::component::input::EditorState| s.text().to_string();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(at..at, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_input("/");
    let (s, want) = (state.clone(), stub.clone());
    rig.until_clocked("the stub", |cx| s.read_with(cx, |s, _| text(s) == want));
    let caret = stub.find("/// \n").unwrap() + 4;
    assert_eq!(state.read_with(&rig.cx, |s, _| s.cursor()), caret);
    rig.cx.simulate_input("Adds");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let now = state.read_with(&rig.cx, |s, _| text(s));
    assert!(now.contains("    /// Adds\n    /// \n    /// </summary>"), "{now}");
}

/// Debugs the test under the gutter icon of an xUnit project: the debugger attaches to the waiting test host, and the
/// results fill the test tree when it goes on.
#[gpui_kit::test]
#[ignore = "needs netcoredbg on PATH and NuGet access"]
fn a_breakpoint_stops_a_test_and_its_result_is_shown(cx: &mut TestAppContext) {
    let project = br#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework><IsPackable>false</IsPackable></PropertyGroup><ItemGroup><PackageReference Include="Microsoft.NET.Test.Sdk" Version="17.14.1" /><PackageReference Include="xunit" Version="2.9.3" /><PackageReference Include="xunit.runner.visualstudio" Version="3.1.4" /></ItemGroup></Project>"#;
    let tests = "using Xunit;\nnamespace Shop;\npublic class CartTests\n{\n    [Fact]\n    public void Adds()\n    {\n        var sum = 1 + 1;\n        Assert.Equal(2, sum);\n    }\n}\n";
    let mut rig = rig_with(cx, &[("Shop.Tests.csproj", project), ("CartTests.cs", tests.as_bytes())]);
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    let source = root.join("CartTests.cs");
    let target = ide_gpui::targets::find("CartTests.cs", tests).into_iter().find(|t| t.name.contains("Adds")).unwrap();
    let config = ide_gpui::targets::config(&target, &source, "CartTests.cs").unwrap();
    assert!(ide_gpui::targets::can_debug(&target, &config));
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&source, 8, cx)));
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && !d.frame_list().is_empty()) || d.message().is_some())
    });
    let (failed, top) = dbg.read_with(&rig.cx, |d, _| {
        (d.message().map(str::to_owned), d.frame_list().first().map(|f| (f.name.clone(), f.line)))
    });
    assert!(failed.is_none(), "{failed:?}");
    let (name, at) = top.unwrap();
    assert!(name.contains("Adds") && at == 8, "{name} {at}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let r = run.clone();
    let text = |r: &ide_gpui::run::Run, cx: &gpui_kit::App| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default();
    rig.until("the end of the run", |cx| r.read_with(cx, |r, cx| text(r, cx).contains("Process finished")));
    let text = run.read_with(&rig.cx, |r, cx| text(r, cx));
    assert!(text.contains("exit code 0"), "{text}");
}

/// Two applications share a library with a DbContext: the dialog runs the migration through the chosen one, and
/// the new file opens.
#[gpui_kit::test]
#[ignore = "needs dotnet-ef on PATH and NuGet access"]
fn a_migration_is_added_through_the_startup_project(cx: &mut TestAppContext) {
    let data = b"<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><PackageReference Include=\"Microsoft.EntityFrameworkCore.Sqlite\" Version=\"10.0.0\" /></ItemGroup></Project>";
    let context = b"using Microsoft.EntityFrameworkCore;\npublic class Item { public int Id { get; set; } }\npublic class Shop : DbContext { public DbSet<Item> Items => Set<Item>(); protected override void OnConfiguring(DbContextOptionsBuilder o) => o.UseSqlite(\"Data Source=shop.db\"); }\n";
    let app = b"<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><ProjectReference Include=\"../Data/Data.csproj\" /><PackageReference Include=\"Microsoft.EntityFrameworkCore.Design\" Version=\"10.0.0\" /></ItemGroup></Project>";
    let main = b"class P { static void Main() { } }\n";
    let mut rig = rig_with(
        cx,
        &[
            ("Data/Data.csproj", data),
            ("Data/Shop.cs", context),
            ("Api/Api.csproj", app),
            ("Api/Program.cs", main),
            ("Worker/Worker.csproj", app),
            ("Worker/Program.cs", main),
        ],
    );
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    run(&mut rig, Command::AddMigration, Some(root.join("Data/Data.csproj")));
    let shown = dialog(&mut rig);
    assert!(!shown.read_with(&rig.cx, |d, cx| d.can_submit(cx)), "it needs a name");
    rig.cx.simulate_input("Init");
    rig.cx.update(|_, cx| shown.update(cx, |d, cx| d.choose_startup(1, cx)));
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let Job::DotnetEf { startup, .. } = last_job(&rig) else { panic!("not an EF Core command") };
    assert_eq!(startup, root.join("Worker/Worker.csproj"));
    let build = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    rig.until("the migration", |cx| build.read_with(cx, |b, _| !b.is_running()));
    let status = build.read_with(&rig.cx, |b, _| (b.outcome(), b.messages().to_vec()));
    let ws = rig.ws.clone();
    rig.until(&format!("the new file: {status:?}"), |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).tabs().iter().any(|t| t.read(cx).path.to_string_lossy().ends_with("_Init.cs"))
        })
    });
}

/// The Unit Tests window lists the tests without running them, runs one from it and keeps its result; a nested
/// `global.json` hands its project to Microsoft.Testing.Platform.
/// The window that is open while the project is trusted lists its tests, not the empty list of a restricted project.
#[gpui_kit::test]
fn the_unit_tests_window_lists_a_project_that_was_just_trusted(cx: &mut TestAppContext) {
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/dotnet-tests/Broken.Tests/Broken.Tests.csproj");
    let mut rig = rig_with(cx, &[("Broken.Tests/Broken.Tests.csproj", &std::fs::read(project).unwrap())]);
    rig.cx.dispatch_action(ide_gpui::unittests::ShowUnitTests);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.unit_tests());
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the restricted project", |cx| run.read_with(cx, |r, _| r.loaded()));
    // The host knows first.
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    host.runtime.block_on(host.set_project_trust(&rig.project(), true, false)).unwrap();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.trust();
    rig.until("the test project", |cx| panel.read_with(cx, |p, _| p.projects().len() == 1));
}

#[gpui_kit::test]
fn the_unit_tests_window_lists_and_runs_tests(cx: &mut TestAppContext) {
    if !std::process::Command::new("dotnet").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return skipped("dotnet is not installed");
    }
    use ide_gpui::testtree::Status;
    use ide_gpui::unittests::ShowUnitTests;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/dotnet-tests");
    let names = [
        "Shop/Shop.csproj",
        "Shop/Cart.cs",
        "Mtp.Tests/Mtp.Tests.csproj",
        "Mtp.Tests/ShippingTests.cs",
        "Mtp.Tests/global.json",
        "Broken.Tests/Broken.Tests.csproj",
        "Broken.Tests/BrokenTests.cs",
    ];
    let texts: Vec<Vec<u8>> = names.iter().map(|n| std::fs::read(fixture.join(n)).unwrap()).collect();
    let files: Vec<(&str, &[u8])> = names.iter().copied().zip(texts.iter().map(Vec::as_slice)).collect();
    let mut rig = rig_with(cx, &files);
    rig.trust();
    rig.cx.dispatch_action(ShowUnitTests);
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.unit_tests());
    let p = panel.clone();
    rig.until("the listed tests", |cx| {
        cx.update(|window, _| window.refresh());
        p.read_with(cx, |p, _| p.projects().len() == 2 && !p.discovering())
    });
    let rows = |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.row_names());
    let status =
        |rig: &Rig, name: &str| rows(rig).into_iter().find(|r| r.0 == name).unwrap_or_else(|| panic!("{name}")).2;
    assert_eq!(status(&rig, "ShipsFreeFromHundred"), None, "listed, not run");
    panel.update(&mut rig.cx, |p, cx| p.select_name("Broken.Tests", cx));
    assert!(panel.read_with(&rig.cx, |p, _| p.output().join("\n")).contains("CS0103"));

    click(&mut rig, "unit-test-ShipsFreeFromHundred");
    click(&mut rig, "unit-tests-run");
    let p = panel.clone();
    rig.until("the result", |cx| {
        p.read_with(cx, |p, _| {
            p.row_names().iter().any(|r| r.0 == "ShipsFreeFromHundred" && r.2 == Some(Status::Passed))
        })
    });
    assert_eq!(status(&rig, "KeepsPositiveTotals"), None, "only the selected test ran");

    rig.cx.dispatch_action(ShowUnitTests);
    rig.cx.run_until_parked();
    click(&mut rig, "unit-test-ShipsFreeFromHundred");
    rig.cx.simulate_keystrokes("f4");
    let ws = rig.ws.clone();
    rig.until("the test's source", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|e| e.read(cx).path.ends_with("Mtp.Tests/ShippingTests.cs"))
        })
    });
}

/// Run with Profiler builds the project, runs its program under dotnet-trace and opens the profile.
#[gpui_kit::test]
#[ignore = "needs dotnet-trace on PATH"]
fn a_project_is_built_and_profiled(cx: &mut TestAppContext) {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/dotnet-profile");
    let texts = ["Primes.csproj", "Program.cs"].map(|n| (n, std::fs::read(fixture.join(n)).unwrap()));
    let files: Vec<(&str, &[u8])> = texts.iter().map(|(n, t)| (*n, t.as_slice())).collect();
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    let run = bar.read_with(&rig.cx, |b, _| b.run().clone());
    let r = run.clone();
    rig.until("the configuration", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == "dotnet")));
    let config = run.read_with(&rig.cx, |r, _| r.configs().iter().find(|c| c.kind == "dotnet").unwrap().clone());
    let ws = rig.ws.clone();
    rig.cx
        .update(|_, cx| ws.update(cx, |w, cx| ide_gpui::profiler::run(w, config, ide_profiler::ProfileMode::Cpu, cx)));
    rig.until("the profile", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).view_tabs().iter().any(|t| t.title.contains("Primes")))
    });
}

/// Show .NET Counters and Capture .NET Heap Snapshot watch the program the Run tool window runs.
#[gpui_kit::test]
#[ignore = "needs dotnet-counters and dotnet-gcdump on PATH"]
fn a_running_program_shows_its_counters_and_heap(cx: &mut TestAppContext) {
    use ide_gpui::dotnetdiag::{self, CountersView, HeapView, Watch};
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/dotnet-memory");
    let texts = ["Shop.csproj", "Program.cs"].map(|n| (n, std::fs::read(fixture.join(n)).unwrap()));
    let files: Vec<(&str, &[u8])> = texts.iter().map(|(n, t)| (*n, t.as_slice())).collect();
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let ws = rig.ws.clone();
    let run = ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let r = run.clone();
    rig.until("the configuration", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == "dotnet")));
    let config = run.read_with(&rig.cx, |r, _| r.configs().iter().find(|c| c.kind == "dotnet").unwrap().clone());
    let target = |cx: &gpui_kit::VisualTestContext| ws.read_with(cx, dotnetdiag::target);
    assert!(target(&rig.cx).is_none(), "nothing runs yet");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    rig.until("the program", |cx| target(cx).is_some());
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(dotnetdiag::ShowDotnetCounters), cx));
    let view = |cx: &gpui_kit::VisualTestContext, title: &str| {
        let tabs = ws.read_with(cx, |w, cx| w.editors().read(cx).view_tabs());
        tabs.into_iter().find(|t| t.title.starts_with(title)).map(|t| t.view)
    };
    rig.until("the counters", |cx| {
        let Some(tab) = view(cx, "Counters") else { return false };
        tab.downcast::<CountersView>().unwrap().read_with(cx, |c, _| {
            assert!(!matches!(c.watch, Watch::Failed(_)), "{:?}", c.watch);
            c.watch == Watch::Running && c.values.working_set_mb.is_some_and(|mb| mb > 0.)
        })
    });
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(dotnetdiag::CaptureDotnetHeapSnapshot), cx));
    rig.until("the heap", |cx| {
        let Some(tab) = view(cx, "Heap") else { return false };
        tab.downcast::<HeapView>().unwrap().read_with(cx, |h, _| {
            assert_eq!(h.error, None);
            h.heap.as_ref().is_some_and(|h| h.types.iter().any(|t| t.name.contains("Order")))
        })
    });
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(r.active_tab(), cx)));
    rig.until("the program to end", |cx| target(cx).is_none());
}

/// The Solution pane regroups the projects by the solution's folders; Add New Project opens the .NET form beside it.
#[gpui_kit::test]
fn the_solution_pane_shows_folders_projects_and_their_files(cx: &mut TestAppContext) {
    const SOLUTION: &[u8] = b"<Solution><Folder Name=\"/libs/\"><File Path=\"notes.md\" /><Project Path=\"src/Core/Core.csproj\" /></Folder><Project Path=\"App/App.csproj\" /></Solution>";
    const APP: &[u8] = b"<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><PackageReference Include=\"Dapper\" Version=\"2.1\" /></ItemGroup></Project>";
    let files: [(&str, &[u8]); 6] = [
        ("All.slnx", SOLUTION),
        ("notes.md", b"notes\n"),
        ("README.md", b"read\n"),
        ("App/App.csproj", APP),
        ("App/Program.cs", b"class P {}\n"),
        ("src/Core/Core.csproj", b"<Project Sdk=\"Microsoft.NET.Sdk\" />"),
    ];
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let shown = {
        let tree = tree.clone();
        move |rig: &mut Rig, rows: &[&str]| {
            let t = tree.clone();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            rig.until(&format!("{rows:?}"), |cx| {
                t.read_with(cx, |t, _| t.visible() == rows) || std::time::Instant::now() > end
            });
            assert_eq!(t.read_with(&rig.cx, |t, _| t.visible()), rows);
        }
    };
    shown(&mut rig, &["App", "src/Core", "All.slnx", "notes.md", "README.md"]);
    let t = tree.clone();
    rig.until("the pane", |cx| {
        t.update(cx, |t, cx| t.choose_solution_pane(cx));
        t.read_with(cx, |t, _| t.is_solution_pane())
    });
    shown(&mut rig, &["All", "libs", "App"]);

    // Keyboard: open the project, then its dependencies.
    let open = |rig: &mut Rig, name: &str| {
        let rows = tree.read_with(&rig.cx, |t, _| t.visible());
        let index = rows.iter().position(|n| n == name).unwrap();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(format!("tree-row-{index}").leak()).unwrap().center();
        rig.cx.simulate_click(at, Modifiers::none());
        rig.cx.run_until_parked();
        index
    };
    open(&mut rig, "App");
    rig.cx.simulate_keystrokes("right");
    shown(&mut rig, &["All", "libs", "App", "Dependencies", "App.csproj", "Program.cs"]);
    open(&mut rig, "Dependencies");
    rig.cx.simulate_keystrokes("right");
    shown(&mut rig, &["All", "libs", "App", "Dependencies", "Dapper", "App.csproj", "Program.cs"]);
    assert!(tree.read_with(&rig.cx, |t, _| t.selection().is_empty()), "a row that is no file is not acted on as one");

    // A file is shown under its project, a solution item under its folder.
    let note = dunce::canonicalize(rig.project()).unwrap().join("notes.md");
    tree.update_in(&mut rig.cx, |t, window, cx| t.select_opened(&note, window, cx));
    rig.cx.run_until_parked();
    let rows = tree.read_with(&rig.cx, |t, _| t.visible());
    assert_eq!(rows[..4], ["All", "libs", "Core", "notes.md"]);
    assert_eq!(tree.read_with(&rig.cx, |t, _| t.selection()), [note]);

    let index = open(&mut rig, "libs");
    let at = rig.cx.debug_bounds(format!("tree-row-{index}").leak()).unwrap().center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    click(&mut rig, format!("tree-menu-{}", ide_gpui::tree::cmd::ADD_DOTNET_PROJECT).leak());
    let ws = rig.ws.clone();
    rig.until("the form", |cx| ws.read_with(cx, |w, _| w.new_project_dialog().is_some()));
    let form = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().cloned()).unwrap();
    let values = form.read_with(&rig.cx, |f, cx| f.collect_shown(cx));
    assert_eq!(values.get("solution").map(String::as_str), Some("existing"));
    assert_eq!(form.read_with(&rig.cx, |f, _| f.generator().id.clone()), "dotnet");

    // The Project pane is one command away.
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| t.run_command(ide_gpui::tree::cmd::PANE, window, cx));
    });
    rig.cx.run_until_parked();
    assert!(!tree.read_with(&rig.cx, |t, _| t.is_solution_pane()));
    assert!(tree.read_with(&rig.cx, |t, _| t.visible()).contains(&"README.md".to_owned()));
}
