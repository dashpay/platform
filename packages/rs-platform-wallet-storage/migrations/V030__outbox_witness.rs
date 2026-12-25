//! The signed sidecar must survive a restart. Existing attempts are legacy.
pub fn migration() -> String {
    "ALTER TABLE outbox_attempts ADD COLUMN witness BLOB;".to_string()
}
