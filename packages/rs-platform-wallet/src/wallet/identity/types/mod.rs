//! Identity-domain data types.
//!
//! Pure data — no logic, no mutations, no network. Split into:
//! - top-level: identity-only types
//! - `dashpay/`: types specific to the DashPay contract (contacts,
//!   requests, profile, payments).

pub mod block_time;
pub mod dashpay;
pub mod key_storage;
pub mod withdrawal_outcome;

pub use block_time::BlockTime;
pub use dashpay::{
    normalize_persisted_profile, ContactProfileEntry, ContactRequest, DashPayProfile,
    DashpayAddressMatch, EstablishedContact, PaymentAddressUpdate, PaymentDirection, PaymentEntry,
    PaymentStatus, ProfileUpdate,
};
pub use key_storage::{DpnsFetch, DpnsNameInfo, IdentityStatus, KeyStorage, PrivateKeyData};
pub use withdrawal_outcome::WithdrawalOutcome;
