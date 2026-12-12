//! Dedicated DashPay identity shielded accounts (`0x4000_0000 + identity_index`).
//!
//! Upper half of the ZIP-32 account space is reserved for wallet-owned identities; lower half
//! holds ordinary accounts. Reconstructible deterministically from seed + identity discovery.

use std::sync::{Arc, Weak};

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::{Identity, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use grovedb_commitment_tree::Scope;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::wallet::root_extended_keys::RootExtendedPrivKey;
use key_wallet::{Network, Wallet};
use key_wallet_manager::WalletManager;

use super::NetworkShieldedCoordinator;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::{
    derive_identity_auth_key_hash_from_master, MASTER_KEY_INDEX,
};
use crate::wallet::identity::types::dashpay::profile::parse_shielded_address;
use crate::wallet::platform_wallet::{PlatformWallet, PlatformWalletInfo};
use crate::PlatformWalletError;

pub(crate) struct PreparedTipAccount {
    account: u32,
    coordinator: Weak<NetworkShieldedCoordinator>,
    clear_generation: u64,
    /// Hash of the MASTER authentication key proved by the seed at this slot.
    master_key_hash: [u8; 20],
}

impl PreparedTipAccount {
    pub(crate) fn coordinator(&self) -> Option<Arc<NetworkShieldedCoordinator>> {
        self.coordinator.upgrade()
    }

    /// Standing account while its coordinator is alive and has not been cleared.
    pub(crate) fn standing_account(&self) -> Option<u32> {
        self.coordinator
            .upgrade()
            .is_some_and(|c| c.clear_generation() == self.clear_generation)
            .then_some(self.account)
    }

    /// Standing account while `identity` still carries the proved MASTER key hash.
    pub(crate) fn standing_account_of(&self, identity: &Identity) -> Option<u32> {
        self.standing_account()
            .filter(|_| carries_master_key(identity, &self.master_key_hash))
    }
}

/// True if `identity` carries `key_hash` on an `ECDSA_SECP256K1` MASTER authentication key
/// (disabled keys included so master-key rotation preserves the identity's slot).
pub(crate) fn carries_master_key(identity: &Identity, key_hash: &[u8; 20]) -> bool {
    identity.public_keys().values().any(|k| {
        k.key_type() == KeyType::ECDSA_SECP256K1
            && k.purpose() == Purpose::AUTHENTICATION
            && k.security_level() == SecurityLevel::MASTER
            && k.public_key_hash().ok() == Some(*key_hash)
    })
}

pub const SHIELDED_IDENTITY_ACCOUNT_BASE: u32 = 0x4000_0000;

pub fn shielded_identity_account_index(identity_index: u32) -> Result<u32, PlatformWalletError> {
    if identity_index >= SHIELDED_IDENTITY_ACCOUNT_BASE {
        return Err(PlatformWalletError::ShieldedKeyDerivation(
            "Identity index exceeds the identity shielded account range".into(),
        ));
    }
    Ok(SHIELDED_IDENTITY_ACCOUNT_BASE + identity_index)
}

pub fn is_shielded_identity_account(account: u32) -> bool {
    (SHIELDED_IDENTITY_ACCOUNT_BASE..0x8000_0000).contains(&account)
}

/// Prove `identity_index` reproduces `identity`'s MASTER auth key from `seed`; fails closed.
fn verify_identity_index(
    seed: &[u8],
    network: Network,
    identity_index: u32,
    identity: &Identity,
) -> Result<[u8; 20], PlatformWalletError> {
    let master = ExtendedPrivKey::new_master(network, seed)
        .map_err(|e| PlatformWalletError::ShieldedKeyDerivation(e.to_string()))?;
    let expected = derive_identity_auth_key_hash_from_master(
        &master,
        network,
        identity_index,
        MASTER_KEY_INDEX,
    )?;
    if carries_master_key(identity, &expected) {
        Ok(expected)
    } else {
        Err(PlatformWalletError::InvalidIdentityData(format!(
            "Identity index {identity_index} is not verified for this wallet; rediscover the identity before using its tip account"
        )))
    }
}

impl PlatformWallet {
    pub(crate) async fn discovered_tip_accounts(&self) -> Result<Vec<u32>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.wallet_id())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        Ok(info
            .identity_manager
            .managed_identities()
            .filter(|id| id.wallet_id == Some(self.wallet_id()))
            .filter_map(|id| {
                let index = id.identity_index?;
                let acct = shielded_identity_account_index(index);
                if acct.is_err() {
                    tracing::warn!(identity = %id.identity.id(), identity_index = index, "identity index outside shielded account range");
                }
                acct.ok()
            })
            .collect())
    }

    /// Reject `seed` unless its root public key matches this wallet's id (network-scoped or legacy).
    pub(crate) fn ensure_seed_of_this_wallet(
        &self,
        seed: &[u8],
    ) -> Result<(), PlatformWalletError> {
        let root = RootExtendedPrivKey::new_master(seed)
            .map_err(|e| PlatformWalletError::ShieldedKeyDerivation(e.to_string()))?;
        let public = root.to_root_extended_pub_key();
        drop(root);
        let scoped =
            Wallet::compute_wallet_id_from_root_extended_pub_key(&public, Some(self.sdk.network));
        let legacy = Wallet::compute_wallet_id_from_root_extended_pub_key(&public, None);
        if self.wallet_id() != scoped && self.wallet_id() != legacy {
            return Err(PlatformWalletError::ShieldedKeyDerivation(
                "The supplied seed does not belong to this wallet".into(),
            ));
        }
        Ok(())
    }

    /// Idempotently bind and persist a dedicated shielded receiving account for `identity_id`
    /// without publishing. Requires an existing shielded bind on `coordinator`.
    pub async fn prepare_shielded_identity_address(
        &self,
        seed: &[u8],
        identity_id: &Identifier,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<[u8; 43], PlatformWalletError> {
        coordinator.ensure_network(self.sdk.network)?;
        // Sample clear generation before waiting so a concurrent Clear invalidates this preparation.
        let clear_generation = coordinator.clear_generation();
        self.ensure_seed_of_this_wallet(seed)?;
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id(),
            )));
        }
        let _operation = coordinator.operation_guard().await;
        if coordinator.clear_generation() != clear_generation {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        let (account, master_key_hash) = self.verified_tip_account(seed, identity_id).await?;
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let mut accounts = self.shielded_account_indices().await;
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        #[cfg(test)]
        test_hooks::after_snapshot(self).await;
        accounts.push(account);
        self.bind_shielded_locked_unfenced(seed, &accounts, coordinator, clear_generation)
            .await?;
        self.persister()
            .flush()
            .map_err(PlatformWalletError::from_flush_failure)?;
        let address = self
            .shielded_default_address(account)
            .await
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        if coordinator.clear_generation() != clear_generation {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        // Re-verify slot under wallet_manager lock before recording preparation.
        let wm = self.wallet_manager.read().await;
        if self.verified_tip_account_in(&wm, seed, identity_id)?.0 != account {
            return Err(PlatformWalletError::InvalidIdentityData(
                "The identity moved to another slot while its tip account was prepared; prepare its tip address again"
                    .into(),
            ));
        }
        lock_unpoisoned(&self.shielded.prepared_tip_accounts).insert(
            *identity_id,
            PreparedTipAccount {
                account,
                coordinator: Arc::downgrade(coordinator),
                clear_generation,
                master_key_hash,
            },
        );
        drop(wm);
        Ok(address)
    }

    /// Standing prepared shielded account for `identity_id` in this session, or `None`.
    pub async fn prepared_shielded_identity_account(
        &self,
        identity_id: &Identifier,
    ) -> Option<u32> {
        let wm = self.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&self.wallet_id())?
            .identity_manager
            .managed_identity(identity_id)
            .filter(|i| i.wallet_id == Some(self.wallet_id()))?;
        let current = managed
            .identity_index
            .and_then(|i| shielded_identity_account_index(i).ok())?;
        lock_unpoisoned(&self.shielded.prepared_tip_accounts)
            .get(identity_id)
            .and_then(|p| p.standing_account_of(&managed.identity))
            .filter(|p| *p == current)
    }

    /// Validate that `address` may be published in `identity_id`'s profile: foreign addresses pass;
    /// this wallet's own addresses pass only if external, default, and standing-prepared for `identity_id`.
    /// Caller holds the prepared coordinator's admission across check and profile write.
    pub(crate) async fn check_shielded_address_publication(
        &self,
        identity_id: &Identifier,
        address: &[u8; 43],
    ) -> Result<(), PlatformWalletError> {
        let err = |msg: &str| PlatformWalletError::InvalidIdentityData(msg.into());
        let address = parse_shielded_address(address)
            .ok_or_else(|| err("Invalid or unsupported shieldedAddress"))?;
        let owning = {
            let keys = self.shielded_keys.read().await;
            let keys = keys.as_ref().ok_or(PlatformWalletError::ShieldedNotBound)?;
            keys.iter().find_map(|(acct, v)| {
                v.full_viewing_key
                    .scope_for_address(&address)
                    .map(|scope| (*acct, scope, v.default_address == address))
            })
        };
        let Some((acct, scope, is_default)) = owning else {
            return Ok(());
        };
        if !is_shielded_identity_account(acct) {
            return Err(err("An address from this wallet's ordinary shielded accounts cannot be published in an identity profile"));
        }
        if matches!(scope, Scope::Internal) {
            return Err(err("Only external receiving addresses from this wallet can be published in an identity profile"));
        }
        if !is_default {
            return Err(err("Only the default address of the identity's shielded account can be published in its profile; its other addresses are reserved for contacts"));
        }
        if self.prepared_shielded_identity_account(identity_id).await == Some(acct) {
            Ok(())
        } else {
            Err(err("This shielded address was not prepared for the identity's account in this session; prepare the identity's shielded address again"))
        }
    }

    /// Coordinator on which `identity_id`'s tip account was prepared, if still alive.
    pub(crate) fn prepared_tip_coordinator(
        &self,
        identity_id: &Identifier,
    ) -> Option<Arc<NetworkShieldedCoordinator>> {
        lock_unpoisoned(&self.shielded.prepared_tip_accounts)
            .get(identity_id)
            .and_then(PreparedTipAccount::coordinator)
    }

    async fn verified_tip_account(
        &self,
        seed: &[u8],
        identity_id: &Identifier,
    ) -> Result<(u32, [u8; 20]), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        self.verified_tip_account_in(&wm, seed, identity_id)
    }

    /// Verified shielded account for spending from `identity_id`'s tip pool.
    pub(crate) async fn verified_identity_account(
        &self,
        seed: &[u8],
        identity_id: &Identifier,
    ) -> Result<u32, PlatformWalletError> {
        self.verified_tip_account(seed, identity_id)
            .await
            .map(|(account, _)| account)
    }

    fn verified_tip_account_in(
        &self,
        wm: &WalletManager<PlatformWalletInfo>,
        seed: &[u8],
        identity_id: &Identifier,
    ) -> Result<(u32, [u8; 20]), PlatformWalletError> {
        let info = wm
            .get_wallet_info(&self.wallet_id())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        let identity = info
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        if identity.wallet_id != Some(self.wallet_id()) {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Tip account requires a wallet-owned identity".into(),
            ));
        }
        let index = identity
            .identity_index
            .ok_or(PlatformWalletError::IdentityIndexNotSet(*identity_id))?;
        let master_key_hash =
            verify_identity_index(seed, self.sdk.network, index, &identity.identity)?;
        Ok((shielded_identity_account_index(index)?, master_key_hash))
    }
}

/// Test-only pause points keyed by wallet instance (`shielded_config_lock` address).
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use tokio::sync::oneshot;

    use super::PlatformWallet;
    use crate::util::lock_unpoisoned;

    type Hook = (oneshot::Sender<()>, oneshot::Receiver<()>);
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum Stage {
        Snapshot,
        PublicationAdmitted,
        PublicationChecked,
    }
    static HOOKS: Mutex<Option<HashMap<(usize, Stage), Hook>>> = Mutex::new(None);

    fn key(w: &PlatformWallet) -> usize {
        Arc::as_ptr(&w.shielded_config_lock) as usize
    }

    fn pause(w: &PlatformWallet, stage: Stage) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let ((r_tx, r_rx), (s_tx, s_rx)) = (oneshot::channel(), oneshot::channel());
        lock_unpoisoned(&HOOKS)
            .get_or_insert_with(HashMap::new)
            .insert((key(w), stage), (r_tx, s_rx));
        (r_rx, s_tx)
    }

    async fn reach(w: &PlatformWallet, stage: Stage) {
        let hook = {
            lock_unpoisoned(&HOOKS)
                .as_mut()
                .and_then(|h| h.remove(&(key(w), stage)))
        };
        if let Some((reached, resume)) = hook {
            let _ = reached.send(());
            let _ = resume.await;
        }
    }

    pub(crate) fn pause_after_snapshot(
        w: &PlatformWallet,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        pause(w, Stage::Snapshot)
    }
    pub(crate) async fn after_snapshot(w: &PlatformWallet) {
        reach(w, Stage::Snapshot).await;
    }
    pub(crate) fn pause_before_publication_check(
        w: &PlatformWallet,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        pause(w, Stage::PublicationAdmitted)
    }
    pub(crate) async fn before_publication_check(w: &PlatformWallet) {
        reach(w, Stage::PublicationAdmitted).await;
    }
    pub(crate) fn pause_after_publication_check(
        w: &PlatformWallet,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        pause(w, Stage::PublicationChecked)
    }
    pub(crate) async fn after_publication_check(w: &PlatformWallet) {
        reach(w, Stage::PublicationChecked).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_kit::TEST_SEED;
    use super::super::OrchardKeySet;
    use super::*;

    #[test]
    fn should_derive_distinct_recoverable_tip_accounts() {
        let ord = OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, 0).unwrap();
        let idx = shielded_identity_account_index(0).unwrap();
        let tip = OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, idx).unwrap();
        let rest = OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, idx).unwrap();
        let other = OrchardKeySet::from_seed(
            &TEST_SEED,
            Network::Testnet,
            shielded_identity_account_index(1).unwrap(),
        )
        .unwrap();
        assert_ne!(
            ord.full_viewing_key.to_bytes(),
            tip.full_viewing_key.to_bytes()
        );
        assert_ne!(
            tip.default_address.to_raw_address_bytes(),
            other.default_address.to_raw_address_bytes()
        );
        assert_eq!(
            tip.full_viewing_key.to_bytes(),
            rest.full_viewing_key.to_bytes()
        );
        assert!(!is_shielded_identity_account(0) && is_shielded_identity_account(idx));
        assert!(shielded_identity_account_index(SHIELDED_IDENTITY_ACCOUNT_BASE).is_err());
    }
}
