use super::*;
use crate::{StructuralQuery, search_structurally, structural::TypeCondition};

fn run(sources: &[(&str, &str)], kind: Analysis) -> Report {
    let files = sources
        .iter()
        .map(|(path, _)| SourceFile { path: PathBuf::from(path), rel_path: (*path).into() })
        .collect::<Vec<_>>();
    let load = |p: &std::path::Path| {
        Some((LanguageId::new("java"), sources.iter().find(|(f, _)| p == std::path::Path::new(f))?.1.into()))
    };
    analyse(&Syntax::new(), &files, &load, kind, &CancellationToken::new()).unwrap()
}

#[test]
fn one_cycle_has_three_resolved_edges_and_goes_away_after_an_edit() {
    let mut files = [
        ("A.java", "package a; import b.B; class A { B b; }"),
        ("B.java", "package b; class B { c.C c; }"),
        ("C.java", "package c; import a.A; class C { A a; }"),
        ("D.java", "package d; import a.A; class D { A a; Missing m; }"),
    ];
    let report = run(&files, Analysis::Cycles);
    assert_eq!(report.groups.len(), 2);
    assert_eq!(report.groups[0].steps.len(), 3);
    assert_eq!(report.groups[0].steps[1].label, "b → c  ·  c.C");
    assert_eq!(report.groups[0].steps[0].range.start.col, files[0].1.rfind("B b").unwrap() as u32);
    assert_eq!(report.unresolved, 1);
    files[2].1 = "package c; import a.A; class C {}";
    assert!(run(&files, Analysis::Cycles).groups.iter().all(|g| !g.title.starts_with("Package cycle")));
}

#[test]
fn follows_both_returns_and_arguments_without_crossing_same_named_locals() {
    let src = "class T { int make(boolean b){if(b)return 41;return 7;} void run(){int val=make(true);consume(val);} void consume(int x){int out=x;} void other(){int val=0;} }";
    let labels = |forward| {
        run(
            &[("T.java", src)],
            Analysis::Flow { path: "T.java".into(), caret: Pos::new(0, src.find("val=").unwrap() as u32), forward },
        )
        .groups
        .remove(0)
        .steps
        .into_iter()
        .map(|s| s.label)
        .collect::<Vec<_>>()
    };
    let before = labels(false);
    assert!(
        before.contains(&"41".into()) && before.contains(&"7".into()) && !before.contains(&"0".into()),
        "{before:?}"
    );
    let after = labels(true);
    assert!(after.contains(&"out".into()), "{after:?}");
    let rec = "class R { int rec(int x) {return rec(x);} }";
    let trace = run(
        &[("T.java", rec)],
        Analysis::Flow { path: "T.java".into(), caret: Pos::new(0, rec.rfind("rec").unwrap() as u32), forward: false },
    );
    assert!(trace.groups[0].steps.iter().any(|s| s.label.contains("Cycle")));
}

#[test]
fn type_constraints_skip_unresolved_expressions_and_plain_search_still_finds_all() {
    let src = "import java.util.List; import java.util.Map; class C { void m(List<String> a,Map b) {a.clear();b.clear();unknown.clear();} }";
    let files = [SourceFile { path: "C.java".into(), rel_path: "C.java".into() }];
    let syntax = Syntax::new();
    let mut q = StructuralQuery {
        language: LanguageId::new("java"),
        pattern: "$r$.clear()".into(),
        replacement: Some("$r$.size()".into()),
        max_matches: 0,
        condition: Some(TypeCondition { capture: "r".into(), expression_type: "java.util.List".into() }),
    };
    let search = |q: &StructuralQuery, cancel: &CancellationToken| {
        search_structurally(&syntax, &files, &|_| Some((LanguageId::new("java"), src.to_string())), q, cancel, &|f| {
            if q.condition.is_some() {
                assert_eq!(f.matches[0].replacement.as_deref(), Some("a.size()"));
            }
        })
        .unwrap()
    };
    let cancel = CancellationToken::new();
    let result = search(&q, &cancel);
    assert_eq!((result.matches, result.unknown_types), (1, 1));
    q.condition = None;
    assert_eq!(search(&q, &cancel).matches, 3);
    cancel.cancel();
    assert!(search(&q, &cancel).cancelled);
}

#[test]
fn branch_assignments_reach_a_single_return_and_ambiguous_calls_are_marked() {
    let src = "class C { int get(boolean b) {int n=9; if(b) n=23; else n=42; return n;} void f() {int r=get(true); send(r);} void send(String x){} void send(int x){} }";
    let labels = |forward| {
        run(
            &[("C.java", src)],
            Analysis::Flow { path: "C.java".into(), caret: Pos::new(0, src.find("r=get").unwrap() as u32), forward },
        )
        .groups
        .remove(0)
        .steps
        .into_iter()
        .map(|s| s.label)
        .collect::<Vec<_>>()
    };
    let before = labels(false);
    assert!(
        before.contains(&"23".into()) && before.contains(&"42".into()) && !before.contains(&"9".into()),
        "{before:?}"
    );
    let after = labels(true);
    assert!(after.iter().any(|s| s.contains("send(r)") && s.contains("Unresolved")), "{after:?}");
    assert!(!after.contains(&"x".into()));
}

#[test]
fn type_conditions_follow_casts_fields_and_direct_results_but_skip_shadowed_or_unresolved_names() {
    let src = "import java.util.*; class T { List a; List get() {return a;} void run(Map a) {a.clear(); this.a.clear(); get().clear(); ((List)a).clear(); var z=build(); z.clear();} }";
    let bindings = Bindings::parse(&Syntax::new(), src, &CancellationToken::new()).unwrap();
    let check = |text: &str| {
        bindings.matches(text, src.find(&format!("{text}.clear()")).unwrap(), "java.util.List", &KnownTypes::default())
    };
    assert_eq!(check("a"), Some(false));
    assert_eq!(check("this.a"), Some(true));
    assert_eq!(check("get()"), Some(true));
    assert_eq!(check("((List)a)"), Some(true));
    assert_eq!(check("z"), None);
    let src = "class C {Unknown v; void run() {v.clear();}}";
    let bindings = Bindings::parse(&Syntax::new(), src, &CancellationToken::new()).unwrap();
    assert_eq!(bindings.matches("v", src.find("v.clear").unwrap(), "Unknown", &KnownTypes::default()), None);
}

#[test]
fn package_evidence_resolves_nested_types_and_ignores_an_uppercase_local() {
    let files = [
        ("A.java", "package a; import b.Outer; class A { Outer.Inner f; d.D d; }"),
        ("Outer.java", "package b; import a.A; class Outer { static class Inner { A a; } }"),
        ("D.java", "package d; import a.A; class D { void f(Object A){A.toString();} }"),
    ];
    let report = run(&files, Analysis::Cycles);
    assert_eq!(report.groups[0].steps.len(), 2);
    assert!(report.groups[0].steps[0].label.ends_with("Outer.Inner"));
    assert!(report.groups.iter().flat_map(|g| &g.steps).all(|s| s.label != "d → a  ·  A"));
}

#[test]
fn imports_without_a_type_definition_never_authorize_a_replacement() {
    for src in [
        "import missing.*; class C { Unknown x; void f(){ x.clear(); }}",
        "class C { missing.Unknown x; void f(){ x.clear(); }}",
        "import missing.Unknown; class C { Unknown x; void f(){ x.clear(); }}",
    ] {
        let bindings = Bindings::parse(&Syntax::new(), src, &CancellationToken::new()).unwrap();
        let mut known = KnownTypes::default();
        let pos = src.find("x.clear").unwrap();
        assert_eq!(bindings.matches("x", pos, "missing.Unknown", &known), None);
        known.0.insert("missing.Unknown".into(), true);
        assert_eq!(bindings.matches("x", pos, "missing.Unknown", &known), Some(true));
    }
}

#[test]
fn calls_keep_their_arguments_and_compound_assignments_preserve_old_values() {
    let src = "class T {int id(int p){return p;} int f(){int x=id(1), y=id(2); x+=3; x++; return x;} }";
    let labels = |at: usize, forward| {
        run(&[("T.java", src)], Analysis::Flow { path: "T.java".into(), caret: Pos::new(0, at as u32), forward })
            .groups
            .remove(0)
            .steps
            .into_iter()
            .map(|s| s.label)
            .collect::<Vec<_>>()
    };
    let sources = labels(src.rfind("x;").unwrap(), false);
    assert!(
        ["x++", "1", "3"].iter().all(|s| sources.iter().any(|v| v == s)) && !sources.contains(&"2".into()),
        "{sources:?}"
    );
    let consumers = labels(src.find('1').unwrap(), true);
    assert!(consumers.contains(&"return x;".into()) && !consumers.contains(&"y".into()), "{consumers:?}");
}

#[test]
fn ambiguous_or_shadowed_java_types_cannot_authorize_replacements() {
    for source in [
        "import java.util.*; import java.awt.*; class C { List x; void f(){ x.clear(); }}",
        "import java.awt.List; import java.util.List; class C { List x; void f(){ x.clear(); }}",
        "import java.util.List; class C<List> { List x; void f(){ x.clear(); }}",
        "import java.util.List; class C { List x[]; void f(){ x.clear(); }}",
        "import java.util.List; class C { void f(){ var x = new List[3]; x.clear(); }}",
    ] {
        let bindings = Bindings::parse(&Syntax::new(), source, &CancellationToken::new()).unwrap();
        let pos = source.find("x.clear").unwrap();
        assert_eq!(bindings.matches("x", pos, "java.util.List", &KnownTypes::default()), None, "{source}");
    }
}
