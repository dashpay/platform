//! Shared read view of a wallet's bound Orchard viewing keys for DashPay contact-request addresses.

use std::collections::BTreeMap;
use std::sync::Arc;

use grovedb_commitment_tree::PaymentAddress;
use tokio::sync::{RwLock, RwLockReadGuard};

use super::AccountViewingKeys;

/// Shared handle to a wallet's bound viewing keys; default holds none.
#[derive(Clone, Default)]
pub(crate) struct ContactShieldedAddresses {
    viewing_keys: Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>,
}

impl ContactShieldedAddresses {
    /// Wrap the platform wallet's viewing-key map.
    pub(crate) fn new(
        viewing_keys: Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>,
    ) -> Self {
        Self { viewing_keys }
    }

    /// Borrow `account`'s viewing keys under a read guard, or `None` if unbound/absent.
    pub(crate) async fn account_keys(
        &self,
        account: u32,
    ) -> Option<RwLockReadGuard<'_, AccountViewingKeys>> {
        RwLockReadGuard::try_map(self.viewing_keys.read().await, |keys| {
            keys.as_ref()?.get(&account)
        })
        .ok()
    }

    /// True if raw 43-byte `address` belongs to any bound account (external or internal scope).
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
        FullViewingKey::from(&SpendingKey::from_bytes([seed; 32]).expect("valid spending key"))
    }

    #[tokio::test]
    async fn should_tell_an_address_of_a_bound_account_from_another_wallets() {
        let (ours, theirs) = (viewing_key(7), viewing_key(8));
        let own_ext = ours
            .address_at(5u32, Scope::External)
            .to_raw_address_bytes();
        let own_int = ours
            .address_at(5u32, Scope::Internal)
            .to_raw_address_bytes();
        let other = theirs
            .address_at(5u32, Scope::External)
            .to_raw_address_bytes();

        assert!(
            !ContactShieldedAddresses::default()
                .is_own_address(&own_ext)
                .await
        );

        let bound = ContactShieldedAddresses::new(Arc::new(RwLock::new(Some(BTreeMap::from([(
            0,
            AccountViewingKeys::from_full_viewing_key(ours),
        )])))));
        assert!(bound.is_own_address(&own_ext).await);
        assert!(bound.is_own_address(&own_int).await);
        assert!(!bound.is_own_address(&other).await);
    }
}
