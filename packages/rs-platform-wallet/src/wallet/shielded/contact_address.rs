//! The viewing keys a DashPay contact request's shielded address is derived from.

use super::AccountViewingKeys;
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
}
