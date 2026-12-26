//! Check the migration ledger against Mocha declarations and registered Rust cases.
use crate::{
    cases,
    runner::{Requirement, Tier},
};
use regex::Regex;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

const CURRENT_STAGE: u8 = 5;

#[derive(Deserialize)]
struct Manifest {
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    key: String,
    title: String,
    state: String,
    disposition: String,
    reason: Option<String>,
    #[serde(default)]
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    case: String,
    pr: u8,
    #[serde(default)]
    steps: Vec<String>,
}

fn manifest() -> Vec<Entry> {
    toml::from_str::<Manifest>(include_str!("../legacy-manifest.toml"))
        .unwrap()
        .entries
}

// The suite uses one literal title per line and indents nested describe blocks.
fn scan(dir: &Path, rows: &mut BTreeMap<String, (String, String)>) {
    let it = Regex::new(r#"^\s*it(\.skip)?\(\s*['"]((?:\\.|[^'\\])*)['"]\s*([,)])"#).unwrap();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan(&path, rows);
            continue;
        }
        let Some(stem) = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_suffix(".spec.js")
        else {
            continue;
        };
        let mut skipped = None;
        let mut index = 0;
        for line in fs::read_to_string(&path).unwrap().lines() {
            let body = line.trim_start();
            if body.is_empty() || body.starts_with("//") {
                continue;
            }
            let indent = line.len() - body.len();
            if skipped.is_some_and(|n| indent <= n) {
                skipped = None
            }
            if body.starts_with("describe.skip(") && skipped.is_none() {
                skipped = Some(indent)
            }
            if !body.starts_with("it(") && !body.starts_with("it.skip(") {
                // A modifier such as `it.only` would drop out of the ledger unnoticed.
                assert!(!body.starts_with("it."), "unsupported declaration {line}");
                continue;
            }
            let caps = it
                .captures(line)
                .unwrap_or_else(|| panic!("unsupported declaration {line}"));
            let state = if skipped.is_some() || caps.get(1).is_some() {
                "skipped"
            } else if &caps[3] == ")" {
                "pending"
            } else {
                "active"
            };
            index += 1;
            let title = caps[2].replace("\\'", "'").replace("\\\"", "\"");
            assert!(rows
                .insert(format!("{stem}#{index}"), (title, state.into()))
                .is_none());
        }
    }
}

#[test]
fn should_match_every_declaration_in_file_order() {
    let mut rows = BTreeMap::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    scan(&root.join("../platform-test-suite/test"), &mut rows);
    let entries = manifest();
    assert_eq!(entries.len(), 126);
    for entry in entries {
        assert_eq!(
            rows.remove(&entry.key),
            Some((entry.title, entry.state)),
            "{}",
            entry.key
        );
    }
    assert!(rows.is_empty());
}

#[test]
fn should_register_unique_cases_with_consistent_legacy_and_funding() {
    let cases = cases::all();
    let entries = manifest();
    let mut names = HashSet::new();
    let grammar = Regex::new(concat!(
        r"^(platform|identities|contracts|documents|dpns|dashpay|withdrawals|core|streams)::",
        r"([a-z][a-z0-9]*(_[a-z0-9]+)*::)*should_[a-z0-9]+(_[a-z0-9]+)*$"
    ))
    .unwrap();
    assert!(grammar.is_match("documents::index_only::should_read"));
    assert!(!grammar.is_match("documents::Bad::should_read"));
    if CURRENT_STAGE == 5 {
        assert_eq!(cases.len(), 46);
        assert_eq!(cases.iter().filter(|c| c.tier == Tier::Smoke).count(), 15);
    }
    for case in cases {
        assert!(
            grammar.is_match(case.name) && names.insert(case.name),
            "{}",
            case.name
        );
        assert_eq!(
            case.requires.contains(&Requirement::Faucet),
            !case.funding.is_empty() || !case.fixtures.is_empty()
        );
        for key in case.legacy {
            assert!(
                entries
                    .iter()
                    .any(|e| e.key == *key && e.targets.iter().any(|t| t.case == case.name)),
                "{key}"
            );
        }
    }
}

#[test]
fn should_account_for_each_disposition_and_resolve_current_steps() {
    let cases = cases::all();
    let entries = manifest();
    assert!(!entries.is_empty());
    for entry in entries {
        match entry.disposition.as_str() {
            "ported" | "covered" | "replaced" => assert!(!entry.targets.is_empty()),
            "dropped" | "not carried" => assert!(entry.reason.is_some_and(|r| !r.is_empty())),
            other => panic!("unknown disposition {other}"),
        }
        for target in entry.targets {
            assert!((1..=8).contains(&target.pr));
            if target.pr > CURRENT_STAGE {
                continue;
            }
            let case = cases
                .iter()
                .find(|c| c.name == target.case)
                .unwrap_or_else(|| panic!("missing {}", target.case));
            assert!(case.legacy.contains(&entry.key.as_str()), "{}", entry.key);
            for step in target.steps {
                assert!(case.steps.contains(&step.as_str()), "{} {step}", case.name)
            }
        }
    }
}

#[test]
#[should_panic(expected = "unsupported declaration")]
fn should_reject_a_declaration_modifier_the_ledger_cannot_record() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("sample.spec.js"),
        "it.only('should run alone', () => {});\n",
    )
    .unwrap();
    scan(dir.path(), &mut BTreeMap::new());
}
