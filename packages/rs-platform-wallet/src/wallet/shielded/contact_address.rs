//! The viewing keys a DashPay contact request's shielded address is derived from.

use super::AccountViewingKeys;
use crate::wallet::platform_wallet::{PlatformWallet, WeakPlatformWallet};
use grovedb_commitment_tree::PaymentAddress;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockReadGuard};

/// The bound shielded viewing keys of a wallet, and the wallet that binds more of them. Cloning
/// shares them; the default holds no keys and no wallet.
#[derive(Clone, Default)]
pub(crate) struct ContactShieldedAddresses {
    viewing_keys: Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>,
    running_binds: Arc<RwLock<()>>,
    wallet: WeakPlatformWallet,
}

impl ContactShieldedAddresses {
    pub(crate) fn new(
        viewing_keys: Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>,
        running_binds: Arc<RwLock<()>>,
        wallet: WeakPlatformWallet,
    ) -> Self {
        Self {
            viewing_keys,
            running_binds,
            wallet,
        }
    }

    /// The wallet the keys are of, while a handle to it is held.
    pub(crate) fn wallet(&self) -> Option<PlatformWallet> {
        self.wallet.upgrade()
    }

    /// Whether the wallet's shielded side is bound, with whichever accounts. A first bind that is
    /// running is waited for, also one that still waits for its locks: its wallet has a shielded
    /// side.
    pub(crate) async fn is_bound(&self) -> bool {
        if self.viewing_keys.read().await.is_some() {
            return true;
        }
        drop(self.running_binds.write().await);
        self.viewing_keys.read().await.is_some()
    }

    pub(crate) async fn account_keys(
        &self,
        account: u32,
    ) -> Option<RwLockReadGuard<'_, AccountViewingKeys>> {
        RwLockReadGuard::try_map(self.viewing_keys.read().await, |keys| {
            keys.as_ref()?.get(&account)
        })
        .ok()
    }

    pub(crate) async fn is_own_address(&self, address: &[u8; 43]) -> bool {
        let Some(address) =
            Option::<PaymentAddress>::from(PaymentAddress::from_raw_address_bytes(address))
        else {
            return false;
        };
        self.viewing_keys.read().await.as_ref().is_some_and(|keys| {
            keys.values()
                .any(|keys| keys.full_viewing_key.scope_for_address(&address).is_some())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grovedb_commitment_tree::{FullViewingKey, Scope, SpendingKey};

    fn viewing_key(seed: u8) -> FullViewingKey {
        let spending_key = SpendingKey::from_bytes([seed; 32]).unwrap();
        FullViewingKey::from(&spending_key)
    }

    #[tokio::test]
    async fn should_tell_an_address_of_a_bound_account_from_another_wallets() {
        let ours = viewing_key(7);
        let theirs = viewing_key(8);
        let own_address = ours
            .address_at(5u32, Scope::External)
            .to_raw_address_bytes();
        let own_internal_address = ours
            .address_at(5u32, Scope::Internal)
            .to_raw_address_bytes();
        let other_address = theirs
            .address_at(5u32, Scope::External)
            .to_raw_address_bytes();

        let unbound = ContactShieldedAddresses::default();
        assert!(!unbound.is_own_address(&own_address).await);

        let keys = BTreeMap::from([(0, AccountViewingKeys::from_full_viewing_key(ours))]);
        let bound = ContactShieldedAddresses::new(
            Arc::new(RwLock::new(Some(keys))),
            Arc::default(),
            WeakPlatformWallet::default(),
        );
        assert!(bound.is_own_address(&own_address).await);
        assert!(bound.is_own_address(&own_internal_address).await);
        assert!(!bound.is_own_address(&other_address).await);
    }
}
