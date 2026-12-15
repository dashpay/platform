//! The viewing keys a DashPay contact request's shielded address is derived from.

use super::AccountViewingKeys;
use grovedb_commitment_tree::PaymentAddress;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockReadGuard};

/// The bound shielded viewing keys of a wallet. Cloning shares them; the default holds
/// no keys.
#[derive(Clone, Default)]
pub(crate) struct ContactShieldedAddresses {
    viewing_keys: Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>,
}

impl ContactShieldedAddresses {
    pub(crate) fn new(
        viewing_keys: Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>,
    ) -> Self {
        Self { viewing_keys }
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
        let spending_key = SpendingKey::from_bytes([seed; 32]).expect("a valid spending key");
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

        let bound = ContactShieldedAddresses::new(Arc::new(RwLock::new(Some(BTreeMap::from([(
            0,
            AccountViewingKeys::from_full_viewing_key(ours),
        )])))));
        assert!(bound.is_own_address(&own_address).await);
        assert!(bound.is_own_address(&own_internal_address).await);
        assert!(!bound.is_own_address(&other_address).await);
    }
}
