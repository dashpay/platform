//! Dedicated DashPay identity shielded accounts. Account selection is wallet policy, not
//! consensus: external Orchard addresses remain valid profile values.

use super::NetworkShieldedCoordinator;
use crate::wallet::identity::network::{
    derive_identity_auth_key_hash_from_master, MASTER_KEY_INDEX,
};
use crate::wallet::identity::types::dashpay::profile::parse_shielded_address;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::mnemonic::root_key_is_of_wallet;
use crate::wallet::platform_wallet::{PlatformWallet, PlatformWalletInfo};
use crate::PlatformWalletError;
use crate::WalletResult;
use dash_sdk::platform::identity_keys::{
    carries_master_key, master_key_hash_of_type, master_key_types_of, MasterKeyHash,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::KeyType;
use dpp::prelude::Identifier;
use grovedb_commitment_tree::Scope;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::wallet::root_extended_keys::RootExtendedPrivKey;
use std::sync::{Arc, PoisonError, Weak};

pub(crate) struct PreparedTipAccount {
    account: u32,
    coordinator: Weak<NetworkShieldedCoordinator>,
    master_key: MasterKeyHash,
}

impl PreparedTipAccount {
    pub(crate) fn standing_account_of(&self, identity: &dpp::identity::Identity) -> Option<u32> {
        (self.coordinator.strong_count() > 0 && carries_master_key(identity, &self.master_key))
            .then_some(self.account)
    }
}

/// A wallet-owned identity's slot, the shielded account it selects, and the MASTER key the seed
/// derives at that slot which the identity carries: what proves the account is the identity's.
struct ProvedTipAccount {
    slot: u32,
    account: u32,
    master_key: MasterKeyHash,
}

pub const SHIELDED_IDENTITY_ACCOUNT_BASE: u32 = 0x4000_0000;

pub fn shielded_identity_account_index(identity_index: u32) -> WalletResult<u32> {
    if identity_index >= SHIELDED_IDENTITY_ACCOUNT_BASE {
        return Err(PlatformWalletError::ShieldedKeyDerivation(
            "Identity index exceeds the identity shielded account range".to_string(),
        ));
    }
    Ok(SHIELDED_IDENTITY_ACCOUNT_BASE + identity_index)
}

pub fn is_shielded_identity_account(account: u32) -> bool {
    (SHIELDED_IDENTITY_ACCOUNT_BASE..0x8000_0000).contains(&account)
}

/// The hashes of the MASTER keys of `key_types` the wallet's seed derives at `identity_index`: the
/// keys discovery finds the identity by and registration gives it. Each is a key pair of its type,
/// a post-quantum one taking milliseconds, so this runs with no lock held.
///
/// The secp256k1 key is the one of DIP-9's BIP32 path, derived from the seed as BIP32 takes it, of
/// any length BIP32 accepts, as before protocol version 16. A post-quantum key comes from the
/// seed's hardened trees ([`master_key_hash_of_type`]), which take the 64-byte BIP39 seed only: a
/// shorter BIP32 seed cannot have made one, so its post-quantum types are left out, and an identity
/// that also kept its secp256k1 MASTER key (one that rotated to a post-quantum key) is still
/// proved by that.
fn seed_master_key_hashes(
    seed: &[u8],
    network: key_wallet::Network,
    identity_index: u32,
    key_types: &[KeyType],
) -> WalletResult<Vec<MasterKeyHash>> {
    let bip39_seed: Option<&[u8; 64]> = seed.try_into().ok();
    let mut hashes = Vec::with_capacity(key_types.len());
    for &key_type in key_types {
        let hash = if key_type == KeyType::ECDSA_SECP256K1 {
            let master = ExtendedPrivKey::new_master(network, seed)
                .map_err(|e| PlatformWalletError::ShieldedKeyDerivation(e.to_string()))?;
            derive_identity_auth_key_hash_from_master(
                &master,
                network,
                identity_index,
                MASTER_KEY_INDEX,
            )?
        } else {
            let Some(bip39_seed) = bip39_seed else {
                continue;
            };
            master_key_hash_of_type(bip39_seed, network, key_type, identity_index)
                .map_err(|e| PlatformWalletError::ShieldedKeyDerivation(e.to_string()))?
        };
        hashes.push(MasterKeyHash { key_type, hash });
    }
    Ok(hashes)
}

impl PlatformWallet {
    pub(crate) async fn discovered_tip_accounts(&self) -> WalletResult<Vec<u32>> {
        let info = self.ledger().read().await?;
        // An identity outside this convention can still use ordinary accounts
        // or publish an external address; it must not block wallet-wide sync.
        Ok(info
            .identity_manager
            .managed_identities()
            .filter(|identity| identity.wallet_id == Some(self.wallet_id()))
            .filter_map(|identity| {
                let index = identity.identity_index?;
                let account = shielded_identity_account_index(index);
                if account.is_err() {
                    tracing::warn!(
                        identity = %identity.identity.id(),
                        identity_index = index,
                        "identity index is outside the identity shielded account range; \
                         its shielded account is not bound"
                    );
                }
                account.ok()
            })
            .collect())
    }

    pub(crate) fn ensure_seed_of_this_wallet(&self, seed: &[u8]) -> WalletResult<()> {
        let root = RootExtendedPrivKey::new_master(seed)
            .map_err(|e| PlatformWalletError::ShieldedKeyDerivation(e.to_string()))?;
        let public = root.to_root_extended_pub_key();
        drop(root);
        if !root_key_is_of_wallet(&public, self.sdk().network, &self.wallet_id()) {
            return Err(PlatformWalletError::ShieldedKeyDerivation(
                "The supplied seed does not belong to this wallet".to_string(),
            ));
        }
        Ok(())
    }

    /// Prepare a dedicated receiving account without publishing anything. Full bind persists its
    /// viewing key and registers it with the coordinator before callers can publish the returned
    /// address. Repeated calls are idempotent. Requires an existing shielded bind so preparing a
    /// tip account cannot silently replace the host's ordinary account configuration.
    pub async fn prepare_shielded_identity_address(
        &self,
        seed: &[u8],
        identity_id: &Identifier,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<[u8; 43]> {
        coordinator.ensure_network(self.sdk().network)?;
        self.ensure_seed_of_this_wallet(seed)?;
        let _binding = self.begin_shielded_bind().await?;
        let proved = self.verified_tip_account(seed, identity_id).await?;
        let account = proved.account;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(coordinator)?;
        let mut accounts = self.shielded_account_indices().await;
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        #[cfg(test)]
        test_hooks::after_snapshot(self).await;
        accounts.push(account);
        self.bind_shielded_locked_unfenced(seed, &accounts, coordinator)
            .await?;
        self.persister()
            .flush()
            .map_err(PlatformWalletError::from_flush_failure)?;
        let address = self
            .shielded_default_address(account)
            .await
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        // The identity can have left its slot, or been added back without the key, while the
        // account was bound: it must still hold the slot and carry the key the seed proved there.
        let info = self.ledger().read().await?;
        let master_key = self
            .proved_tip_account_in(&info, identity_id, proved.slot, &[proved.master_key])?
            .master_key;
        self.shielded()
            .prepared_tips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                *identity_id,
                PreparedTipAccount {
                    account,
                    coordinator: Arc::downgrade(coordinator),
                    master_key,
                },
            );
        drop(info);
        Ok(address)
    }

    /// The shielded account prepared for `identity_id` in this session
    /// ([`Self::prepare_shielded_identity_address`]), while the preparation stands: its coordinator
    /// is alive, the wallet has not been removed, and the identity
    /// still holds the slot that selects the account and still carries the key the seed proved
    /// there. `None` otherwise. A recorded identity index alone is not proof of the account, so
    /// this is what tells a caller that the seed proved it.
    pub async fn prepared_shielded_identity_account(
        &self,
        identity_id: &Identifier,
    ) -> Option<u32> {
        let info = self.ledger().read().await.ok()?;
        let managed = info
            .identity_manager
            .managed_identity(identity_id)
            .filter(|identity| identity.wallet_id == Some(self.wallet_id()))?;
        let current = managed
            .identity_index
            .and_then(|index| shielded_identity_account_index(index).ok())?;
        self.shielded()
            .prepared_tips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(identity_id)
            .and_then(|prepared| prepared.standing_account_of(&managed.identity))
            .filter(|prepared| *prepared == current)
    }

    /// Refuse a profile `shieldedAddress` this wallet must not publish for `identity_id`. An
    /// address of another wallet passes: only its owner can tell what it is. One of this wallet's
    /// own passes only when it is the default address of the identity's dedicated account (the one
    /// [`Self::prepare_shielded_identity_address`] returns), and that account stands prepared for
    /// the identity in this session ([`Self::prepared_shielded_identity_account`]). An ordinary
    /// account's address would tie the wallet's own funds to the identity, another identity's
    /// account would tie the two identities together, and another address of the identity's own
    /// account is one it gives to a contact.
    pub(crate) async fn check_shielded_address_publication(
        &self,
        identity_id: &Identifier,
        address: &[u8; 43],
    ) -> WalletResult<()> {
        let address = parse_shielded_address(address).ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "Invalid or unsupported shieldedAddress".to_string(),
            )
        })?;
        let owning_account = {
            let keys = self.shielded().keys.read().await;
            let keys = keys.as_ref().ok_or(PlatformWalletError::ShieldedNotBound)?;
            keys.iter().find_map(|(account, views)| {
                views
                    .full_viewing_key
                    .scope_for_address(&address)
                    .map(|scope| (*account, scope, views.default_address == address))
            })
        };
        let Some((owning_account, scope, is_default_address)) = owning_account else {
            return Ok(());
        };
        if !is_shielded_identity_account(owning_account) {
            return Err(PlatformWalletError::InvalidIdentityData(
                "An address from this wallet's ordinary shielded accounts cannot be published \
                 in an identity profile"
                    .to_string(),
            ));
        }
        if matches!(scope, Scope::Internal) {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Only external receiving addresses from this wallet can be published \
                 in an identity profile"
                    .to_string(),
            ));
        }
        if !is_default_address {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Only the default address of the identity's shielded account can be \
                 published in its profile; its other addresses are reserved for contacts"
                    .to_string(),
            ));
        }
        if self.prepared_shielded_identity_account(identity_id).await == Some(owning_account) {
            Ok(())
        } else {
            Err(PlatformWalletError::InvalidIdentityData(
                "This shielded address was not prepared for the identity's account in this \
                 session; prepare the identity's shielded address again"
                    .to_string(),
            ))
        }
    }

    /// The tip account of a wallet-owned identity's slot, proved with the seed. A restored index is
    /// metadata, and hosts that cannot represent "unknown" restore a placeholder 0 for
    /// wallet-attached identities, so the seed must reproduce the identity's MASTER key at the
    /// recorded index before the account that index selects is used for it.
    ///
    /// The key is of any type a wallet registers as MASTER (`master_key_types_of`): secp256k1 for
    /// an identity registered before protocol version 16, a post-quantum type after. Only the
    /// types the identity carries are derived, outside the ledger lock, and the identity is read
    /// again under it to check that it still holds the slot the keys were derived at.
    async fn verified_tip_account(
        &self,
        seed: &[u8],
        identity_id: &Identifier,
    ) -> WalletResult<ProvedTipAccount> {
        let (slot, key_types) = {
            let info = self.ledger().read().await?;
            let (slot, identity) = self.tip_identity_in(&info, identity_id)?;
            let key_types = master_key_types_of(&identity.identity)
                .map_err(|e| PlatformWalletError::ShieldedKeyDerivation(e.to_string()))?;
            (slot, key_types)
        };
        let derived = seed_master_key_hashes(seed, self.sdk().network, slot, &key_types)?;
        let info = self.ledger().read().await?;
        self.proved_tip_account_in(&info, identity_id, slot, &derived)
    }

    pub(crate) async fn verified_identity_account(
        &self,
        seed: &[u8],
        identity_id: &Identifier,
    ) -> WalletResult<u32> {
        self.verified_tip_account(seed, identity_id)
            .await
            .map(|proved| proved.account)
    }

    /// A wallet-owned identity and the slot it holds.
    fn tip_identity_in<'a>(
        &self,
        info: &'a PlatformWalletInfo,
        identity_id: &Identifier,
    ) -> WalletResult<(u32, &'a ManagedIdentity)> {
        let identity = info
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        if identity.wallet_id != Some(self.wallet_id()) {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Tip account requires a wallet-owned identity".to_string(),
            ));
        }
        let slot = identity
            .identity_index
            .ok_or(PlatformWalletError::IdentityIndexNotSet(*identity_id))?;
        Ok((slot, identity))
    }

    /// The tip account of the identity, while it holds `slot` and carries one of `derived`, the
    /// MASTER keys the seed derives at `slot` ([`carries_master_key`]). Fails closed when it
    /// carries none of them, including when no public keys were restored.
    fn proved_tip_account_in(
        &self,
        info: &PlatformWalletInfo,
        identity_id: &Identifier,
        slot: u32,
        derived: &[MasterKeyHash],
    ) -> WalletResult<ProvedTipAccount> {
        let (held, identity) = self.tip_identity_in(info, identity_id)?;
        if held != slot {
            return Err(PlatformWalletError::InvalidIdentityData(
                "The identity moved to another slot while its tip account was proved; \
                 try again"
                    .to_string(),
            ));
        }
        let master_key = derived
            .iter()
            .find(|master_key| carries_master_key(&identity.identity, master_key))
            .copied()
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Identity index {slot} is not verified for this wallet; \
                     rediscover the identity before using its tip account"
                ))
            })?;
        Ok(ProvedTipAccount {
            slot,
            account: shielded_identity_account_index(slot)?,
            master_key,
        })
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use super::PlatformWallet;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::sync::oneshot;

    type Hook = (oneshot::Sender<()>, oneshot::Receiver<()>);
    static HOOKS: Mutex<Option<HashMap<usize, Hook>>> = Mutex::new(None);

    fn key(wallet: &PlatformWallet) -> usize {
        std::ptr::from_ref(&wallet.shielded().config) as usize
    }

    pub(crate) fn pause_after_snapshot(
        wallet: &PlatformWallet,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached_tx, reached_rx) = oneshot::channel();
        let (resume_tx, resume_rx) = oneshot::channel();
        HOOKS
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(key(wallet), (reached_tx, resume_rx));
        (reached_rx, resume_tx)
    }

    pub(crate) async fn after_snapshot(wallet: &PlatformWallet) {
        let hook = HOOKS
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|hooks| hooks.remove(&key(wallet)));
        if let Some((reached, resume)) = hook {
            let _ = reached.send(());
            let _ = resume.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::OrchardKeySet;
    use super::*;
    use key_wallet::Network;

    /// A wallet restored from an extended key can hold a BIP32 seed shorter than BIP39's 64
    /// bytes. Its secp256k1 identities are still proved, from the seed as BIP32 takes it, also
    /// one that rotated its MASTER key to a post-quantum type and kept the secp256k1 key: such a
    /// seed cannot have made a post-quantum key, so that type is left out rather than failing
    /// the proof. A 64-byte seed derives the post-quantum type.
    #[test]
    fn should_derive_a_secp256k1_master_key_from_a_seed_of_any_bip32_length() {
        let short = [7u8; 32];
        let master = ExtendedPrivKey::new_master(Network::Testnet, &short).unwrap();
        let secp256k1 = MasterKeyHash {
            key_type: KeyType::ECDSA_SECP256K1,
            hash: derive_identity_auth_key_hash_from_master(
                &master,
                Network::Testnet,
                2,
                MASTER_KEY_INDEX,
            )
            .unwrap(),
        };
        assert_eq!(
            seed_master_key_hashes(&short, Network::Testnet, 2, &[KeyType::ECDSA_SECP256K1])
                .unwrap(),
            vec![secp256k1]
        );
        assert_eq!(
            seed_master_key_hashes(
                &short,
                Network::Testnet,
                2,
                &[KeyType::ML_DSA_65_ECDSA_P384, KeyType::ECDSA_SECP256K1]
            )
            .unwrap(),
            vec![secp256k1]
        );
        assert_eq!(
            seed_master_key_hashes(
                &short,
                Network::Testnet,
                2,
                &[KeyType::ML_DSA_65_ECDSA_P384]
            )
            .unwrap(),
            Vec::<MasterKeyHash>::new()
        );

        let bip39 = [7u8; 64];
        assert_eq!(
            seed_master_key_hashes(
                &bip39,
                Network::Testnet,
                2,
                &[KeyType::ML_DSA_65_ECDSA_P384]
            )
            .unwrap(),
            vec![MasterKeyHash {
                key_type: KeyType::ML_DSA_65_ECDSA_P384,
                hash: master_key_hash_of_type(
                    &bip39,
                    Network::Testnet,
                    KeyType::ML_DSA_65_ECDSA_P384,
                    2
                )
                .unwrap(),
            }]
        );
    }

    #[test]
    fn should_derive_distinct_recoverable_tip_accounts() {
        let seed = [42u8; 64];
        let ordinary = OrchardKeySet::from_seed(&seed, Network::Testnet, 0).unwrap();
        let index = shielded_identity_account_index(0).unwrap();
        let tip = OrchardKeySet::from_seed(&seed, Network::Testnet, index).unwrap();
        let restored = OrchardKeySet::from_seed(
            &seed,
            Network::Testnet,
            shielded_identity_account_index(0).unwrap(),
        )
        .unwrap();
        let other = OrchardKeySet::from_seed(
            &seed,
            Network::Testnet,
            shielded_identity_account_index(1).unwrap(),
        )
        .unwrap();
        assert_ne!(
            ordinary.full_viewing_key.to_bytes(),
            tip.full_viewing_key.to_bytes()
        );
        assert_ne!(
            tip.default_address.to_raw_address_bytes(),
            other.default_address.to_raw_address_bytes()
        );
        assert_eq!(
            tip.full_viewing_key.to_bytes(),
            restored.full_viewing_key.to_bytes()
        );
        assert!(!is_shielded_identity_account(0));
        assert!(is_shielded_identity_account(index));
        assert!(shielded_identity_account_index(SHIELDED_IDENTITY_ACCOUNT_BASE).is_err());
    }
}
