//! Finding the identity registered at one of a wallet's identity indices: the lookup by the
//! MASTER keys it may have, and which of the identities found there the wallet holds.

use crate::WalletResult;
use dash_sdk::platform::identity_keys::{
    look_up_identity_index, look_up_seed_identity_index, IdentityFoundByMasterKey,
    IdentityIndexLookup, MasterKeyHash,
};
use dash_sdk::Sdk;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::KeyType;
use dpp::prelude::Identifier;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::identity_handle::{derive_identity_auth_key_hash, MASTER_KEY_INDEX};
use crate::error::PlatformWalletError;

/// Looks up the identity at `identity_index` of the wallet whose BIP39 seed is `seed`, by the
/// SDK's rule (`look_up_seed_identity_index`): by the MASTER keys clients register, in the order
/// that decides which identity a free index takes when several are found at it
/// ([`identity_for_index`]), and only when these find none, by the hash-only MASTER keys older
/// clients registered. What went wrong without ending the lookup is logged.
pub(super) async fn look_up_by_seed(
    sdk: &Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> WalletResult<IdentityIndexLookup> {
    let lookup = look_up_seed_identity_index(sdk, seed, network, identity_index)
        .await
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to derive the master keys at identity index {identity_index}: {e}"
            ))
        })?;
    log_incomplete_answers(&lookup, identity_index);
    Ok(lookup)
}

fn log_incomplete_answers(lookup: &IdentityIndexLookup, identity_index: u32) {
    for (key_type, error) in &lookup.unanswered {
        tracing::warn!(
            identity_index,
            %key_type,
            %error,
            "Failed to query the identity at an index by its master key"
        );
    }
    for identity_id in &lookup.unverified {
        tracing::warn!(
            identity_index,
            %identity_id,
            "an identity names this wallet's master key but holds keys the wallet's seed does \
             not give; it is not taken for the wallet's"
        );
    }
}

/// What a wallet that holds its keys in memory gives to look one of its identity indices up
/// with, read under the wallet manager's lock.
pub(super) enum ResidentMasterKeys {
    /// The wallet's seed. The hashes are derived from it after the lock is released
    /// ([`Self::look_up`]): a post-quantum key pair takes too long to make under it.
    Seed(Zeroizing<[u8; 64]>),
    /// A wallet made from an extended private key has no seed, and the post-quantum keys
    /// derive from the seed only: the hash of its secp256k1 MASTER key alone, the same hash
    /// the SDK gives a wallet with the seed.
    Bip32Hash(MasterKeyHash),
}

impl ResidentMasterKeys {
    pub(super) fn of(wallet: &Wallet, network: Network, identity_index: u32) -> WalletResult<Self> {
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

    pub(super) async fn look_up(
        self,
        sdk: &Sdk,
        network: Network,
        identity_index: u32,
    ) -> WalletResult<IdentityIndexLookup> {
        match self {
            Self::Seed(seed) => look_up_by_seed(sdk, &seed, network, identity_index).await,
            Self::Bip32Hash(hash) => {
                let lookup = look_up_identity_index(sdk, &[hash]).await;
                log_incomplete_answers(&lookup, identity_index);
                Ok(lookup)
            }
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
