//! A pre-relay drain checkpoint must retain its confirmed payout across restarts.
//! Legacy rows have no known minimum. The lifecycle blob stays byte-identical.
pub fn migration() -> String {
    "ALTER TABLE asset_locks ADD COLUMN minimum_recipient_credits INTEGER;".to_owned()
}
