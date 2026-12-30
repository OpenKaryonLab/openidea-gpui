use gpui_kit::component::highlighter::{GrammarConfig, LanguageRegistry};

#[test]
fn lazy_grammars_are_listed_without_building_and_resolve_once_across_threads() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let registry = Arc::new(LanguageRegistry::default());
    let calls = Arc::new(AtomicUsize::new(0));
    registry.register_lazy("json", {
        let calls = calls.clone();
        let registry = Arc::downgrade(&registry);
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            // Reentry must not hold the registry lock.
            let registry = registry.upgrade().unwrap();
            registry.register("injected", &GrammarConfig::plain("injected"));
            assert!(registry.language("injected").is_some());
            GrammarConfig::plain("json")
        }
    });
    assert!(registry.languages().iter().any(|name| name == "json"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(registry.language("jsonc").unwrap().name, "json"));
        }
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn lazy_registration_preserves_overrides_and_cache_invalidation() {
    let registry = LanguageRegistry::default();
    registry.register_lazy("json", || panic!("replaced grammar must not be built"));
    registry.register("json", &GrammarConfig::plain("replacement"));
    assert_eq!(registry.language("jsonc").unwrap().name, "replacement");
    registry.register_lazy("json", || GrammarConfig::plain("deferred"));
    registry.register("jsonc", &GrammarConfig::plain("exact alias"));
    assert_eq!(registry.language("jsonc").unwrap().name, "exact alias");
    assert_eq!(registry.language("json").unwrap().name, "deferred");
}

#[test]
fn lazy_updates_retain_the_previous_registration_without_resolving_it_early() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let registry = LanguageRegistry::default();
    let calls = Arc::new(AtomicUsize::new(0));
    registry.register_lazy("json", {
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            GrammarConfig::plain("original")
        }
    });
    registry.update_lazy("json", |own| {
        let mut own = own.unwrap();
        own.highlights = "extended".into();
        own
    });
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let config = registry.language("jsonc").unwrap();
    assert_eq!(config.name, "original");
    assert_eq!(config.highlights, "extended");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    registry.update_lazy("unregistered", |own| {
        assert!(own.is_none());
        GrammarConfig::plain("new")
    });
    assert_eq!(registry.language("unregistered").unwrap().name, "new");
}
