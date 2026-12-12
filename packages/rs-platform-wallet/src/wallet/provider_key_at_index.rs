//! On-demand per-index derivation and pool-window helpers for DIP-3 provider keys
//! (BLS operator, Ed25519 platform-node, secp256k1 owner and voting).

use super::platform_wallet::PlatformWallet;
use crate::changeset::ProviderPlatformNodePubKey;
use crate::error::PlatformWalletError;
use dashcore::bls_sig_utils::BlsScheme;
use dashcore::eddsa::{EddsaPkBytes, EddsaPkHash, EddsaSecretKey};
use dashcore::hashes::hash160;
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::{AccountType, BLSAccount, EdDSAAccount};
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath, ExtendedPrivKey};
use key_wallet::managed_account::address_pool::AddressPoolType;
#[cfg(feature = "eddsa")]
use key_wallet::managed_account::address_pool::{AddressState, PublicKeyType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
#[cfg(feature = "eddsa")]
use key_wallet::AddressInfo;
use key_wallet::Network;
use zeroize::Zeroizing;

/// Number of Ed25519 platform-node keys pre-derived at wallet registration.
pub const PLATFORM_NODE_KEY_PREDERIVE_COUNT: u32 = 20;

/// Default minimum scan/pre-derivation window for provider keys.
pub const PROVIDER_KEY_WINDOW: u32 = 20;
fn kd(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::KeyDerivation(msg.into())
}
type PlatformNodeKeyPair = (Zeroizing<Vec<u8>>, [u8; 32], [u8; 20]);

fn derive_platform_node_key_pair(
    seed: &[u8],
    network: Network,
    index: u32,
) -> Result<PlatformNodeKeyPair, PlatformWalletError> {
    let signing_key = ChildIndex::new(index)
        .map_err(key_wallet::Error::Bip32)
        .and_then(|c| EdDSAAccount::platform_node_key_at(seed, network, c))
        .map_err(|e| {
            kd(format!(
                "failed to derive Ed25519 platform-node key at index {index}: {e}"
            ))
        })?;
    let pub_key: [u8; 32] = EddsaSecretKey::from(&signing_key).public_key().to_bytes();
    let node_id: [u8; 20] =
        EddsaPkHash::from(EddsaPkBytes::from_bytes(pub_key)).to_canonical_bytes();
    Ok((
        Zeroizing::new(signing_key.to_bytes().to_vec()),
        pub_key,
        node_id,
    ))
}

/// Derive the first `count` platform-node (Ed25519) public keys + 20-byte Tenderdash
/// node ids (`SHA256(pubkey)[..20]`) from a seed-bearing wallet.
pub fn derive_platform_node_public_keys(
    wallet: &key_wallet::wallet::Wallet,
    network: Network,
    count: u32,
) -> Result<Vec<ProviderPlatformNodePubKey>, PlatformWalletError> {
    if wallet
        .accounts
        .eddsa_account_of_type(AccountType::ProviderPlatformKeys)
        .is_none()
    {
        return Err(PlatformWalletError::AddressNotFound(
            "wallet has no Ed25519 provider-platform-keys account".into(),
        ));
    }
    let seed = wallet
        .wallet_seed_bytes()
        .ok_or_else(|| kd("wallet has no resident seed to pre-derive platform-node keys"))?;
    (0..count)
        .map(|index| {
            let (_, public_key, node_id) =
                derive_platform_node_key_pair(seed.as_ref(), network, index)?;
            Ok(ProviderPlatformNodePubKey {
                index,
                public_key,
                node_id,
            })
        })
        .collect()
}

/// Populate the managed `ProviderPlatformKeys` `AbsentHardened` pool from a pre-derived
/// batch so EdDSA keys ride the standard address-persistence pipeline atomically.
#[cfg(feature = "eddsa")]
pub fn populate_platform_node_pool(
    wallet_info: &mut key_wallet::wallet::managed_wallet_info::ManagedWalletInfo,
    keys: &[ProviderPlatformNodePubKey],
    network: Network,
) -> Result<(), PlatformWalletError> {
    if keys.is_empty() {
        return Ok(());
    }
    let Some(account) = wallet_info.accounts.provider_platform_keys.as_mut() else {
        return Ok(());
    };
    let base = AccountType::ProviderPlatformKeys.derivation_path(network);
    let mut infos = Vec::with_capacity(keys.len());
    for key in keys {
        let payload = dashcore::address::Payload::PubkeyHash(
            dashcore::PubkeyHash::from_byte_array(key.node_id),
        );
        let child = ChildIndex::new(key.index)
            .map(ChildNumber::Hardened)
            .map_err(|e| {
                kd(format!(
                    "failed to build hardened child index {}: {e:?}",
                    key.index
                ))
            })?;
        infos.push(AddressInfo {
            address: dashcore::Address::new(network, payload),
            public_key: Some(PublicKeyType::EdDSA(key.public_key.to_vec())),
            index: key.index,
            path: base.child(child),
            state: AddressState::Available,
        });
    }
    if let Some(pool) = account
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .find(|p| p.pool_type() == AddressPoolType::AbsentHardened)
    {
        let mut staged = pool.clone();
        for info in infos {
            let i = info.index;
            staged.insert(info).map_err(|e| {
                kd(format!(
                    "failed to store platform node key {i} in its pool: {e}"
                ))
            })?;
        }
        *pool = staged;
    }
    Ok(())
}

/// Which provider key-material account to derive from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKeyKind {
    Operator,
    PlatformNode,
    Owner,
    Voting,
}

impl ProviderKeyKind {
    pub(crate) fn account_type(self) -> AccountType {
        match self {
            ProviderKeyKind::Operator => AccountType::ProviderOperatorKeys,
            ProviderKeyKind::PlatformNode => AccountType::ProviderPlatformKeys,
            ProviderKeyKind::Owner => AccountType::ProviderOwnerKeys,
            ProviderKeyKind::Voting => AccountType::ProviderVotingKeys,
        }
    }
}

/// One provider key derived at a single index.
pub struct ProviderDerivedKey {
    pub index: u32,
    pub public_key_bytes: Vec<u8>,
    pub legacy_public_key_bytes: Option<Vec<u8>>,
    pub node_id: Option<[u8; 20]>,
    pub private_key: Option<Zeroizing<Vec<u8>>>,
    pub address: Option<String>,
    pub private_key_wif: Option<Zeroizing<String>>,
}

impl ProviderDerivedKey {
    fn new(index: u32, public_key_bytes: Vec<u8>) -> Self {
        Self {
            index,
            public_key_bytes,
            legacy_public_key_bytes: None,
            node_id: None,
            private_key: None,
            address: None,
            private_key_wif: None,
        }
    }

    /// BLS operator key's 48-byte basic serialization plus optional legacy form.
    pub(crate) fn operator_key_forms(&self) -> Option<([u8; 48], Option<[u8; 48]>)> {
        let basic = self.public_key_bytes.as_slice().try_into().ok()?;
        let legacy = self
            .legacy_public_key_bytes
            .as_deref()
            .and_then(|bytes| bytes.try_into().ok());
        Some((basic, legacy))
    }
}

/// One past the highest generated index across `account`'s pools, floored at `floor`.
pub(crate) fn highest_generated_window<A: ManagedAccountTrait>(
    account: Option<&A>,
    floor: u32,
) -> u32 {
    account
        .and_then(|acct| {
            acct.managed_account_type()
                .address_pools()
                .iter()
                .filter_map(|pool| pool.highest_generated())
                .max()
        })
        .map(|highest| highest.saturating_add(1))
        .unwrap_or(floor)
        .max(floor)
}

/// DIP-3 non-hardened derivation path (`m/9'/coin'/3'/{1'|2'}/index`) for a provider key.
pub(crate) fn provider_ecdsa_key_path(
    kind: ProviderKeyKind,
    network: Network,
    index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    let base = kind.account_type().derivation_path(network);
    let label = match kind {
        ProviderKeyKind::Owner => "owner",
        ProviderKeyKind::Voting => "voting",
        _ => "provider",
    };
    let child = ChildIndex::new(index)
        .map(ChildNumber::Normal)
        .map_err(|e| {
            PlatformWalletError::KeyDerivation(format!("{label} key index {index}: {e}"))
        })?;
    Ok(base.child(child))
}

/// Derive the operator secret at `index` from `seed` and verify its modern public key
/// matches `xpub_modern` before returning it.
fn checked_operator_private_bytes_at(
    xpub_modern: &[u8],
    seed: &[u8],
    network: Network,
    index: u32,
    include_private: bool,
) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformWalletError> {
    let secret = ChildIndex::new(index)
        .map_err(key_wallet::Error::Bip32)
        .and_then(|child| BLSAccount::operator_private_key_at(seed, network, child))
        .map_err(|e| {
            PlatformWalletError::KeyDerivation(format!(
                "failed to derive BLS operator key at index {index}: {e}"
            ))
        })?;
    if secret
        .as_scheme(BlsScheme::Modern)
        .public_key()
        .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?
        .as_bytes()
        != xpub_modern
    {
        return Err(PlatformWalletError::KeyDerivation(format!(
            "BLS operator key at index {index}: seed-derived public key does not match the \
             account xpub derivation — the wallet seed and its stored operator account xpub \
             disagree; refusing to return a mismatched key"
        )));
    }
    Ok(include_private.then(|| Zeroizing::new(secret.to_bytes().to_vec())))
}

impl PlatformWallet {
    /// One past the highest generated index tracked in `kind`'s managed pool, floored at `floor`.
    /// Blocking (takes the wallet-manager read lock).
    pub(crate) fn provider_key_tracked_window(
        &self,
        kind: ProviderKeyKind,
        floor: u32,
    ) -> Result<u32, PlatformWalletError> {
        let wm = self.wallet_manager().blocking_read();
        let info = wm
            .get_wallet_info(&self.wallet_id())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        let accounts = &info.core_wallet.accounts;
        Ok(match kind {
            ProviderKeyKind::Operator => {
                highest_generated_window(accounts.provider_operator_keys.as_ref(), floor)
            }
            ProviderKeyKind::Voting => {
                highest_generated_window(accounts.provider_voting_keys.as_ref(), floor)
            }
            ProviderKeyKind::Owner => {
                highest_generated_window(accounts.provider_owner_keys.as_ref(), floor)
            }
            ProviderKeyKind::PlatformNode => {
                #[cfg(feature = "eddsa")]
                {
                    highest_generated_window(accounts.provider_platform_keys.as_ref(), floor)
                }
                #[cfg(not(feature = "eddsa"))]
                {
                    floor
                }
            }
        })
    }

    /// One past the highest tracked operator-key index, floored at [`PROVIDER_KEY_WINDOW`].
    pub fn provider_operator_tracked_window(&self) -> Result<u32, PlatformWalletError> {
        self.provider_key_tracked_window(ProviderKeyKind::Operator, PROVIDER_KEY_WINDOW)
    }

    /// One past the highest tracked voting-key index (`0` if empty).
    pub fn provider_voting_tracked_window(&self) -> Result<u32, PlatformWalletError> {
        self.provider_key_tracked_window(ProviderKeyKind::Voting, 0)
    }

    /// Seedless scan of a secp256k1 provider account (`Owner` or `Voting`) for the key whose
    /// compressed public key hashes to `target_hash160`. Checks `index_hint` first (skipping
    /// invalid/hardened hints), then `0..scan_max`.
    pub(crate) fn find_ecdsa_provider_key(
        &self,
        kind: ProviderKeyKind,
        target_hash160: &[u8; 20],
        scan_max: u32,
        index_hint: Option<u32>,
    ) -> Result<Option<(u32, DerivationPath)>, PlatformWalletError> {
        let network = self.network();
        let hint = index_hint.filter(|h| ChildIndex::new(*h).is_ok());
        for index in hint.into_iter().chain(0..scan_max) {
            let derived = match self.derive_provider_key_at_index(kind, index, None, false) {
                Ok(d) => d,
                Err(PlatformWalletError::AddressNotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
            let hash: [u8; 20] = hash160::Hash::hash(&derived.public_key_bytes).to_byte_array();
            if &hash == target_hash160 {
                return Ok(Some((
                    index,
                    provider_ecdsa_key_path(kind, network, index)?,
                )));
            }
        }
        Ok(None)
    }

    /// Derive this wallet's provider key of `kind` at `index`.
    pub fn derive_provider_key_at_index(
        &self,
        kind: ProviderKeyKind,
        index: u32,
        resolved_seed: Option<&[u8]>,
        include_private: bool,
    ) -> Result<ProviderDerivedKey, PlatformWalletError> {
        let network = self.network();
        let acct_ty = kind.account_type();
        let state = self.state_blocking();
        let wallet = state
            .try_wallet()
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        let missing =
            |n: &str| PlatformWalletError::AddressNotFound(format!("wallet has no {n} account"));
        let obtain_seed = || -> Result<Zeroizing<Vec<u8>>, PlatformWalletError> {
            resolved_seed
                .map(|s| Zeroizing::new(s.to_vec()))
                .or_else(|| wallet.wallet_seed_bytes().map(|r| Zeroizing::new(r.to_vec())))
                .ok_or_else(|| {
                    kd("wallet has no resident seed (external-signable / watch-only); a resolved seed is required to derive this provider key")
                })
        };
        match kind {
            ProviderKeyKind::Operator => {
                let acct = wallet
                    .accounts
                    .bls_account_of_type(acct_ty)
                    .ok_or_else(|| missing("BLS provider-operator-keys"))?;
                let xpub = ChildIndex::new(index)
                    .map_err(key_wallet::Error::Bip32)
                    .and_then(|c| acct.operator_public_key_at(c))
                    .map_err(|e| {
                        kd(format!(
                            "failed to derive BLS operator public key at index {index}: {e}"
                        ))
                    })?;
                let pub_bytes = xpub.to_bytes().to_vec();
                let legacy = xpub
                    .to_bytes_legacy()
                    .map_err(|e| kd(e.to_string()))?
                    .to_vec();
                let priv_key = if include_private {
                    let seed = obtain_seed()?;
                    checked_operator_private_bytes_at(&pub_bytes, &seed, network, index, true)?
                } else {
                    None
                };
                Ok(ProviderDerivedKey {
                    legacy_public_key_bytes: Some(legacy),
                    private_key: priv_key,
                    ..ProviderDerivedKey::new(index, pub_bytes)
                })
            }
            ProviderKeyKind::PlatformNode => {
                if wallet.accounts.eddsa_account_of_type(acct_ty).is_none() {
                    return Err(missing("Ed25519 provider-platform-keys"));
                }
                let seed = obtain_seed()?;
                let (secret, pub_key, node_id) =
                    derive_platform_node_key_pair(&seed, network, index)?;
                Ok(ProviderDerivedKey {
                    node_id: Some(node_id),
                    private_key: include_private.then_some(secret),
                    ..ProviderDerivedKey::new(index, pub_key.to_vec())
                })
            }
            ProviderKeyKind::Owner | ProviderKeyKind::Voting => {
                let name = if kind == ProviderKeyKind::Owner {
                    "secp256k1 provider-owner-keys"
                } else {
                    "secp256k1 provider-voting-keys"
                };
                let acct = wallet
                    .accounts
                    .account_of_type(acct_ty)
                    .ok_or_else(|| missing(name))?;
                let pub_key = acct
                    .derive_public_key_at(AddressPoolType::Absent, index, None)
                    .map_err(|e| {
                        kd(format!(
                            "failed to derive provider public key at index {index}: {e}"
                        ))
                    })?;
                let addr = acct
                    .derive_address_at(AddressPoolType::Absent, index, None)
                    .map_err(|e| {
                        kd(format!(
                            "failed to derive provider address at index {index}: {e}"
                        ))
                    })?;
                let (private_key, private_key_wif) = if include_private {
                    let seed = obtain_seed()?;
                    let master = ExtendedPrivKey::new_master(network, &seed)
                        .map_err(|e| kd(format!("failed to build master xpriv: {e}")))?;
                    let child = ChildIndex::new(index)
                        .map(ChildNumber::Normal)
                        .map_err(|e| kd(format!("invalid provider key index {index}: {e}")))?;
                    let child_xpriv = master
                        .derive_priv(&acct.derivation_path())
                        .and_then(|a| a.derive_priv(&DerivationPath::from(vec![child])))
                        .map_err(|e| {
                            kd(format!(
                                "failed to derive provider private key at index {index}: {e}"
                            ))
                        })?;
                    let priv_k = child_xpriv.to_priv();
                    let out = (priv_k.public_key() == pub_key).then(|| {
                        (
                            Zeroizing::new(priv_k.inner.to_bytes().to_vec()),
                            Zeroizing::new(priv_k.to_wif()),
                        )
                    });
                    drop((priv_k, child_xpriv));
                    let Some((scalar, wif)) = out else {
                        return Err(kd(format!(
                            "provider key at index {index} is inconsistent: the seed-derived \
                             private key's public key does not match the account xpub's"
                        )));
                    };
                    (Some(scalar), Some(wif))
                } else {
                    (None, None)
                };
                Ok(ProviderDerivedKey {
                    private_key,
                    address: Some(addr.to_string()),
                    private_key_wif,
                    ..ProviderDerivedKey::new(index, pub_key.to_bytes())
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "eddsa")]
    use key_wallet::managed_account::address_pool::AddressPool;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    #[cfg(feature = "eddsa")]
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
    use key_wallet::wallet::Wallet;
    use std::str::FromStr;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";
    const TEST_MNEMONIC_B: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    fn wallet_for(phrase: &str, network: Network) -> Wallet {
        let mnemonic = Mnemonic::from_phrase(phrase).expect("valid mnemonic");
        Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
            .expect("wallet construction")
    }

    #[test]
    fn platform_node_keys_match_golden_vectors_and_differ_across_networks() {
        let (mn, tn) = (Network::Mainnet, Network::Testnet);
        let wallet = wallet_for(TEST_MNEMONIC, mn);
        let seed = wallet.wallet_seed_bytes().unwrap();
        let keys = derive_platform_node_public_keys(&wallet, mn, 20).unwrap();
        assert_eq!(keys.len(), 20);
        for (i, k) in keys.iter().enumerate() {
            assert_eq!(k.index, i as u32);
            let nid =
                EddsaPkHash::from(EddsaPkBytes::from_bytes(k.public_key)).to_canonical_bytes();
            let sk =
                EdDSAAccount::platform_node_key_at(&*seed, mn, ChildIndex::new(i as u32).unwrap())
                    .unwrap();
            assert_eq!(
                (k.node_id, k.public_key),
                (nid, EddsaSecretKey::from(&sk).public_key().to_bytes())
            );
        }
        let mut pubs: Vec<_> = keys.iter().map(|k| k.public_key).collect();
        pubs.sort();
        pubs.dedup();
        assert_eq!(pubs.len(), 20);
        let sk0 = EdDSAAccount::platform_node_key_at(&*seed, mn, ChildIndex::ZERO).unwrap();
        assert_eq!(
            hex::encode(sk0.to_bytes()),
            "5fa238b12be77347abf9b5957bd902d16c6aaca28d25c4267ffacbd7458dceb1"
        );
        assert_eq!(
            hex::encode(keys[0].public_key),
            "3130c14339391cf26a68d86879e180ee9a16b660f5aa91f560f67c0abe8cf789"
        );
        assert_eq!(
            hex::encode(keys[0].node_id),
            "302f2615e6955cce8ed3cff81e8011bfd3a2991f"
        );
        let again = derive_platform_node_public_keys(&wallet, mn, 5).unwrap();
        assert!(keys[..5]
            .iter()
            .zip(&again)
            .all(|(a, b)| a.public_key == b.public_key));
        let tw = wallet_for(TEST_MNEMONIC, tn);
        assert_ne!(
            keys[0].public_key,
            derive_platform_node_public_keys(&tw, tn, 1).unwrap()[0].public_key
        );
    }

    #[test]
    fn operator_keys_match_dashbls_reference_and_reject_mismatched_seed() {
        let (mn, tn) = (Network::Mainnet, Network::Testnet);
        for (net, leg, modern, sec) in [
            (
                mn,
                "078cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875",
                Some("878cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875"),
                "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a",
            ),
            (
                tn,
                "09d8beabae708de1638487f1aff44b38e8c07d9b09f22d76329d6c8ec01e2ad4d030b660bca40ddbd222373a72c5bcef",
                None,
                "3346dfd71627f9f31cad3ee66fe7b673c32cb077b2eb38c621d7e61c30e46dbd",
            ),
        ] {
            let w = wallet_for(TEST_MNEMONIC, net);
            let seed = w.wallet_seed_bytes().unwrap();
            let xpub0 = w.accounts.bls_account_of_type(AccountType::ProviderOperatorKeys).unwrap().operator_public_key_at(ChildIndex::ZERO).unwrap();
            assert_eq!(hex::encode(xpub0.to_bytes_legacy().unwrap()), leg);
            if let Some(m) = modern {
                assert_eq!(hex::encode(xpub0.to_bytes()), m);
            }
            let sk0 = BLSAccount::operator_private_key_at(&*seed, net, ChildIndex::ZERO).unwrap();
            assert_eq!(hex::encode(sk0.to_bytes()), sec);
            assert_eq!(sk0.as_scheme(BlsScheme::Modern).public_key().unwrap().to_bytes(), xpub0.public_key.to_bytes());
        }
        let wa = wallet_for(TEST_MNEMONIC, mn);
        let xpub_a = wa
            .accounts
            .bls_account_of_type(AccountType::ProviderOperatorKeys)
            .unwrap()
            .operator_public_key_at(ChildIndex::ZERO)
            .unwrap()
            .to_bytes()
            .to_vec();
        let (sa, sb) = (
            wa.wallet_seed_bytes().unwrap(),
            wallet_for(TEST_MNEMONIC_B, mn).wallet_seed_bytes().unwrap(),
        );
        assert_ne!(sa, sb);
        assert!(matches!(
            checked_operator_private_bytes_at(&xpub_a, &*sb, mn, 0, true),
            Err(PlatformWalletError::KeyDerivation(_))
        ));
        let ok = checked_operator_private_bytes_at(&xpub_a, &*sa, mn, 0, true).unwrap();
        assert_eq!(
            hex::encode(&*ok.unwrap()),
            "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a"
        );
    }
    #[cfg(feature = "eddsa")]
    #[test]
    fn populate_platform_node_pool_lands_typed_rows_and_validates_atomically() {
        let mn = Network::Mainnet;
        let w = wallet_for(TEST_MNEMONIC, mn);
        let keys = derive_platform_node_public_keys(&w, mn, 5).unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&w, 0);
        populate_platform_node_pool(&mut info, &keys, mn).unwrap();
        fn hardened(m: &ManagedWalletInfo) -> &AddressPool {
            m.accounts
                .provider_platform_keys
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()
                .into_iter()
                .find(|p| p.pool_type() == AddressPoolType::AbsentHardened)
                .unwrap()
        }
        let pool = hardened(&info);
        assert_eq!(
            (pool.addresses().len(), pool.highest_generated()),
            (keys.len(), Some(4))
        );
        for k in &keys {
            let e = pool.addresses().get(&k.index).unwrap();
            assert!(
                matches!(&e.public_key, Some(PublicKeyType::EdDSA(b)) if b.as_slice() == k.public_key)
            );
        }
        let (mut bad_idx, mut dup_id) = (keys[..2].to_vec(), keys[..2].to_vec());
        bad_idx[1].index = 1 << 31;
        dup_id[1].node_id = dup_id[0].node_id;
        for batch in [bad_idx, dup_id] {
            let mut fresh = ManagedWalletInfo::from_wallet(&w, 0);
            assert!(matches!(
                populate_platform_node_pool(&mut fresh, &batch, mn),
                Err(PlatformWalletError::KeyDerivation(_))
            ));
            assert!(hardened(&fresh).addresses().is_empty());
        }
    }

    #[test]
    fn ecdsa_provider_keys_follow_single_dip3_path_and_support_watch_only() {
        for (net, coin) in [(Network::Mainnet, "5'"), (Network::Testnet, "1'")] {
            let w = wallet_for(TEST_MNEMONIC, net);
            let seed = w.wallet_seed_bytes().unwrap();
            let master = ExtendedPrivKey::new_master(net, &*seed).unwrap();
            for (kind, fam) in [
                (ProviderKeyKind::Owner, "2'"),
                (ProviderKeyKind::Voting, "1'"),
            ] {
                let acct = w.accounts.account_of_type(kind.account_type()).unwrap();
                for idx in [0u32, 1, 19] {
                    let derived = acct.derive_from_seed_private_key_at(&*seed, idx).unwrap();
                    let exp_p =
                        DerivationPath::from_str(&format!("m/9'/{coin}/3'/{fam}/{idx}")).unwrap();
                    assert_eq!(provider_ecdsa_key_path(kind, net, idx).unwrap(), exp_p);
                    assert_eq!(
                        derived.inner.to_bytes(),
                        master.derive_priv(&exp_p).unwrap().private_key.to_bytes()
                    );
                }
                if net == Network::Mainnet {
                    let wo = acct.to_watch_only();
                    assert!(
                        wo.is_watch_only && wo.derive_from_seed_private_key_at(&*seed, 19).is_err()
                    );
                    let step =
                        DerivationPath::from(vec![ChildNumber::Normal(ChildIndex::new_const(19))]);
                    let gf = master
                        .derive_priv(&kind.account_type().derivation_path(net))
                        .and_then(|a| a.derive_priv(&step))
                        .unwrap()
                        .to_priv();
                    let single = master
                        .derive_priv(
                            &DerivationPath::from_str(&format!("m/9'/5'/3'/{fam}/19")).unwrap(),
                        )
                        .unwrap();
                    let doubled = master
                        .derive_priv(
                            &DerivationPath::from_str(&format!(
                                "m/9'/5'/3'/{fam}/9'/5'/3'/{fam}/19"
                            ))
                            .unwrap(),
                        )
                        .unwrap();
                    assert_eq!(gf.inner.to_bytes(), single.private_key.to_bytes());
                    assert_ne!(gf.inner.to_bytes(), doubled.private_key.to_bytes());
                }
            }
        }
    }
}
