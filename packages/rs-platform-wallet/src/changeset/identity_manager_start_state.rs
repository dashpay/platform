//! Lean startup snapshot for [`IdentityManager`](crate::wallet::identity::IdentityManager).

use std::collections::BTreeMap;

use dpp::prelude::Identifier;

use crate::changeset::IdentityScanStateEntry;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::identity::RegistrationIndex;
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
    pub scan_states: BTreeMap<WalletId, IdentityScanStateEntry>,
}

impl IdentityManagerStartState {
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
