//! Tools › JShell Console and Generate Javadoc… with a real JDK: the module is built by the IDE's Java build (no
//! language server).
mod common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use ide_gpui::javadoc::JavadocDialog;
use ide_gpui::jshell::ShowJshellConsole;
use std::time::Duration;

const PARENT: &[u8] = b"<project><modelVersion>4.0.0</modelVersion><groupId>t</groupId><artifactId>shop</artifactId><version>1</version><packaging>pom</packaging><modules><module>app</module><module>core</module></modules></project>";
const APP: &[u8] = b"<project><modelVersion>4.0.0</modelVersion><parent><groupId>t</groupId><artifactId>shop</artifactId><version>1</version></parent><artifactId>app</artifactId></project>";
const CORE: &[u8] = b"<project><modelVersion>4.0.0</modelVersion><parent><groupId>t</groupId><artifactId>shop</artifactId><version>1</version></parent><artifactId>core</artifactId></project>";
const PRICE: &[u8] =
    b"package shop;\n\npublic class Price {\n    public static int total() {\n        return 4200 + 42;\n    }\n}\n";

fn has_jshell() -> bool {
    ide_core::process::find_executable("jshell", &ide_core::tool_path::search_path()).is_some()
}

fn shop(cx: &mut TestAppContext, price: &[u8]) -> Rig {
    let files: &[(&str, &[u8])] = &[
        ("pom.xml", PARENT),
        ("app/pom.xml", APP),
        ("app/src/main/java/shop/Price.java", price),
        ("core/pom.xml", CORE),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let off = ["jdtls", "java-analyzer", "kmp-lsp"].map(|s| format!("[languageServers.{s}]\nenabled = false\n"));
        std::fs::write(config.join("settings.toml"), off.concat()).unwrap();
    });
    rig.trust();
    rig
}

fn open(rig: &mut Rig, name: &str) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the file", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
}

fn console_shows(rig: &mut Rig, what: &'static str) {
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until(what, move |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains(what)))
    });
}

#[gpui_kit::test]
fn jshell_runs_on_the_chosen_modules_classes(cx: &mut TestAppContext) {
    if !has_jshell() {
        return eprintln!("skipped: no JDK with jshell");
    }
    let mut rig = shop(cx, PRICE);
    // No file tells the module: it is asked for.
    rig.cx.dispatch_action(ShowJshellConsole);
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.until("the modules", |cx| quick.read_with(cx, |q, _| q.items().len() == 2));
    assert_eq!(quick.read_with(&rig.cx, |q, _| q.items()[0].label.clone()), "app");
    rig.cx.simulate_keystrokes("enter");

    console_shows(&mut rig, "jshell>");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.send_input(0, "shop.Price.total()\r".into(), cx)));
    console_shows(&mut rig, "4242");
    let saved = run.read_with(&rig.cx, |r, _| r.selected_config().map(|c| c.id.clone()));
    assert!(saved.is_none_or(|id| !id.starts_with(ide_gpui::jshell::CONFIG_ID)), "no saved configuration");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
}

#[gpui_kit::test]
fn a_module_that_does_not_compile_opens_no_console(cx: &mut TestAppContext) {
    if !has_jshell() {
        return eprintln!("skipped: no JDK with jshell");
    }
    let mut rig = shop(cx, b"package shop;\n\npublic class Price {\n    int total = ;\n}\n");
    // The open file is in the module.
    open(&mut rig, "app/src/main/java/shop/Price.java");
    rig.cx.dispatch_action(ShowJshellConsole);
    let ws = rig.ws.clone();
    rig.until("the error", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.overlay()
                .read(cx)
                .log()
                .iter()
                .any(|e| e.text.contains("JShell Console") && e.text.contains("Price.java:4"))
        })
    });
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    assert!(run.read_with(&rig.cx, |r, _| r.view(0).is_none()));
}

#[gpui_kit::test]
fn javadoc_documents_the_open_files_module_and_opens_its_pages(cx: &mut TestAppContext) {
    if ide_core::process::find_executable("javadoc", &ide_core::tool_path::search_path()).is_none() {
        return eprintln!("skipped: no JDK with javadoc");
    }
    let mut rig = shop(cx, PRICE);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "app/src/main/java/shop/Price.java");
    let dialog = |rig: &mut Rig| {
        rig.cx.dispatch_action(ide_gpui::javadoc::GenerateJavadoc);
        let ws = rig.ws.clone();
        rig.until("the dialog", move |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<JavadocDialog>().is_some()));
        rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<JavadocDialog>()).unwrap()
    };
    let shown = dialog(&mut rig);
    assert_eq!(shown.read_with(&rig.cx, |d, _| d.module().name.clone()), "app");
    // Nothing to do without a folder; the field has the focus.
    rig.cx.simulate_keystrokes("enter");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<JavadocDialog>().is_some()));
    rig.cx.simulate_input("out/api docs");
    rig.cx.simulate_keystrokes("enter");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<JavadocDialog>().is_none()));

    rig.until("the browser", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.opened_url().is_some()
    });
    let page = rig.project().join("out/api docs/index.html");
    assert_eq!(rig.cx.opened_url().unwrap(), ide_lsp::path_to_uri_string(&page));
    assert!(page.is_file() && rig.project().join("out/api docs/shop/Price.html").is_file());

    // The choices are offered again.
    let shown = dialog(&mut rig);
    assert_eq!(shown.read_with(&rig.cx, |d, cx| d.options(cx).output), "out/api docs");
}
