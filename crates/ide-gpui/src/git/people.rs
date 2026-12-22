//! The people of the Git Log's User filter: author identities that share an email or a full name are one person.

use std::collections::{HashMap, HashSet};

/// `Name <email>` split in two; an identity without an address has an empty email.
fn parse(identity: &str) -> (&str, &str) {
    let identity = identity.trim();
    match identity.strip_suffix('>').and_then(|s| s.split_once('<')) {
        Some((name, email)) => (name.trim(), email.trim()),
        None => (identity, ""),
    }
}

/// What ties identities to one person: the email, case aside, and a full name compared without case, spaces or
/// punctuation (`Ann Lee`, `ann.lee`, `AnnLee`). A one-word name ties nothing: two people often share it.
fn keys((name, email): (&str, &str)) -> Vec<String> {
    let mut keys = Vec::new();
    if email.contains('@') {
        keys.push(format!("e:{}", email.to_lowercase()));
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let camel = name.chars().zip(name.chars().skip(1)).any(|(a, b)| a.is_lowercase() && b.is_uppercase());
    if words.len() > 1 || camel {
        keys.push(format!("n:{}", words.concat().to_lowercase()));
    }
    if email.is_empty() {
        keys.push(format!("s:{}", name.to_lowercase()));
    }
    keys
}

/// The identities of a person, each with its place in the history, and the keys that tie them.
type Person<'a> = (Vec<(usize, &'a str)>, HashSet<String>);

/// `identities` (newest first) grouped by person; each group and the groups' members are newest first too.
fn group<'a>(identities: impl IntoIterator<Item = &'a str>) -> Vec<Vec<&'a str>> {
    let mut seen = HashSet::new();
    // Groups by index; one joined into another is left empty.
    let mut groups: Vec<Person> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for identity in identities.into_iter().map(str::trim).filter(|i| !i.is_empty()) {
        if !seen.insert(identity) {
            continue;
        }
        let own = keys(parse(identity));
        let joined: HashSet<usize> = own.iter().filter_map(|k| by_key.get(k).copied()).collect();
        let mut new = (vec![(seen.len(), identity)], own.into_iter().collect::<HashSet<_>>());
        for i in joined {
            let (members, keys) = std::mem::take(&mut groups[i]);
            new.0.extend(members);
            new.1.extend(keys);
        }
        by_key.extend(new.1.iter().map(|k| (k.clone(), groups.len())));
        groups.push(new);
    }
    let sorted = groups.into_iter().filter(|(members, _)| !members.is_empty()).map(|(mut members, _)| {
        members.sort();
        members.into_iter().map(|(_, m)| m).collect()
    });
    sorted.collect()
}

/// The people of `identities` (newest first), each shown as the identity they used last, by name.
pub fn labels<'a>(identities: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut labels: Vec<String> = group(identities).iter().map(|g| g[0].to_owned()).collect();
    labels.sort_by_cached_key(|l| l.to_lowercase());
    labels
}

/// The other identities of the person `picked` names.
pub fn others<'a>(picked: &str, identities: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let own = keys(parse(picked));
    group(identities)
        .into_iter()
        .filter(|g| g.iter().any(|m| keys(parse(m)).iter().any(|k| own.contains(k))))
        .flatten()
        .filter(|m| *m != picked)
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITIES: [&str; 9] = [
        "Alex Martin <alex.martin@example.com>",
        "alex.martin <alex.martin@example.com>",
        "Alex MARTIN <alex@old.example>",
        "AlexMartin <amartin@older.example>",
        "Chris Lee <chris@example.com>",
        "Alex <alex@elsewhere.example>",
        "Alex <alex.martin@example.com>",
        "svn-user",
        "<nobody@example.com>",
    ];

    #[test]
    fn each_person_shows_once_as_the_identity_they_used_last() {
        assert_eq!(
            labels(IDENTITIES),
            [
                "<nobody@example.com>",
                "Alex <alex@elsewhere.example>",
                "Alex Martin <alex.martin@example.com>",
                "Chris Lee <chris@example.com>",
                "svn-user",
            ]
        );
        let joined = ["Ann Lee <ann@new.example>", "Ann <ann@old.example>", "Ann LEE <ann@old.example>"];
        assert_eq!(labels(joined), ["Ann Lee <ann@new.example>"], "tied together by an older identity");
    }

    #[test]
    fn a_picked_person_stands_for_all_their_identities() {
        assert_eq!(
            others("Alex Martin <alex.martin@example.com>", IDENTITIES),
            [
                "alex.martin <alex.martin@example.com>",
                "Alex MARTIN <alex@old.example>",
                "AlexMartin <amartin@older.example>",
                "Alex <alex.martin@example.com>",
            ]
        );
        assert!(others("someone", IDENTITIES).is_empty());
    }
}
