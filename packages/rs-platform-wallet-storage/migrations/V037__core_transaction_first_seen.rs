//! Add `core_transactions.first_seen`: when the store first had the transaction, in Unix seconds.
//!
//! The load broadcasts an unconfirmed send again, but not one that the network has had no lock for
//! in two weeks. A record has no time of its own to tell that by.
//!
//! NULL for every row stored before: nothing says how old such a send is, so it stays as it is and
//! is not broadcast again.

pub fn migration() -> String {
    "ALTER TABLE core_transactions ADD COLUMN first_seen INTEGER;".to_string()
}
