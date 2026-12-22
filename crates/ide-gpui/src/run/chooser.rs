//! The run configuration chooser's rows and the order of the saved configurations.

use crate::runtypes;
use ide_run::RunConfig;

/// The configurations of one type in the chooser.
pub struct Group {
    pub kind: String,
    pub label: String,
    pub configs: Vec<RunConfig>,
}

/// The name of a configuration type, for the types without a form as well.
pub fn kind_label(kind: &str) -> String {
    if let Some(ty) = runtypes::type_for(kind) {
        return ty.label.to_owned();
    }
    let known = match kind {
        "deno" => "Deno",
        "bun" => "Bun",
        "unittest" => "Python unittest",
        "doctest" => "Python doctest",
        "phpunit" => "PHPUnit",
        "composer" => "Composer",
        "make" => "Make",
        "cmake" => "CMake",
        "just" => "Just",
        "sbt" => "sbt Task",
        "compound" => "Compound",
        "spring-boot" => "Spring Boot",
        "java-file" => "Java Single File",
        "kotlinc" => "Kotlin Single File",
        "native" => "Native Executable",
        "php" => "PHP",
        "r" => "R",
        "scala-cli" => "Scala CLI",
        "kotlin" => "Kotlin Script",
        "" => "Other",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    let mut chars = kind.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Groups by type, keeping the order of the list within and across the groups.
pub fn groups(configs: &[RunConfig]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for config in configs {
        match out.iter_mut().find(|g| g.kind == config.kind) {
            Some(group) => group.configs.push(config.clone()),
            None => out.push(Group {
                kind: config.kind.clone(),
                label: kind_label(&config.kind),
                configs: vec![config.clone()],
            }),
        }
    }
    out
}

/// IDEA's Sort Configurations: the saved configurations of the type and folder of `like` by name, or those outside
/// folders of every type when it is `None`. Detected ones keep their place. `None` when the order is right already.
pub fn sorted(configs: &[RunConfig], like: Option<&RunConfig>) -> Option<Vec<RunConfig>> {
    let mut lists: Vec<(&str, Vec<usize>)> = Vec::new();
    for (i, c) in configs.iter().enumerate() {
        let takes = match like {
            Some(like) => c.kind == like.kind && c.extras.folder == like.extras.folder,
            None => c.extras.folder.is_none(),
        };
        if c.detected || !takes {
            continue;
        }
        match lists.iter_mut().find(|(kind, _)| *kind == c.kind) {
            Some((_, slots)) => slots.push(i),
            None => lists.push((&c.kind, vec![i])),
        }
    }
    let mut order: Vec<usize> = (0..configs.len()).collect();
    for (_, slots) in lists {
        let mut by_name = slots.clone();
        by_name.sort_by_cached_key(|&i| configs[i].name.to_lowercase());
        for (slot, from) in slots.into_iter().zip(by_name) {
            order[slot] = from;
        }
    }
    let moved = order.iter().enumerate().any(|(i, from)| i != *from);
    moved.then(|| order.into_iter().map(|i| configs[i].clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(name: &str, kind: &str) -> RunConfig {
        RunConfig {
            id: format!("user:{name}"),
            name: name.into(),
            kind: kind.into(),
            command: "x".into(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    fn names(configs: &[RunConfig]) -> Vec<&str> {
        configs.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn groups_follow_the_order_of_the_list() {
        let list = [config("dev", "npm"), config("run", "cargo"), config("build", "npm"), config("x", "gizmo")];
        let groups = groups(&list);
        let shown: Vec<_> = groups.iter().map(|g| (g.label.as_str(), names(&g.configs))).collect();
        assert_eq!(shown, [("npm", vec!["dev", "build"]), ("Cargo", vec!["run"]), ("Gizmo", vec!["x"])]);
    }

    #[test]
    fn sorting_orders_the_list_of_the_chosen_configuration_only() {
        let mut detected = config("a", "npm");
        detected.detected = true;
        let mut filed = config("0", "npm");
        filed.extras.folder = Some("Servers".into());
        let list = [config("web", "npm"), config("z", "go"), detected, filed, config("Api", "npm"), config("b", "go")];
        let by_npm = sorted(&list, Some(&list[0])).unwrap();
        assert_eq!(names(&by_npm), ["Api", "z", "a", "0", "web", "b"]);
        let all = sorted(&list, None).unwrap();
        assert_eq!(names(&all), ["Api", "b", "a", "0", "web", "z"]);
        assert!(sorted(&all, None).is_none(), "a sorted list is not saved again");
    }
}
