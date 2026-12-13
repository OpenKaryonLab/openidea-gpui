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

fn flow_labels(src: &str, at: usize, forward: bool) -> (Vec<String>, usize) {
    let mut report =
        run(&[("T.java", src)], Analysis::Flow { path: "T.java".into(), caret: Pos::new(0, at as u32), forward });
    (report.groups.remove(0).steps.into_iter().map(|s| s.label).collect(), report.unresolved)
}

#[test]
fn loops_switches_and_try_blocks_join_definitions() {
    let back = |src: &str| flow_labels(src, src.rfind("return").unwrap(), false).0;
    let src = "class T { int f(boolean c) {int x=1; while(c) x=2; return x;} }";
    assert!(["1", "2"].iter().all(|v| back(src).contains(&v.to_string())), "{:?}", back(src));
    // A read early in the body sees the previous iteration's assignment.
    let src = "class T { int f(boolean c) {int x=1; int y=0; while(c) {y=x; x=2;} return y;} }";
    assert!(["0", "1", "2"].iter().all(|v| back(src).contains(&v.to_string())), "{:?}", back(src));
    let src = "class T { int f(int n) {int s=-1; for(int i=0; i<n; i++) s=i; return s;} }";
    assert!(["-1", "0", "i++"].iter().all(|v| back(src).contains(&v.to_string())), "{:?}", back(src));
    let src = "class T { int f(boolean c) {int x=1; do { x=2; } while(c); return x;} }";
    assert!(back(src).contains(&"2".into()) && !back(src).contains(&"1".into()), "{:?}", back(src));
    let src = "class T { int f(int k) {int x=1; switch(k) {case 1: x=2; break; default: x=3;} return x;} }";
    let sources = back(src);
    assert!(sources.contains(&"2".into()) && sources.contains(&"3".into()) && !sources.contains(&"1".into()));
    let src = "class T { int f(int k) {int x=1; switch(k) {case 1 -> x=2; case 2 -> x=3;} return x;} }";
    assert!(["1", "2", "3"].iter().all(|v| back(src).contains(&v.to_string())), "{:?}", back(src));
    let src = "class T { int f() {int x=1; try { x=2; x=4; } catch (Exception e) { return x; } return 0;} }";
    let caught = flow_labels(src, src.find("return x").unwrap(), false).0;
    assert!(["1", "2", "4"].iter().all(|v| caught.contains(&v.to_string())), "{caught:?}");
    let src = "class T { int f() {int x=1; try { x=2; } finally { x++; } return x;} }";
    assert!(back(src).contains(&"2".into()) && back(src).contains(&"x++".into()), "{:?}", back(src));
}

#[test]
fn break_continue_and_yield_carry_definitions_to_their_target() {
    let back = |src: &str| flow_labels(src, src.rfind("return").unwrap(), false);
    let has = |src: &str, values: &[&str], absent: &[&str]| {
        let (steps, unresolved) = back(src);
        assert!(values.iter().all(|v| steps.contains(&v.to_string())), "{src}: {steps:?}");
        assert!(absent.iter().all(|v| !steps.contains(&v.to_string())), "{src}: {steps:?}");
        assert_eq!(unresolved, 0, "{src}: {steps:?}");
    };
    has(
        "class T { int f(int k) {int x=1; switch(k) {case 1: { x=2; break; } default: x=3;} return x;} }",
        &["2", "3"],
        &["1"],
    );
    has(
        "class T { int f(boolean c, boolean d) {int x=1; while(c){ x=2; if(d) break; x=3; } return x;} }",
        &["1", "2", "3"],
        &[],
    );
    // `continue` reaches the update, and a labeled `break` leaves both loops.
    has(
        "class T { int f(int n) {int s=0; for(int i=0; i<n; i=s){ s=1; if(n>2) continue; s=2; } return s;} }",
        &["1"],
        &[],
    );
    let src = "class T { int f(boolean c, boolean d) {int x=1; out: while(c){ while(d){ x=2; if(c) break out; x=3; } x=4; } return x;} }";
    has(src, &["1", "2", "4"], &[]);
    let src = "class T { int f(int n) {int x=1; out: for(int i=0; i<n; i++){ for(int j=0; j<n; j++){ x=2; if(j>i) continue out; x=3; } x=4; } return x;} }";
    has(src, &["1", "2", "4"], &[]);
    // After a jump nothing flows on: a returning branch adds nothing after the `if`.
    has("class T { int f(boolean c) {int x=1; if(c) { x=2; return 0; } return x;} }", &["1"], &["2"]);
    let src = "class T { int f(int k) {int x=1; int y=switch(k) {case 1 -> { if(k>0) { x=2; yield 0; } x=4; yield 1; } default -> { x=3; yield 1; }}; return x;} }";
    has(src, &["2", "3", "4"], &["1"]);
    // A jump out of a try runs its finally block first.
    let src = "class T { int f(boolean c, boolean d) {int x=1; while(c){ try { x=2; if(d) break; x=3; } finally { c=d; } } return x;} }";
    has(src, &["1", "2", "3"], &[]);
    let src = "class T { int f(boolean c) {int x=1; while(c){ try { x=2; break; } finally { x=5; } } return x;} }";
    has(src, &["1", "5"], &["2"]);
}

#[test]
fn array_and_field_reads_lambdas_and_method_references_are_unresolved() {
    for (src, value) in [
        ("class T { int f(int[] a) {int y=a[0]; return y;} }", "a[0]"),
        ("class T { int v; int f() {int y=this.v; return y;} }", "this.v"),
        ("class T { Object f() {Runnable y=() -> {}; return y;} }", "() -> {}"),
        ("class T { Object f() {Runnable y=T::f; return y;} }", "T::f"),
    ] {
        let (steps, unresolved) = flow_labels(src, src.find("return").unwrap(), false);
        assert!(steps.iter().any(|s| s.starts_with(value) && s.contains("Unresolved")), "{steps:?}");
        assert!(unresolved > 0, "{src}");
    }
}

#[test]
fn static_imports_annotations_and_method_references_are_package_dependencies() {
    let cycle = |a: &str| {
        let files = [
            ("A.java", a),
            ("B.java", "package b; import a.A; public class B { A a; public static int max() { return 1; } }"),
        ];
        let report = run(&files, Analysis::Cycles);
        report.groups.iter().any(|g| g.title.starts_with("Package cycle"))
    };
    assert!(cycle("package a; import static b.B.max; class A { int f() { return max(); } }"));
    assert!(cycle("package a; import static b.B.*; class A { int f() { return max(); } }"));
    assert!(cycle("package a; @b.B class A {}"));
    assert!(cycle("package a; import b.B; class A { Object f = (java.util.function.Supplier<Object>) B::new; }"));
    assert!(!cycle("package a; import static b.B.max; class A { int f() { return 2; } }"));
    assert!(!cycle("package a; import static b.B.*; class A { int f() { return min(); } int min() { return 0; } }"));
    let files = [(
        "A.java",
        "package a; import static org.junit.Assert.assertTrue; class A { void f() { assertTrue(true); } }",
    )];
    assert_eq!(run(&files, Analysis::Cycles).unresolved, 1);
}

#[test]
fn annotation_types_nested_types_and_type_parameters_resolve() {
    let files = [
        (
            "A.java",
            "package a; class A<T> { T value; Inner inner; <U> U pick(U u) { return u; } static class Inner { Deep deep; static class Deep {} } }",
        ),
        (
            "Ann.java",
            "package a; @interface Ann { @interface Nested {} } @Ann class Use { Ann.Nested n; Inside i; @interface Inside {} }",
        ),
    ];
    let report = run(&files, Analysis::Cycles);
    let names: Vec<_> = report.groups.iter().flat_map(|g| &g.steps).map(|s| s.label.clone()).collect();
    assert_eq!(report.unresolved, 0, "{names:?}");
}

#[test]
fn pattern_and_resource_variables_shadow_fields() {
    let src = "import java.util.List; class C { String s; String r; void f(Object o) { \
        if (o instanceof List s) { s.clear(); } s.clear(); \
        try (List r = make()) { r.clear(); } r.clear(); \
        if (o instanceof P(List s)) { s.clear(); } \
        switch (o) { case List s -> s.clear(); default -> {} } } }";
    let bindings = Bindings::parse(&Syntax::new(), src, &CancellationToken::new()).unwrap();
    let check = |nth: usize, name: &str| {
        let pos = src.match_indices(&format!("{name}.clear")).nth(nth).unwrap().0;
        bindings.matches(name, pos, "java.util.List", &KnownTypes::default())
    };
    assert_eq!(check(0, "s"), Some(true));
    assert_eq!(check(1, "s"), Some(false));
    assert_eq!(check(0, "r"), Some(true));
    assert_eq!(check(1, "r"), Some(false));
    assert_eq!(check(2, "s"), Some(true));
    assert_eq!(check(3, "s"), Some(true));
}
