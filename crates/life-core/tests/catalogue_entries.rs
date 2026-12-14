//! Every entry of the starting catalogue, checked against the engine.

use std::collections::HashSet;
use std::sync::Arc;

use life_core::catalogue::{Catalogue, Entry};
use life_core::grouping::groups;
use life_core::pattern::{Periodic, Verdict, solo};
use life_core::rle;
use life_core::shape::normalize;

/// Spec §6, "Catalogue", in lower case.
const REQUIRED: [&str; 47] = [
    "block",
    "beehive",
    "loaf",
    "boat",
    "tub",
    "pond",
    "ship",
    "long boat",
    "barge",
    "mango",
    "eater 1",
    "aircraft carrier",
    "snake",
    "long barge",
    "long ship",
    "integral sign",
    "shillelagh",
    "hat",
    "paperclip",
    "bi-block",
    "boat-tie",
    "bi-loaf",
    "block on table",
    "tub with tail",
    "boat with tail",
    "beehive with tail",
    "dead spark coil",
    "moose antlers",
    "blinker",
    "toad",
    "beacon",
    "pulsar",
    "pentadecathlon",
    "clock",
    "bipole",
    "quadpole",
    "great on-off",
    "figure eight",
    "tumbler",
    "unix",
    "mold",
    "jam",
    "octagon 2",
    "glider",
    "lwss",
    "mwss",
    "hwss",
];

/// The entry's solo test. Its RLE must be a periodic pattern.
fn periodic(entry: &Entry) -> Arc<Periodic> {
    let cells = rle::parse(&entry.rle)
        .expect("the entry's RLE parses")
        .cells;
    match solo(&normalize(&cells).0) {
        Verdict::Periodic(p) => p,
        Verdict::Other => panic!("{} is not periodic", entry.name),
    }
}

#[test]
fn every_entry_verifies() {
    for entry in Catalogue::builtin().entries() {
        let p = periodic(entry);
        let name = &entry.name;
        assert!(
            p.phases.iter().any(|phase| groups(phase).len() == 1),
            "{name} is several patterns under the independence rule"
        );
        assert_eq!(p.category(), entry.category, "category of {name}");
        assert_eq!(p.period, entry.period, "period of {name}");
        assert_eq!((p.dx, p.dy), (entry.dx, entry.dy), "movement of {name}");
    }
}

#[test]
fn no_duplicate_names_or_shapes() {
    let (mut names, mut keys) = (HashSet::new(), HashSet::new());
    for entry in Catalogue::builtin().entries() {
        assert!(names.insert(entry.name.clone()), "{} twice", entry.name);
        assert!(
            keys.insert(periodic(entry).key.clone()),
            "{} has the shape of an earlier entry",
            entry.name
        );
        assert_eq!(entry.name, entry.name.trim().to_lowercase());
        assert!(!entry.name.is_empty());
    }
}

#[test]
fn required_names_present() {
    let catalogue = Catalogue::builtin();
    let names: HashSet<&str> = catalogue
        .entries()
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    let missing: Vec<&str> = REQUIRED
        .into_iter()
        .filter(|name| !names.contains(name))
        .collect();
    assert!(missing.is_empty(), "missing: {missing:?}");
}

#[test]
fn known_facts() {
    let facts: [(&str, Option<usize>, u32); 24] = [
        ("block", Some(4), 1),
        ("beehive", Some(6), 1),
        ("loaf", Some(7), 1),
        ("boat", Some(5), 1),
        ("tub", Some(4), 1),
        ("pond", Some(8), 1),
        ("ship", Some(6), 1),
        ("bi-block", Some(8), 1),
        ("blinker", Some(3), 2),
        ("toad", Some(6), 2),
        ("beacon", Some(6), 2),
        ("clock", Some(6), 2),
        ("pulsar", Some(48), 3),
        ("jam", None, 3),
        ("mold", None, 4),
        ("octagon 2", None, 5),
        ("unix", None, 6),
        ("figure eight", None, 8),
        ("tumbler", None, 14),
        ("pentadecathlon", None, 15),
        ("glider", Some(5), 4),
        ("lwss", Some(9), 4),
        ("mwss", Some(11), 4),
        ("hwss", Some(13), 4),
    ];
    let catalogue = Catalogue::builtin();
    for (name, cells, period) in facts {
        let entry = catalogue
            .entries()
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("{name} is missing"));
        let p = periodic(entry);
        assert_eq!(p.period, period, "period of {name}");
        if let Some(cells) = cells {
            assert_eq!(p.key.cells().len(), cells, "cells of {name}");
        }
    }
}

#[test]
fn at_least_ninety_entries() {
    assert!(Catalogue::builtin().entries().len() >= 90);
}
