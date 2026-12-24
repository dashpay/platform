//! Drop every stored InstantSend lock. Builds older than this migration
//! stored locks their SPV client had not verified, and nothing tells those
//! apart from verified ones. Later builds are handed verified locks only.
//!
//! `migrations::v032` then returns the records that carry such a lock to the
//! mempool. They are final again once their lock arrives or they are mined.

pub fn migration() -> String {
    "DELETE FROM core_instant_locks;".to_owned()
}
