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
    // `key_exchanges.wrapped_secret` holds a key exchange's shared key only as
    // ChaCha20-Poly1305 ciphertext under the wallet's wrapping key, which the
    // host keeps in its secure store and never in this file: the `.db` alone
    // opens nothing, and the shared key moves no funds (SECRETS.md,
    // "Key exchange secrets, stored wrapped").
    "wrapped_secret",
    "WrappedKeyExchangeSecret",
    "wrapped secret",
    // `privateContactRequestV2` is the name of a DashPay document type, which
    // is private in the sense that its entries are encrypted on chain. Its
    // table, `private_contact_requests_v2`, holds what an identity opened: a
    // contact request's account reference, label, auto-accept proof and
    // payment destinations, and no key (SECRETS.md, "Key exchange secrets,
    // stored wrapped").
    "private_contact_requests_v2",
    "PrivateContactRequestV2",
    "PRIVATE_CONTACT_REQUEST_V2",
];

/// Substrings that keep a line from being allow-listed, whatever it also
/// contains: an allow-listed name inside a forbidden one (`wrapped_secret`
/// inside `unwrapped_secret`) is still reported.
const NEVER_ALLOWLISTED: &[&str] = &["unwrapped"];

fn line_is_allowlisted(line: &str) -> bool {
    !NEVER_ALLOWLISTED.iter().any(|needle| line.contains(needle))
        && ALLOWLIST.iter().any(|needle| line.contains(needle))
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
            let lower = line.to_ascii_lowercase();
            for needle in FORBIDDEN {
                if lower.contains(needle) && !line_is_allowlisted(line) {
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
