//! Finding the identity registered at one of a wallet's identity indices: the hashes its
//! MASTER key may have, and which of the identities found there the wallet holds.
//!
//! Which MASTER keys an index is looked up by, and when an index counts as empty, is the
//! SDK's rule (`dash_sdk::platform::identity_keys`), which the JavaScript SDK's identity
//! search follows too. This module adds what only a wallet has: the lookup of a wallet that
//! holds an extended private key and no seed, and the one identity an index holds in the
//! wallet.

use dash_sdk::platform::identity_keys::{
    master_key_hashes, IdentityFoundByMasterKey, MasterKeyHash,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::KeyType;
use dpp::prelude::Identifier;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::identity_handle::{derive_identity_auth_key_hash, MASTER_KEY_INDEX};
use crate::error::PlatformWalletError;

/// The hashes the identity at `identity_index` of the wallet whose BIP39 seed is `seed` is
/// looked up by, in the SDK's order (`master_key_hashes`): the MASTER key of the type a new
/// identity registers, the secp256k1 MASTER key of DIP-9's BIP32 path, which every identity a
/// wallet registered before protocol version 16 carries, then the MASTER key of each other
/// post-quantum type the seed derives. The order decides which identity a free index takes
/// when several are found at it ([`identity_for_index`]).
pub(super) fn seed_master_key_hashes(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Result<Vec<MasterKeyHash>, PlatformWalletError> {
    master_key_hashes(seed, network, identity_index).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to derive the master keys at identity index {identity_index}: {e}"
        ))
    })
}

/// What a wallet that holds its keys in memory gives to look one of its identity indices up
/// with, read under the wallet manager's lock.
pub(super) enum ResidentMasterKeys {
    /// The wallet's seed. The hashes are derived from it after the lock is released
    /// ([`Self::into_hashes`]): a post-quantum key pair takes too long to make under it.
    Seed(Zeroizing<[u8; 64]>),
    /// A wallet made from an extended private key has no seed, and the post-quantum keys
    /// derive from the seed only: the hash of its secp256k1 MASTER key alone, the same hash
    /// the SDK gives a wallet with the seed. Such a wallet finds the identities it registered
    /// before protocol version 16 and none registered with a post-quantum MASTER key.
    Bip32Hash(MasterKeyHash),
}

impl ResidentMasterKeys {
    /// What `wallet` gives to look its `identity_index` up with. A wallet that holds no
    /// private key (`WalletType::ExternalSignable`, whose seed lives outside the wallet
    /// manager) is refused: its caller resolves the seed and looks the index up from it.
    pub(super) fn of(
        wallet: &Wallet,
        network: Network,
        identity_index: u32,
    ) -> Result<Self, PlatformWalletError> {
        match wallet.wallet_seed_bytes() {
            Some(seed) => Ok(Self::Seed(seed)),
            None => Ok(Self::Bip32Hash(MasterKeyHash {
                key_type: KeyType::ECDSA_SECP256K1,
                hash: derive_identity_auth_key_hash(
                    wallet,
                    network,
                    identity_index,
                    MASTER_KEY_INDEX,
                )?,
            })),
        }
    }

    /// The hashes `identity_index` is looked up by. Call it without the wallet manager's
    /// lock.
    pub(super) fn into_hashes(
        self,
        network: Network,
        identity_index: u32,
    ) -> Result<Vec<MasterKeyHash>, PlatformWalletError> {
        match self {
            Self::Seed(seed) => seed_master_key_hashes(&seed, network, identity_index),
            Self::Bip32Hash(hash) => Ok(vec![hash]),
        }
    }
}

/// What the wallet does with the identities a lookup found at an identity index.
pub(super) enum IdentityForIndex {
    /// The identity the wallet holds at the index, or takes there.
    Taken(Box<IdentityFoundByMasterKey>),
    /// The wallet holds an identity at the index that the lookups did not find. No other
    /// identity replaces it.
    HolderNotFound,
}

/// Chooses, among the identities a lookup found at an identity index (in the order of the
/// hashes that found them), the one the wallet holds there, and names the key types of the
/// MASTER keys that found the others. A wallet holds one identity at an index: its keys are
/// stored and derived by `(identity_index, key_id)`.
///
/// - The index is held (`holder`): the identity that holds it, when it is among those found.
///   No other identity replaces it.
/// - The index is free: the first identity found.
///
/// Every other identity found is left out. That happens only when identities were registered
/// at one index with MASTER keys of different types, which a wallet that looks an index up
/// before it registers there does not do.
///
/// A free index takes the first identity found whether or not the lookups asked before it
/// were answered. An identity Platform proved is taken: holding it back until every lookup
/// answers would keep an identity out of the wallet over a lookup that, for every identity
/// registered so far, finds nothing. The price is paid only where two identities share an
/// index: a lookup that failed can then decide which of them the wallet keeps.
///
/// `found` must not be empty.
pub(super) fn identity_for_index(
    found: Vec<IdentityFoundByMasterKey>,
    holder: Option<Identifier>,
) -> (IdentityForIndex, Vec<KeyType>) {
    let mut taken = None;
    let mut left_out = Vec::new();
    for identity in found {
        if taken.is_none() && holder.is_none_or(|holder| holder == identity.identity.id()) {
            taken = Some(identity);
        } else {
            left_out.push(identity.key_type);
        }
    }
    let choice = match taken {
        Some(taken) => IdentityForIndex::Taken(Box::new(taken)),
        None => IdentityForIndex::HolderNotFound,
    };
    (choice, left_out)
}

/// Logs that identities found at an identity index are not added to the wallet, by the type
/// of the MASTER key that found each. The identities are not named: an event that names two
/// of them and the wallet would record, for whoever reads the log, that they belong together,
/// which the chain does not show.
pub(super) fn warn_of_identities_left_out(
    wallet_id: &[u8; 32],
    identity_index: u32,
    left_out: &[KeyType],
) {
    if left_out.is_empty() {
        return;
    }
    let master_key_types = left_out
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    tracing::warn!(
        wallet_id = %hex::encode(wallet_id),
        identity_index,
        count = left_out.len(),
        master_key_types = %master_key_types,
        "other identities were registered at this identity index with master keys the \
         wallet's seed derives; the wallet holds one identity at an index and does not add \
         them"
    );
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests;
