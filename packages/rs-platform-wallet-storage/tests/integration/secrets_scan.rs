#![allow(clippy::field_reassign_with_default)]

//! Schema-file substring scan for forbidden secret-material tokens
//! (the load-bearing test for the NFR-10 / SECRETS.md boundary).
//!
//! The persister never stores mnemonics / seeds / private keys.
//! This test grep-scans every file under `src/sqlite/schema/` and
//! `migrations/` for ASCII substrings associated with secret material.
//! A new column, blob field, or comment that uses `private`,
//! `mnemonic`, `seed`, `xpriv`, or `secret` breaks the test, forcing
//! the author to rename or add an allow-list entry with rationale.
//!
//! Scope and blind spots: this is a column/comment NAMING scan, not a
//! value-content scan — it cannot see the bytes a serialized value
//! carries. Value-level safety is a separate guarantee via the sealed
//! `PersistableBlob` trait in `src/sqlite/schema/blob.rs`. Files outside
//! `schema/` define no columns and are not scanned; `src/secrets/` is
//! exempt by design and covered by its own `tests/integration/secrets_guard.rs`.
//! Legitimate uses inside doc comments are allow-listed via `ALLOWLIST`.

use std::path::Path;

const FORBIDDEN: &[&str] = &["private", "mnemonic", "seed", "xpriv", "secret"];

/// Doc-comment / identifier substrings we deliberately want to
/// permit even though they contain a forbidden token. Keep this list
/// tiny — each entry is a string that must appear verbatim in the
/// offending line for it to be ignored.
const ALLOWLIST: &[&str] = &[
    // `IdentityPublicKey` blob column carries only PUBLIC material;
    // the doc comment says so explicitly. Allow-listing the phrase
    // means future contributors can still surface the boundary.
    "PUBLIC material only",
    "No private bytes",
    "no private key",
    "private-key bytes",
    "public_key_blob",
    "public material",
    "do not derive private keys",
    "private keys are NOT",
];

/// Names that hold a forbidden token without being secret material. Unlike an
/// [`ALLOWLIST`] phrase, a name exempts only itself, and only as a whole
/// identifier: the rest of its line is still scanned, and so is a longer name
/// holding it (`not_wrapped_secret`).
const ALLOWED_NAMES: &[&str] = &[
    // `key_exchanges.wrapped_secret` holds a key exchange's shared key only as
    // ChaCha20-Poly1305 ciphertext under the wallet's wrapping key, which the
    // host keeps in its secure store and never in this file: the `.db` alone
    // opens nothing, and the shared key moves no funds (SECRETS.md,
    // "Key exchange secrets, stored wrapped").
    "wrapped_secret",
    "WrappedKeyExchangeSecret",
    "wrapped secret",
    "wrapped secrets",
    // `privateContactRequestV2` is the name of a DashPay document type, which
    // is private in the sense that its entries are encrypted on chain. Its
    // table, `private_contact_requests_v2`, holds what an identity opened: a
    // contact request's account reference, label, auto-accept proof and
    // payment destinations, and no key (SECRETS.md, "Key exchange secrets,
    // stored wrapped").
    "privateContactRequestV2",
    "private_contact_requests_v2",
    "PrivateContactRequestV2",
    "PrivateContactRequestV2Contents",
    "StoredPrivateContactRequestV2",
    "PRIVATE_CONTACT_REQUEST_V2",
    "PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS",
    "PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN",
];

/// Substrings that keep a line from being allow-listed, whatever it also
/// contains: an allow-listed name inside a forbidden one (`wrapped_secret`
/// inside `unwrapped_secret`) is still reported.
const NEVER_ALLOWLISTED: &[&str] = &["unwrapped"];

/// The forbidden tokens the scan reports in `line`: none on a line an
/// [`ALLOWLIST`] phrase exempts, otherwise those left once the
/// [`ALLOWED_NAMES`] are taken out of it. A line holding a never-allow-listed
/// name is read whole.
fn forbidden_in(line: &str) -> Vec<&'static str> {
    let never = NEVER_ALLOWLISTED.iter().any(|needle| line.contains(needle));
    if !never && ALLOWLIST.iter().any(|needle| line.contains(needle)) {
        return Vec::new();
    }
    let rest = if never {
        line.to_string()
    } else {
        ALLOWED_NAMES
            .iter()
            .fold(line.to_string(), |rest, name| without_name(&rest, name))
    };
    let lower = rest.to_ascii_lowercase();
    FORBIDDEN
        .iter()
        .copied()
        .filter(|needle| lower.contains(needle))
        .collect()
}

/// `line` with each occurrence of `name` that stands as a whole identifier
/// taken out. One a letter, digit or `_` touches on either side is part of a
/// longer name and stays.
fn without_name(line: &str, name: &str) -> String {
    let is_identifier = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut rest = String::with_capacity(line.len());
    let mut from = 0;
    while let Some(found) = line[from..].find(name) {
        let start = from + found;
        let end = start + name.len();
        let longer = line[..start].chars().next_back().is_some_and(is_identifier)
            || line[end..].chars().next().is_some_and(is_identifier);
        rest.push_str(&line[from..start]);
        rest.push_str(if longer { name } else { " " });
        from = end;
    }
    rest.push_str(&line[from..]);
    rest
}

fn scan_dir(dir: &Path, offenders: &mut Vec<String>) {
    // Fail loudly on a missing/unreadable scan root — a directory
    // rename or build-script bug that points the scanner at a
    // non-existent path must NOT degrade this security guardrail into a
    // silent no-op.
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| {
        panic!(
            "secrets-scan: scan root `{}` is unreadable ({e}); this guardrail \
             requires every configured root to exist — update the call sites \
             or fix the path",
            dir.display()
        )
    });
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            scan_dir(&p, offenders);
            continue;
        }
        if !p
            .extension()
            .is_some_and(|e| e == "rs" || e == "sql" || e == "md")
        {
            continue;
        }
        // Skip the test file itself; it intentionally lists the
        // forbidden tokens.
        if p.file_name().and_then(|s| s.to_str()) == Some("secrets_scan.rs") {
            continue;
        }
        let body = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(_) => continue,
        };
        for (idx, line) in body.lines().enumerate() {
            for needle in forbidden_in(line) {
                offenders.push(format!(
                    "{}:{}: contains `{needle}` — {}",
                    p.display(),
                    idx + 1,
                    line.trim()
                ));
            }
        }
    }
}

/// An allowed name exempts only itself: a forbidden token elsewhere on its
/// line is reported, and so is a longer name holding it.
#[test]
fn should_exempt_only_the_allowed_name_of_a_line() {
    assert!(forbidden_in("    wrapped_secret BLOB NOT NULL,").is_empty());
    assert_eq!(forbidden_in("seed TEXT, wrapped_secret BLOB"), vec!["seed"]);
    assert_eq!(forbidden_in("unwrapped_secret BLOB"), vec!["secret"]);
    assert_eq!(forbidden_in("not_wrapped_secret BLOB"), vec!["secret"]);
    assert_eq!(forbidden_in("wrapped_secret_key BLOB"), vec!["secret"]);
    assert_eq!(forbidden_in("WrappedKeyExchangeSecrets"), vec!["secret"]);
    assert!(forbidden_in("/// exchanges added, wrapped secrets replaced").is_empty());
    assert_eq!(
        forbidden_in("WrappedKeyExchangeSecret, mnemonic"),
        vec!["mnemonic"]
    );
}

#[test]
fn no_secret_substrings_in_schema_or_migrations() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut offenders = Vec::new();
    // `src/sqlite/schema` (SQLite-backend column definitions and blob
    // encoders) and `migrations/` (refinery DDL) are the entire
    // persistence surface for non-secret material. `src/secrets/` is
    // exempt by design — that submodule legitimately mentions
    // `private`, `mnemonic`, `seed`; its own `secrets_guard.rs` test
    // covers it.
    scan_dir(&manifest.join("src/sqlite/schema"), &mut offenders);
    scan_dir(&manifest.join("migrations"), &mut offenders);
    assert!(
        offenders.is_empty(),
        "forbidden secret-material tokens found in schema files (see SECRETS.md):\n{}",
        offenders.join("\n")
    );
}
