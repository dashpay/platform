//! Lean startup snapshot for [`IdentityManager`](crate::wallet::identity::IdentityManager).
//!
//! Mirrors the persistable buckets of `IdentityManager` so persisters can
//! restore and reconcile the snapshot without constructing live handles.

use std::collections::{BTreeMap, HashSet};

use dashcore::Txid;
use dpp::prelude::Identifier;
use key_wallet::managed_account::transaction_record::TransactionRecord;

use crate::changeset::IdentityScanStateEntry;
use crate::wallet::identity::network::sent_payment_status_for_record;
use crate::wallet::identity::{
    ManagedIdentity, PaymentDirection, PaymentStatus, RegistrationIndex,
};
use crate::wallet::platform_wallet::WalletId;

/// Restored [`IdentityManager`](crate::wallet::identity::IdentityManager)
/// state carried in [`ClientWalletStartState`](crate::changeset::ClientWalletStartState).
///
/// Two-bucket shape — see
/// [`IdentityManager`](crate::wallet::identity::IdentityManager) for
/// the layout rationale.
#[derive(Debug, Default)]
pub struct IdentityManagerStartState {
    /// Observed identities the client doesn't own keys for, keyed by
    /// identity id.
    pub out_of_wallet_identities: BTreeMap<Identifier, ManagedIdentity>,
    /// Wallet-owned identities, outer-keyed by wallet id and
    /// inner-keyed by BIP-9 registration index.
    pub wallet_identities: BTreeMap<WalletId, BTreeMap<RegistrationIndex, ManagedIdentity>>,
    /// Per-wallet verdict of the last gap-limit identity scan.
    ///
    /// An absent entry means "no verdict was restored", which is NOT the same
    /// as a complete scan — a host that does not persist the verdict yet, and
    /// a wallet whose first scan has not run, both land here. Absence
    /// therefore preserves the existing warm-launch behaviour rather than
    /// claiming a guarantee nobody made; only a restored `complete: false`
    /// forces a rescan. See [`IdentityScanStateEntry`].
    pub scan_states: BTreeMap<WalletId, IdentityScanStateEntry>,
}

impl IdentityManagerStartState {
    /// A legacy identity snapshot can still say Confirmed after its
    /// transaction lost its only evidence of finality. Reopen just those
    /// sends for reconciliation. Missing history says nothing about a send.
    pub fn reconcile_sent_payment_finality(&mut self, records: &[TransactionRecord]) {
        let pending: HashSet<_> = records
            .iter()
            .filter(|record| sent_payment_status_for_record(record) == PaymentStatus::Pending)
            .map(|record| record.txid)
            .collect();
        if pending.is_empty() {
            return;
        }
        for managed in self
            .wallet_identities
            .values_mut()
            .flat_map(BTreeMap::values_mut)
            .chain(self.out_of_wallet_identities.values_mut())
        {
            for (id, payment) in managed.dashpay_payments_mut() {
                if payment.direction == PaymentDirection::Sent
                    && payment.status == PaymentStatus::Confirmed
                    && id.parse::<Txid>().is_ok_and(|txid| pending.contains(&txid))
                {
                    payment.status = PaymentStatus::Pending;
                }
            }
        }
    }

    /// Drop the private contact request scan state every restored identity
    /// carries (its read position and its contacts' shielded addresses), as a
    /// load does for a backend that does not attest
    /// [`PRIVATE_CONTACT_REQUEST_SCAN_STATE`](crate::changeset::PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE):
    /// nothing keeps such a backend's copy current, so the store is read from
    /// its start. A restored hold on an unresolved private payment is kept
    /// (`ManagedIdentity::forget_private_contact_scan_state`).
    pub(crate) fn forget_private_contact_scan_state(&mut self) {
        for managed in self
            .wallet_identities
            .values_mut()
            .flat_map(BTreeMap::values_mut)
            .chain(self.out_of_wallet_identities.values_mut())
        {
            managed.forget_private_contact_scan_state();
        }
    }
}
