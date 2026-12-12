//! DashPay contact request lifecycle: send, sync, drain, and accept.

mod accept;
mod drain;
mod send;
mod sync;

#[cfg(test)]
mod tests;

/// The `contactRequest` property carrying the sender's encrypted shielded address.
const ENCRYPTED_SHIELDED_ADDRESS: &str = "encryptedShieldedAddress";

#[cfg(test)]
pub(crate) use crate::wallet::identity::crypto::provider::SeedCryptoProvider;
pub use crate::wallet::identity::crypto::provider::{
    ContactCryptoProvider, ContactInfoOpened, ContactInfoSealed,
};
pub(in crate::wallet::identity::network) use crate::wallet::identity::state::managed_identity::predates;
pub(crate) use drain::budget_spent;
pub(crate) use send::select_own_encryption_key;
#[cfg(test)]
pub(in crate::wallet::identity::network) use send::sent_contact_request_query;
pub use send::AutoAcceptProofSource;
pub(in crate::wallet::identity::network) use send::{
    GatedSigner, PreparedContactRequest, ReplyOutcome, SigningGate,
};
pub use sync::ContactSyncReport;
#[cfg(test)]
pub(in crate::wallet::identity::network) use sync::{
    external_account_needs_rebuild, ingest_sent_sweep,
};
pub(in crate::wallet::identity::network) use sync::{
    ingest_received_requests, ingest_sent_requests, newest_received_per_sender,
    newest_sent_per_recipient, records_or_supersedes, tear_down_stale_external_accounts,
};
