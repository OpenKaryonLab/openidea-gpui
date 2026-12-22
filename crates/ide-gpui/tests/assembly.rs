//! A .NET assembly as an editor tab.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::assembly::{AssemblyView, tab_key};
use std::path::PathBuf;

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// A framework assembly every .NET install brings.
fn assembly() -> Option<PathBuf> {
    let dotnet = dunce::canonicalize(on_path("dotnet")?).ok()?;
    let shared = dotnet.parent()?.join("shared/Microsoft.NETCore.App");
    let runtime = std::fs::read_dir(shared).ok()?.flatten().next()?.path();
    Some(runtime.join("System.Collections.dll")).filter(|p| p.is_file())
}

fn view(rig: &common::Rig) -> gpui_kit::Entity<AssemblyView> {
    let tabs = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).view_tabs());
    let tab = tabs.into_iter().find(|t| t.key.starts_with("assembly:")).expect("an assembly tab");
    tab.view.downcast().unwrap_or_else(|_| panic!("an assembly view"))
}

#[gpui_kit::test]
fn an_assembly_opens_as_its_types_and_a_native_library_does_not(cx: &mut TestAppContext) {
    let Some(source) = assembly() else { return common::skipped("the .NET SDK is not installed") };
    let bytes = std::fs::read(source).unwrap();
    let mut rig = rig_with(cx, &[("lib.dll", &bytes), ("native.dll", b"MZ\0\0not an assembly")]);
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    for name in ["lib.dll", "native.dll"] {
        let file = root.join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        rig.cx.run_until_parked();
    }
    let ws = rig.ws.clone();
    rig.until("the native library's tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let tabs = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).view_tabs());
    let keys: Vec<_> = tabs.iter().map(|t| t.key.clone()).collect();
    assert_eq!(keys, [tab_key(&root.join("lib.dll"))]);
}

#[gpui_kit::test]
fn enter_decompiles_the_selected_type(cx: &mut TestAppContext) {
    let Some(source) = assembly() else { return common::skipped("the .NET SDK is not installed") };
    if on_path("ilspycmd").is_none() {
        return common::skipped("ilspycmd is not installed");
    }
    let bytes = std::fs::read(source).unwrap();
    let mut rig = rig_with(cx, &[("lib.dll", &bytes)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("lib.dll");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.cx.run_until_parked();
    let view = view(&rig);
    let labels = |v: &AssemblyView| v.rows().iter().map(|(_, n)| n.label()).collect::<Vec<_>>();
    let v = view.clone();
    rig.until("the namespaces", |cx| v.read_with(cx, |v, _| !v.rows().is_empty()));
    let generic = "System.Collections.Generic";
    let at = view.read_with(&rig.cx, |v, _| labels(v).iter().position(|l| l == generic)).expect(generic);
    view.update(&mut rig.cx, |v, cx| v.select(at, cx));
    rig.cx.simulate_keystrokes("right");
    let stack = "SortedDictionary<T1, T2>";
    let at = view.read_with(&rig.cx, |v, _| labels(v).iter().position(|l| l == stack)).expect(stack);
    view.update(&mut rig.cx, |v, cx| v.select(at, cx));
    rig.cx.simulate_keystrokes("right");
    let v = view.clone();
    rig.until("its members", |cx| v.read_with(cx, |v, _| labels(v).iter().any(|l| l == "TryGetValue")));
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    rig.until("the C#", |cx| {
        let Some(tab) = ws.read_with(cx, |w, cx| w.active_editor(cx)) else { return false };
        tab.read_with(cx, |t, cx| t.text(cx).contains("class SortedDictionary<"))
    });
}
