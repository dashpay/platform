//! Drop the bincode request records V024 moved into columns.
//!
//! A separate migration because V024's typed step reads the two columns
//! after its SQL has run.
pub fn migration() -> String {
    "ALTER TABLE contacts DROP COLUMN outgoing_request;
     ALTER TABLE contacts DROP COLUMN incoming_request;"
        .to_string()
}
