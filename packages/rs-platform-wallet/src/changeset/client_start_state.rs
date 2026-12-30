//! Snapshot returned by [`PlatformWalletPersistence::load`] so the platform
//! wallet can boot without re-syncing from scratch.
//!
//! [`PlatformWalletPersistence::load`]: crate::changeset::PlatformWalletPersistence::load

use std::collections::BTreeMap;

use dpp::prelude::Identifier;

use crate::changeset::changeset::PrivateContactRequestsPosition;
use crate::changeset::client_wallet_start_state::ClientWalletStartState;
use crate::changeset::platform_address_sync_start_state::PlatformAddressSyncStartState;
#[cfg(feature = "shielded")]
use crate::changeset::shielded_sync_start_state::ShieldedSyncStartState;
use crate::wallet::platform_wallet::WalletId;

/// Snapshot of everything a persister hands back on
/// [`PlatformWalletPersistence::load`](crate::changeset::PlatformWalletPersistence::load)
/// so the platform wallet can boot without re-syncing from scratch.
#[derive(Debug, Default)]
pub struct ClientStartState {
    /// Restored platform-address provider state per wallet — each value is passed directly to
    /// [`PlatformPaymentAddressProvider::from_persisted`](crate::wallet::platform_addresses::PlatformPaymentAddressProvider::from_persisted)
    /// so the provider can skip a full rescan.
    pub platform_addresses: BTreeMap<WalletId, PlatformAddressSyncStartState>,
    /// Per-wallet startup slices (UTXOs and unused asset locks, each
    /// bucketed by account index).
    pub wallets: BTreeMap<WalletId, ClientWalletStartState>,
    /// Restored shielded sub-wallet state — per-`SubwalletId`
    /// notes + sync watermarks.
    #[cfg(feature = "shielded")]
    pub shielded: ShieldedSyncStartState,
    /// The private contact request scan state records
    /// (`ContactChangeSet::private_contact_requests_positions`) the backend kept for wallets it
    /// does not return in [`Self::wallets`], keyed by wallet id, then owner identity: those of a
    /// removed wallet whose marker (`PrivateContactRequestsPosition::private_payments_unresolved`)
    /// is set. A backend that removes a wallet keeps each such record until a record stored cleared
    /// for that wallet and owner replaces it, as a private payment it stands for may still execute.
    pub retained_private_contact_scan_states:
        BTreeMap<WalletId, BTreeMap<Identifier, PrivateContactRequestsPosition>>,
    /// Per wallet and identity, the height the incoming credit stream resumes from, as the
    /// last [`IncomingCreditChangeSet`](crate::changeset::IncomingCreditChangeSet) stored it.
    /// An identity without one replays the nodes' replay window, with a gap recorded before
    /// it. Empty for a backend that does not store incoming credits, which is recorded into
    /// not at all.
    pub incoming_credit_resume_heights: BTreeMap<WalletId, BTreeMap<Identifier, u64>>,
}

impl ClientStartState {
    pub fn is_empty(&self) -> bool {
        let core_empty = self.platform_addresses.is_empty()
            && self.wallets.is_empty()
            && self.retained_private_contact_scan_states.is_empty()
            && self.incoming_credit_resume_heights.is_empty();
        #[cfg(feature = "shielded")]
        {
            core_empty && self.shielded.is_empty()
        }
        #[cfg(not(feature = "shielded"))]
        {
            core_empty
        }
    }
}
