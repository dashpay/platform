//! ZIP-32 Orchard key derivation (`m / 32' / coin_type' / account'`, coin_type 5 mainnet / 1 testnet).

use dashcore::Network;
use dpp::dashcore::key::rand::rngs::OsRng;
use dpp::dashcore::key::rand::TryRngCore;
use grovedb_commitment_tree::{
    FullViewingKey, IncomingViewingKey, OutgoingViewingKey, PaymentAddress,
    PreparedIncomingViewingKey, Scope, SpendAuthorizingKey, SpendingKey,
};
use platform_encryption::{
    is_shielded_contact_index, shielded_contact_index, shielded_contact_index_key,
    SHIELDED_DIVERSIFIER_INDEX_LEN,
};
use zip32::{AccountId, DiversifierIndex};

use crate::error::PlatformWalletError;

const DASH_COIN_TYPE_MAINNET: u32 = 5;
const DASH_COIN_TYPE_TESTNET: u32 = 1;

/// ZIP-32 derived Orchard key hierarchy (`SpendingKey` is dropped immediately after derivation).
pub struct OrchardKeySet {
    pub full_viewing_key: FullViewingKey,
    pub(crate) spend_auth_key: SpendAuthorizingKey,
    pub incoming_viewing_key: IncomingViewingKey,
    pub outgoing_viewing_key: OutgoingViewingKey,
    pub default_address: PaymentAddress,
}

impl OrchardKeySet {
    /// Derive the Orchard key set from a 32..=252-byte BIP-39 seed.
    pub fn from_seed(
        seed: &[u8],
        network: Network,
        account: u32,
    ) -> Result<Self, PlatformWalletError> {
        if !(32..=252).contains(&seed.len()) {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "seed must be 32..=252 bytes per ZIP-32, got {}",
                seed.len()
            )));
        }
        let coin_type = match network {
            Network::Mainnet => DASH_COIN_TYPE_MAINNET,
            _ => DASH_COIN_TYPE_TESTNET,
        };
        let account_id = AccountId::try_from(account).map_err(|_| {
            PlatformWalletError::ShieldedKeyDerivation(format!("invalid account index: {account}"))
        })?;
        let sk = SpendingKey::from_zip32_seed(seed, coin_type, account_id).map_err(|e| {
            PlatformWalletError::ShieldedKeyDerivation(format!("ZIP-32 derivation failed: {e}"))
        })?;
        let fvk = FullViewingKey::from(&sk);
        Ok(Self {
            spend_auth_key: SpendAuthorizingKey::from(&sk),
            incoming_viewing_key: fvk.to_ivk(Scope::External),
            outgoing_viewing_key: fvk.to_ovk(Scope::External),
            default_address: fvk.address_at(0u32, Scope::External),
            full_viewing_key: fvk,
        })
    }

    /// Derive an external payment address at `index`.
    pub fn address_at(&self, index: u32) -> PaymentAddress {
        self.full_viewing_key.address_at(index, Scope::External)
    }

    /// Pre-compute the incoming viewing key for batch trial decryption.
    pub fn prepared_ivk(&self) -> PreparedIncomingViewingKey {
        PreparedIncomingViewingKey::new(&self.incoming_viewing_key)
    }

    /// Strip `spend_auth_key` and return viewing-grade keys for coordinator sync.
    pub fn viewing_keys(&self) -> AccountViewingKeys {
        AccountViewingKeys {
            full_viewing_key: self.full_viewing_key.clone(),
            incoming_viewing_key: self.incoming_viewing_key.clone(),
            prepared_ivk: self.prepared_ivk(),
            outgoing_viewing_key: self.outgoing_viewing_key.clone(),
            default_address: self.default_address,
        }
    }
}

/// Viewing-grade subset of [`OrchardKeySet`] (no spend authority), fully reconstructible from
/// its 96-byte raw FVK encoding.
#[derive(Clone)]
pub struct AccountViewingKeys {
    pub full_viewing_key: FullViewingKey,
    pub incoming_viewing_key: IncomingViewingKey,
    pub prepared_ivk: PreparedIncomingViewingKey,
    pub outgoing_viewing_key: OutgoingViewingKey,
    pub default_address: PaymentAddress,
}

impl AccountViewingKeys {
    /// Derive external IVK, OVK, default address (index 0), and prepared IVK from `fvk`.
    pub fn from_full_viewing_key(fvk: FullViewingKey) -> Self {
        let incoming_viewing_key = fvk.to_ivk(Scope::External);
        let prepared_ivk = PreparedIncomingViewingKey::new(&incoming_viewing_key);
        Self {
            outgoing_viewing_key: fvk.to_ovk(Scope::External),
            default_address: fvk.address_at(0u32, Scope::External),
            full_viewing_key: fvk,
            incoming_viewing_key,
            prepared_ivk,
        }
    }

    /// Raw 96-byte FVK encoding (`ak || nk || rivk`).
    pub fn to_fvk_bytes(&self) -> [u8; 96] {
        self.full_viewing_key.to_bytes()
    }

    /// Reconstruct from a canonical 96-byte FVK encoding.
    pub fn from_fvk_bytes(bytes: &[u8; 96]) -> Result<Self, PlatformWalletError> {
        let fvk = FullViewingKey::from_bytes(bytes).ok_or_else(|| {
            PlatformWalletError::ShieldedKeyDerivation(
                "persisted Orchard full viewing key bytes are not a canonical encoding".into(),
            )
        })?;
        Ok(Self::from_full_viewing_key(fvk))
    }

    /// Random external payment address below `2^87`, excluding index 0 and contact indices.
    pub fn fresh_address(&self) -> Result<PaymentAddress, PlatformWalletError> {
        self.fresh_address_from(&mut OsRng)
    }

    fn fresh_address_from<R: TryRngCore>(
        &self,
        rng: &mut R,
    ) -> Result<PaymentAddress, PlatformWalletError> {
        let mut index = [0u8; 11];
        while index == [0u8; 11] || is_shielded_contact_index(&index) {
            rng.try_fill_bytes(&mut index).map_err(|_| {
                PlatformWalletError::ShieldedKeyDerivation(
                    "shielded fresh address: randomness unavailable".into(),
                )
            })?;
        }
        Ok(self
            .full_viewing_key
            .address_at(DiversifierIndex::from(index), Scope::External))
    }

    /// True if raw 43-byte `recipient` belongs to this account at any external diversifier index.
    pub(crate) fn is_own_recipient(&self, recipient: &[u8]) -> bool {
        let Ok(raw): Result<[u8; 43], _> = recipient.try_into() else {
            return false;
        };
        let Some(addr) =
            Option::<PaymentAddress>::from(PaymentAddress::from_raw_address_bytes(&raw))
        else {
            return false;
        };
        self.incoming_viewing_key.diversifier_index(&addr).is_some()
    }

    /// Deterministic per-contact external address for `(owner_id, to_user_id, account_reference)`.
    pub fn contact_address(
        &self,
        owner_id: &[u8; 32],
        to_user_id: &[u8; 32],
        account_reference: u64,
    ) -> PaymentAddress {
        let index = self.contact_index(owner_id, to_user_id, account_reference);
        self.full_viewing_key
            .address_at(DiversifierIndex::from(index), Scope::External)
    }

    /// 87-bit-flagged diversifier index corresponding to [`Self::contact_address`].
    pub fn contact_index(
        &self,
        owner_id: &[u8; 32],
        to_user_id: &[u8; 32],
        account_reference: u64,
    ) -> [u8; SHIELDED_DIVERSIFIER_INDEX_LEN] {
        let index_key = shielded_contact_index_key(&self.to_fvk_bytes());
        shielded_contact_index(&index_key, owner_id, to_user_id, account_reference)
    }

    /// Contact-range diversifier index of `address` in this account, or `None` if foreign or non-contact.
    pub fn contact_index_of(
        &self,
        address: &PaymentAddress,
    ) -> Option<[u8; SHIELDED_DIVERSIFIER_INDEX_LEN]> {
        self.incoming_viewing_key
            .diversifier_index(address)
            .map(|index| *index.as_bytes())
            .filter(is_shielded_contact_index)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_kit::TEST_SEED;
    use super::*;

    const DIP_SEED: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc1\
         9a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";
    const DIP_IDENTITY_ACCOUNT: u32 = 0x4000_0000;
    const DIP_OWNER: [u8; 32] = [0x11; 32];
    const DIP_BOB: [u8; 32] = [0x22; 32];
    const DIP_CAROL: [u8; 32] = [0x33; 32];

    fn testnet_views() -> AccountViewingKeys {
        OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, 0)
            .unwrap()
            .viewing_keys()
    }

    fn dip_account(network: Network, account: u32) -> AccountViewingKeys {
        OrchardKeySet::from_seed(&hex::decode(DIP_SEED).unwrap(), network, account)
            .unwrap()
            .viewing_keys()
    }

    struct ScriptedRng(Vec<[u8; 11]>);

    impl TryRngCore for ScriptedRng {
        type Error = &'static str;
        fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
            Err("unused")
        }
        fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
            Err("unused")
        }
        fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
            if self.0.is_empty() {
                return Err("exhausted");
            }
            dst.copy_from_slice(&self.0.remove(0));
            Ok(())
        }
    }

    #[test]
    fn key_derivation_vectors_and_fvk_roundtrip() {
        // Official zcash-test-vectors vector 0 (`orchard_key_components.py`).
        let tv_sk: [u8; 32] =
            hex::decode("5d7a8f739a2d9e945b0ce152a8049e294c4d6e66b164939daffa2ef6ee692148")
                .unwrap()
                .try_into()
                .unwrap();
        let sk = Option::<SpendingKey>::from(SpendingKey::from_bytes(tv_sk)).unwrap();
        let fvk = FullViewingKey::from(&sk);
        assert_eq!(
            hex::encode(fvk.to_ivk(Scope::External).to_bytes()),
            "31d6a685be570f9faf3ca8b052e887840b2c9f8d67224ca82aefb9e2ee5bedaf\
             85c8b5cd1ac3ec3ad7092132f97f0178b075c81a139fd460bbe0dfcd75514724"
        );
        assert_eq!(
            hex::encode(fvk.to_ovk(Scope::External).as_ref()),
            "bcc7065e59910b35993f59505be209b14bf02488750bbc8b1acdcf108c362004"
        );
        assert_eq!(
            hex::encode(fvk.address_at(0u32, Scope::External).to_raw_address_bytes()),
            "8ff3386971cb64b8e7789908dd8ebd7de92a68e586a34db8fea999efd2016fae76750afae7ee941646bcb9"
        );

        let a = OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, 0).unwrap();
        let b = OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, 0).unwrap();
        let addr_a = a.default_address.to_raw_address_bytes();
        assert_eq!(addr_a, b.default_address.to_raw_address_bytes());
        assert_eq!(
            a.incoming_viewing_key.to_bytes(),
            b.incoming_viewing_key.to_bytes()
        );
        assert_eq!(
            hex::encode(addr_a),
            "ee9f8174f92a3f035570ecbfe969aeb46f5e2f64ad69f78d34316c47ea38c2f0085b5788bebf478ce736a8"
        );
        assert_eq!(
            hex::encode(a.incoming_viewing_key.to_bytes()),
            "fae18cbcf032c37f646b0e3f211bda62dc79535f5276abbf274f46ba1d28d571946102f72db50fd672aadddc8346c513221c82e3fbc0c62058a2effb9669f228"
        );

        assert_ne!(
            OrchardKeySet::from_seed(&TEST_SEED, Network::Mainnet, 0)
                .unwrap()
                .default_address
                .to_raw_address_bytes(),
            addr_a
        );
        assert_eq!(
            OrchardKeySet::from_seed(&TEST_SEED, Network::Devnet, 0)
                .unwrap()
                .default_address
                .to_raw_address_bytes(),
            addr_a
        );
        assert_ne!(
            OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, 1)
                .unwrap()
                .default_address
                .to_raw_address_bytes(),
            addr_a
        );
        assert!(OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, 1 << 31).is_err());
        assert!(OrchardKeySet::from_seed(&[0u8; 16], Network::Testnet, 0).is_err());

        let orig = a.viewing_keys();
        let rest = AccountViewingKeys::from_fvk_bytes(&orig.to_fvk_bytes()).unwrap();
        assert_eq!(
            rest.full_viewing_key.to_bytes(),
            orig.full_viewing_key.to_bytes()
        );
        assert_eq!(
            rest.incoming_viewing_key.to_bytes(),
            orig.incoming_viewing_key.to_bytes()
        );
        assert_eq!(
            rest.outgoing_viewing_key.as_ref(),
            orig.outgoing_viewing_key.as_ref()
        );
        assert_eq!(rest.default_address.to_raw_address_bytes(), addr_a);
        assert!(AccountViewingKeys::from_fvk_bytes(&[0xFFu8; 96]).is_err());
    }

    #[test]
    fn fresh_address_redraws_excluded_ranges_and_ownership_checks() {
        let views = testnet_views();
        let def_raw = views.default_address.to_raw_address_bytes();
        let (a, b) = (
            views.fresh_address().unwrap(),
            views.fresh_address().unwrap(),
        );
        let (ar, br) = (a.to_raw_address_bytes(), b.to_raw_address_bytes());
        assert!(ar != br && ar != def_raw && br != def_raw);

        let mut next = [0u8; 11];
        next[0] = 7;
        let mut rng = ScriptedRng(vec![[0u8; 11], next]);
        let addr = views.fresh_address_from(&mut rng).unwrap();
        assert!(rng.0.is_empty());
        assert_eq!(
            addr.to_raw_address_bytes(),
            views
                .full_viewing_key
                .address_at(DiversifierIndex::from(next), Scope::External)
                .to_raw_address_bytes()
        );

        let (mut first, mut below) = ([0u8; 11], [0xFFu8; 11]);
        (first[10], below[10]) = (0x80, 0x7F);
        let mut rng = ScriptedRng(vec![first, [0xFFu8; 11], below]);
        let addr = views.fresh_address_from(&mut rng).unwrap();
        assert!(rng.0.is_empty());
        assert_eq!(
            addr.to_raw_address_bytes(),
            views
                .full_viewing_key
                .address_at(DiversifierIndex::from(below), Scope::External)
                .to_raw_address_bytes()
        );
        assert_eq!(views.contact_index_of(&addr), None);
        assert!(views.is_own_recipient(&addr.to_raw_address_bytes()));
        for _ in 0..64 {
            assert_eq!(
                views.contact_index_of(&views.fresh_address().unwrap()),
                None
            );
        }
        for draws in [vec![], vec![[0u8; 11]]] {
            assert!(matches!(
                views.fresh_address_from(&mut ScriptedRng(draws)),
                Err(PlatformWalletError::ShieldedKeyDerivation(_))
            ));
        }

        let foreign = OrchardKeySet::from_seed(&[0x24u8; 64], Network::Testnet, 0)
            .unwrap()
            .viewing_keys();
        assert!(views.is_own_recipient(&def_raw));
        assert!(views.is_own_recipient(&ar));
        assert!(!views.is_own_recipient(&foreign.default_address.to_raw_address_bytes()));
        assert!(!views.is_own_recipient(&foreign.fresh_address().unwrap().to_raw_address_bytes()));
        assert!(!views.is_own_recipient(&ar[..42]));
        assert!(!views.is_own_recipient(&[0xFFu8; 43]));
    }

    #[test]
    fn should_derive_dip_identity_and_contact_vectors() {
        for (network, account, fvk, profile_address) in [
            (
                Network::Mainnet,
                DIP_IDENTITY_ACCOUNT,
                "c0120eb660f8dd2f769e199bcc540476fec169b60f3e7508ffd42a21bd274337\
                 b2301310b489575eb68a8adacfed66b88fd07b961d1ca366c7e7e6e619b29a2b\
                 fce2cf9cb05a6439997f6f7ad4d9eb4b3d5a0672e571036cff9c8a600439063d",
                "e126993647eb0c9a4b476e2823380ead099e803ea52c980146e6fa42cfeb9d2ef8f7b1d6e764821d706397",
            ),
            (
                Network::Mainnet,
                DIP_IDENTITY_ACCOUNT + 1,
                "5317987e38a2dd272cebe41d317c33980e53d77c14ed166abc097aaaa1612837\
                 d315ce0f5dc87a85557ce30362cd330aaf0396b51c4970e2ddd7e7861dc06922\
                 4581992d96f19f367bff3f7bbfee475fd5f61e8edccc550d98d9e2f98f7fdb0c",
                "936389bea5f4472a82d8c933ce9763f88ce0d8955ebc61b0cbe42914350f1c9b38978c673e4a1247b890ba",
            ),
            (
                Network::Testnet,
                DIP_IDENTITY_ACCOUNT,
                "e82418aaf0c953565e04048cedfecb0fcd0bd1f9a5ab05be2d36a4fbcc5cd404\
                 6aecdbc3837ace5abf1b727bded47346872cdee34bdd36521ae81031fd92f00e\
                 cfd073865caa1e41baae4f378be748672b77c55e631f2ac2e7ccb2d205095c35",
                "335feafaef3927edd1dffc09b7af7f2d14be582f5ba3a4501c691f044a4af5a881ddd3951496c6a877c32f",
            ),
        ] {
            let keys = dip_account(network, account);
            assert_eq!(hex::encode(keys.to_fvk_bytes()), fvk);
            assert_eq!(hex::encode(keys.default_address.to_raw_address_bytes()), profile_address);
        }

        let keys = dip_account(Network::Mainnet, DIP_IDENTITY_ACCOUNT);
        for (to_user_id, account_reference, index, address) in [
            (
                DIP_BOB,
                0x0123_4567,
                "f90d5349d8530cf76835d0",
                "25611685f1aa7c3b7a2f7a758ea2f98ca16e32e20e0d3b403a1d81421f1185d67f47054ae98e55e05e839c",
            ),
            (
                DIP_CAROL,
                0x0123_4567,
                "a5ca8646a33e3db572ca94",
                "a7a566b9a2ff0c79c3155371ca1936c6e0ccfd19d772e290cbf9cfb35c763f5cee6733e89c300960ade0a7",
            ),
            (
                DIP_BOB,
                0x1123_4567,
                "4d2ff123168ee0a07ff5b2",
                "8b9e1e782d79eae3c6d4420caf1bd38ef3385383d88f1a87a69a4b048f8602964e5be3b9de6fa8f289c527",
            ),
        ] {
            let derived = keys.contact_address(&DIP_OWNER, &to_user_id, account_reference);
            assert_eq!(hex::encode(derived.to_raw_address_bytes()), address);
            assert_eq!(keys.contact_index_of(&derived).map(hex::encode), Some(index.to_string()));
        }

        let to_bob = keys.contact_address(&DIP_OWNER, &DIP_BOB, 0x0123_4567);
        assert_eq!(keys.contact_index_of(&keys.default_address), None);
        assert_eq!(
            keys.contact_index_of(&keys.full_viewing_key.address_at(7u32, Scope::External)),
            None
        );
        let other = dip_account(Network::Mainnet, DIP_IDENTITY_ACCOUNT + 1);
        assert_ne!(
            other
                .contact_address(&DIP_OWNER, &DIP_BOB, 0x0123_4567)
                .to_raw_address_bytes(),
            to_bob.to_raw_address_bytes()
        );
        assert_eq!(other.contact_index_of(&to_bob), None);
    }
}
