//! Re-apply the historical transaction accounting backfill with credit-aware
//! asset-lock direction.
//!
//! Databases that applied V022 before asset-lock credit ownership was factored
//! into direction kept `Internal` on wallet-funded asset locks whose credits
//! pay a foreign key. The typed step that follows this SQL (`migrations::v026`)
//! re-runs the accounting backfill so upgraded databases match fresh ones.

pub fn migration() -> String {
    "-- V026: re-apply core transaction accounting backfill with credit-aware direction\nSELECT 1;"
        .to_owned()
}
