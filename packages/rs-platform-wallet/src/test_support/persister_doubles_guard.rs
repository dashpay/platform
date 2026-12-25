//! Keeps hand-written persisters out of the crate's tests.
//!
//! A test that needs a persister takes one from
//! [`test_support`](crate::test_support): [`NoopTestPersister`] when nothing
//! is read back, [`RecordingPersister`] to read what was stored or to make a
//! store, a write or a load fail, [`GatedPersister`] to hold a write. A copy
//! written beside the test has to be changed with every change to the trait,
//! and chooses for itself what a backend attests and when a store is durable.
//!
//! The test below counts the implementations of the persistence trait in each
//! source file outside `test_support` and compares the counts with
//! [`ALLOWED`].
//!
//! [`NoopTestPersister`]: crate::test_support::NoopTestPersister
//! [`RecordingPersister`]: crate::test_support::RecordingPersister
//! [`GatedPersister`]: crate::test_support::GatedPersister

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The trait whose implementations are counted.
const TRAIT_NAME: &str = "PlatformWalletPersistence";

/// The files that may implement the trait, how many times, and why the shared
/// persisters do not serve there. Paths are relative to the crate.
const ALLOWED: &[(&str, usize, &str)] = &[
    (
        "src/changeset/core_bridge/tests.rs",
        1,
        "probes what the bridge asks of a backend that attests capabilities",
    ),
    (
        "src/changeset/flush_ledger/tests.rs",
        6,
        "flushes that fail, panic or observe the ledger from inside the flush",
    ),
    (
        "src/changeset/traits.rs",
        3,
        "minimal implementations that test the trait's own defaults",
    ),
    (
        "src/manager/load/funding_pool_load_tests.rs",
        1,
        "a load that hands back a prepared wallet",
    ),
    (
        "src/manager/load/idempotent_load_tests.rs",
        4,
        "prepared and failing loads, plus history backfill tracking missing bodies and completion across loads",
    ),
    (
        "src/manager/load/masternode_collateral_load_tests.rs",
        1,
        "loads that hand back a prepared wallet or fail",
    ),
    (
        "src/manager/load/private_payment_hold_tests.rs",
        1,
        "loads that hand back a prepared wallet or fail",
    ),
    (
        "src/manager/load/tests.rs",
        3,
        "loads that hand back a prepared wallet or fail",
    ),
    (
        "src/manager/startup/tests.rs",
        2,
        "backends that restore a wallet at startup",
    ),
    (
        "src/manager/tests.rs",
        4,
        "flushes that fail or are overtaken, and a watermark read after release",
    ),
    (
        "src/manager/wallet_lifecycle/persister_error_tests.rs",
        2,
        "a store that fails by changeset content, and one that races SPV",
    ),
    (
        "src/masternode/tracked/tests.rs",
        1,
        "keeps the tracked masternode set",
    ),
    (
        "src/wallet/asset_lock/build/tests.rs",
        4,
        "stores parked at a barrier, and transaction record lookups",
    ),
    (
        "src/wallet/asset_lock/funded_lock_tests.rs",
        1,
        "refuses only the invitation record",
    ),
    (
        "src/wallet/asset_lock/orchestration/tests.rs",
        1,
        "a transaction record lookup that fails",
    ),
    (
        "src/wallet/asset_lock/sync/proof/tests.rs",
        3,
        "transaction record lookups that answer or fail",
    ),
    (
        "src/wallet/asset_lock/sync/recovery/tests.rs",
        1,
        "a record lookup interleaved with a store",
    ),
    (
        "src/wallet/identity/network/balance/tests.rs",
        1,
        "a backend with every durability mode, for the balance write",
    ),
    (
        "src/wallet/identity/network/dpns_marketplace/tests.rs",
        1,
        "answers the DPNS name state lookup from what it stored",
    ),
    (
        "src/wallet/identity/network/invitation/tests.rs",
        2,
        "a buffer drained by another flush",
    ),
    (
        "src/wallet/identity/network/lagging_fetch_tests.rs",
        1,
        "refuses stores over the signing-key store",
    ),
    (
        "src/wallet/identity/network/payments/tests.rs",
        8,
        "hosts that reload what they stored, sequence writes or park a store",
    ),
    (
        "src/wallet/identity/network/pending_crypto_tests.rs",
        1,
        "runs a check from inside the store",
    ),
    (
        "src/wallet/identity/network/private_contact_requests/tests.rs",
        5,
        "backends that attest the private contact scan state and reload it",
    ),
    (
        "src/wallet/identity/network/registration/tests.rs",
        1,
        "refuses only identity rows",
    ),
    (
        "src/wallet/identity/state/manager/lifecycle/tests.rs",
        1,
        "fails a set number of stores after a set number of successes",
    ),
    (
        "src/wallet/outpoint_locks/tests.rs",
        1,
        "records only the outpoint locks of a changeset",
    ),
    (
        "src/wallet/persister.rs",
        1,
        "the no-op persister of a standalone wallet",
    ),
    (
        "src/wallet/persister/tests.rs",
        23,
        "the flush races of the wallet persister's own tests, and recipient assignments a backend refuses before or after committing its buffer",
    ),
    (
        "src/wallet/platform_addresses/lock_order_tests.rs",
        1,
        "counts stores under the address lock",
    ),
    (
        "src/wallet/platform_addresses/p2pqkh/wallet_tests.rs",
        2,
        "keeps P2PQKH addresses and implements the store-side reset",
    ),
    (
        "src/wallet/platform_addresses/scan_model_tests.rs",
        1,
        "the model store of the scan model test",
    ),
    (
        "src/wallet/shielded/cancelled_scan_tests.rs",
        1,
        "records only the shielded part of a changeset",
    ),
    (
        "src/wallet/shielded/coordinator/tests.rs",
        1,
        "runs a hook from inside the store",
    ),
    (
        "src/wallet/shielded/fund_from_asset_lock/tests.rs",
        1,
        "a recorder that attests capabilities and commits inline",
    ),
    (
        "src/wallet/shielded/viewing_key_bind_tests.rs",
        1,
        "a recorder that attests the viewing key capabilities",
    ),
    (
        "src/wallet/shielded/wallet_drain_tests.rs",
        1,
        "answers transaction record lookups from what it stored",
    ),
    (
        "tests/spv_sync.rs",
        1,
        "an integration test, built without `test_support`",
    ),
];

/// Every `.rs` file under `directory`, the shared persisters' own files left
/// out. A directory or an entry that cannot be read fails the test: a subtree
/// left out would pass unchecked.
fn rust_files(directory: &Path, found: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("cannot list {}: {error}", directory.display()));
    for entry in entries {
        let path = entry
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", directory.display()))
            .path();
        if path.is_dir() {
            if !path.ends_with("src/test_support") {
                rust_files(&path, found);
            }
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && !path.ends_with("src/test_support.rs")
        {
            found.push(path);
        }
    }
}

/// `source` without its line comments.
fn without_line_comments(source: &str) -> String {
    source
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether `token` is the name `trait_name`, with or without a path before it.
fn names_the_trait(token: &str, trait_name: &str) -> bool {
    token == trait_name
        || token
            .strip_suffix(trait_name)
            .is_some_and(|path| path.ends_with("::"))
}

/// How many times `source` implements `trait_name`. Counted over the tokens that
/// whitespace separates, line comments removed, so that neither the layout of
/// an `impl` header nor a path before the trait's name changes the count.
///
/// An implementation inside a block comment or a string literal is counted
/// too. That errs towards a failure the author sees; taking those out without
/// a lexer could hide an implementation behind a `/*` in a string.
fn implementations(source: &str, trait_name: &str) -> usize {
    let code = without_line_comments(source);
    let tokens: Vec<&str> = code.split_whitespace().collect();
    tokens
        .windows(2)
        .filter(|pair| names_the_trait(pair[0], trait_name) && pair[1] == "for")
        .count()
}

/// How many times `source` imports `trait_name` under another name, which would
/// let an implementation go uncounted. `as _` names nothing and is left out.
///
/// Counted over identifiers, not over the tokens that whitespace separates:
/// in `{Trait as Name, Other}` the brace is written against the trait's name.
fn renamed_imports(source: &str, trait_name: &str) -> usize {
    let code = without_line_comments(source);
    let identifiers: Vec<&str> = code
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .filter(|identifier| !identifier.is_empty())
        .collect();
    identifiers
        .windows(3)
        .filter(|triple| triple[0] == trait_name && triple[1] == "as" && triple[2] != "_")
        .count()
}

#[test]
fn should_count_an_implementation_however_it_is_written() {
    let header = ["impl", TRAIT_NAME, "for", "Plain", "{}"].join(" ");
    let qualified = format!("impl crate::changeset::{TRAIT_NAME}\n    for Qualified {{}}");
    let generic = format!("impl<P: {TRAIT_NAME}> {TRAIT_NAME} for Wrapper<P> {{}}");
    let commented = format!("/// An `impl {TRAIT_NAME} for Example` in a comment.");
    let bound = format!("fn take<P: {TRAIT_NAME}>(persister: P) {{ for _ in 0..1 {{}} }}");

    assert_eq!(implementations(&header, TRAIT_NAME), 1);
    assert_eq!(implementations(&qualified, TRAIT_NAME), 1);
    assert_eq!(implementations(&generic, TRAIT_NAME), 1);
    assert_eq!(implementations(&commented, TRAIT_NAME), 0);
    assert_eq!(implementations(&bound, TRAIT_NAME), 0);
}

#[test]
fn should_count_an_import_that_renames_the_trait() {
    let renamed = format!("use crate::changeset::{TRAIT_NAME} as Persistence;");
    let grouped = format!("use crate::changeset::{{ClientStartState, {TRAIT_NAME} as P}};");
    let leading = format!("use crate::changeset::{{{TRAIT_NAME} as P, ClientStartState}};");
    let nested = format!("use crate::{{changeset::{{{TRAIT_NAME} as P}}, wallet::Wallet}};");
    let anonymous = format!("use crate::changeset::{TRAIT_NAME} as _;");
    let grouped_anonymous = format!("use crate::changeset::{{{TRAIT_NAME} as _, Other}};");
    let cast = format!("<P as {TRAIT_NAME}>::store(&persister, id, changeset)");
    let plain = format!("use crate::changeset::{TRAIT_NAME};");

    assert_eq!(renamed_imports(&renamed, TRAIT_NAME), 1);
    assert_eq!(renamed_imports(&grouped, TRAIT_NAME), 1);
    assert_eq!(renamed_imports(&leading, TRAIT_NAME), 1);
    assert_eq!(renamed_imports(&nested, TRAIT_NAME), 1);
    assert_eq!(renamed_imports(&anonymous, TRAIT_NAME), 0);
    assert_eq!(renamed_imports(&grouped_anonymous, TRAIT_NAME), 0);
    assert_eq!(renamed_imports(&cast, TRAIT_NAME), 0);
    assert_eq!(renamed_imports(&plain, TRAIT_NAME), 0);
}

/// What is wrong with where `trait_name` is implemented: a file that implements it and is not
/// in `allowed`, a count that differs from the allowed one, or an import that hides one.
pub(super) fn problems_with(
    trait_name: &str,
    allowed_files: &[(&str, usize, &str)],
) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("tests"), &mut files);
    assert!(!files.is_empty(), "no source file found under {root:?}");

    let mut found = BTreeMap::new();
    let mut problems = Vec::new();
    for file in files {
        let source = fs::read_to_string(&file)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", file.display()));
        let relative = file.strip_prefix(root).expect("the file is in the crate");
        let name = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if renamed_imports(&source, trait_name) > 0 {
            problems.push(format!(
                "{name} imports {trait_name} under another name, which hides an implementation \
                 from this count: import it by its own name"
            ));
        }
        let count = implementations(&source, trait_name);
        if count > 0 {
            found.insert(name, count);
        }
    }

    for (file, count) in &found {
        match allowed_files.iter().find(|(allowed, _, _)| allowed == file) {
            None => problems.push(format!(
                "{file} implements {trait_name} {count} time(s) and is not in the list"
            )),
            Some((_, allowed, _)) if count > allowed => problems.push(format!(
                "{file} implements {trait_name} {count} times, and the list allows {allowed}"
            )),
            Some((_, allowed, _)) if count < allowed => problems.push(format!(
                "{file} implements {trait_name} {count} time(s) now: lower its number in the \
                 list from {allowed}"
            )),
            Some(_) => {}
        }
    }
    for (file, _, _) in allowed_files {
        if !found.contains_key(*file) {
            problems.push(format!(
                "{file} no longer implements {trait_name}: remove it from the list"
            ));
        }
    }
    problems
}

#[test]
fn should_implement_the_persistence_trait_only_in_the_allowed_files() {
    let problems = problems_with(TRAIT_NAME, ALLOWED);

    assert!(
        problems.is_empty(),
        "A test persister was written by hand, or the list of allowed ones is out of date:\n  \
         {}\n\
         Use the persisters in `src/test_support` (`NoopTestPersister`, `RecordingPersister`, \
         `GatedPersister`), adding a general switch there if one is missing. Only when a test \
         needs a backend they cannot express, add the file and its count to `ALLOWED` in \
         `src/test_support/persister_doubles_guard.rs`, with the reason.",
        problems.join("\n  ")
    );
}
