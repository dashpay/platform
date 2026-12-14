//! Signs spends from a wallet's `P2pqkh` addresses with keys derived from its seed.
//!
//! [`P2pqkhSeedSigner`] is a dpp [`Signer`] of [`PlatformAddress`]es, so it goes wherever an
//! address signer goes: a transfer, a withdrawal, an identity funded from addresses. It holds
//! the wallet's seed for as long as it lives, and derives the key of an address each time it
//! signs for it.
//!
//! It signs the witness that carries the public key and does not ask to have it stored
//! (`AddressWitness::P2pqkh` with `store_public_key` unset), which is valid whatever Platform
//! holds for the address. The two forms that rest on a stored key (store it, then leave it out
//! of later witnesses) are not offered here: storing an ML-DSA-65 key costs about as much as
//! four hundred spends save.
//!
//! [`WithP2pqkhSigner`] puts one in front of another address signer, for a transition that
//! spends from addresses of both kinds.

use std::collections::BTreeMap;
use std::fmt;

use async_trait::async_trait;
use dpp::address_funds::{AddressPublicKey, AddressWitness, P2pqkhWitnessForm, PlatformAddress};
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use key_wallet::Network;
use zeroize::Zeroizing;

use super::book::P2pqkhAddressBook;
use super::derivation::{
    derive_p2pqkh_address_key_from_seed, DerivedP2pqkhAddressKey, P2pqkhAddressHash,
    P2pqkhAddressSlot,
};

/// A signer for the `P2pqkh` addresses a wallet holds, from the wallet's seed.
///
/// Built by
/// [`PlatformAddressWallet::p2pqkh_signer`](crate::wallet::PlatformAddressWallet::p2pqkh_signer),
/// which checks that the seed is the wallet's. It signs for the addresses the wallet held
/// when it was built; build another after deriving more.
pub struct P2pqkhSeedSigner {
    /// The wallet's BIP39 seed, on the heap, so that moving the signer moves a pointer and
    /// leaves no copy of the seed behind where the signer was. Wiped on drop.
    seed: Box<Zeroizing<[u8; 64]>>,
    /// The wallet's network, which decides the coin type its keys derive under.
    network: Network,
    /// Where the key of each address the wallet holds is derived.
    slots: BTreeMap<P2pqkhAddressHash, P2pqkhAddressSlot>,
}

impl fmt::Debug for P2pqkhSeedSigner {
    /// Never the seed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("P2pqkhSeedSigner")
            .field("network", &self.network)
            .field("addresses", &self.slots.len())
            .finish_non_exhaustive()
    }
}

impl P2pqkhSeedSigner {
    /// A signer for the addresses of `book`, with keys derived from `seed` on `network`. The
    /// caller vouches that `seed` is the seed the addresses were derived from; a key that
    /// turns out not to hash to its address is refused when it is asked to sign.
    pub(crate) fn new(seed: &[u8; 64], network: Network, book: &P2pqkhAddressBook) -> Self {
        // Written into its heap allocation, not built on the stack and moved there.
        let mut held = Box::new(Zeroizing::new([0u8; 64]));
        held.copy_from_slice(seed);
        Self {
            seed: held,
            network,
            slots: book
                .records()
                .map(|record| (record.hash, record.slot))
                .collect(),
        }
    }

    /// The key of `address`, derived from the seed and checked against the address.
    ///
    /// # Errors
    /// `AddressWitnessError` when the signer holds no key for the address, and when the key
    /// derived at the address's slot does not hash to it (the seed is not the one the address
    /// was derived from), so a witness that could not verify is never made.
    fn key_of(
        &self,
        address: &PlatformAddress,
    ) -> Result<(P2pqkhAddressSlot, DerivedP2pqkhAddressKey), ProtocolError> {
        let slot = match address {
            PlatformAddress::P2pqkh(hash) => self.slots.get(hash).copied(),
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => {
                None
            }
        }
        .ok_or_else(|| {
            ProtocolError::AddressWitnessError(format!(
                "this signer holds no key for the address {address}"
            ))
        })?;
        let key = derive_p2pqkh_address_key_from_seed(&self.seed, self.network, slot)
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string()))?;
        if key.address() != *address {
            return Err(ProtocolError::AddressWitnessError(format!(
                "the key derived for the address {address} does not hash to it"
            )));
        }
        Ok((slot, key))
    }
}

#[async_trait]
impl Signer<PlatformAddress> for P2pqkhSeedSigner {
    /// The signature of the witness [`Self::sign_create_witness`] makes, by itself.
    async fn sign(&self, key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        let (slot, derived) = self.key_of(key)?;
        AddressPublicKey::sign_witness(
            slot.branch.key_type,
            &derived.private_key,
            P2pqkhWitnessForm::CarriesPublicKey,
            data,
        )
        .map(BinaryData::from)
    }

    /// The witness that carries the public key of `key` and does not ask to have it stored.
    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        // With the public key `key_of` generated and checked against the address, so the key
        // pair is generated once per signature.
        let (_, derived) = self.key_of(key)?;
        AddressWitness::p2pqkh_carrying_public_key(
            &derived.public_key,
            &derived.private_key,
            data,
            false,
        )
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        match key {
            PlatformAddress::P2pqkh(hash) => self.slots.contains_key(hash),
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => {
                false
            }
        }
    }
}

/// An address signer that signs for a wallet's `P2pqkh` addresses with a
/// [`P2pqkhSeedSigner`] and hands every other address to `other`: the signer of a transition
/// that spends from addresses of both kinds.
pub struct WithP2pqkhSigner<'a, S> {
    /// Signs for the `P2pqkh` addresses it holds a key for.
    pub p2pqkh: &'a P2pqkhSeedSigner,
    /// Signs for every other address.
    pub other: &'a S,
}

impl<S> fmt::Debug for WithP2pqkhSigner<'_, S> {
    /// The seed signer as it prints itself, without its seed. The other signer is not
    /// printed: it is the caller's, and what it holds is not this type's to show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WithP2pqkhSigner")
            .field("p2pqkh", &self.p2pqkh)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl<S> Signer<PlatformAddress> for WithP2pqkhSigner<'_, S>
where
    S: Signer<PlatformAddress>,
{
    async fn sign(&self, key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        if self.p2pqkh.can_sign_with(key) {
            self.p2pqkh.sign(key, data).await
        } else {
            self.other.sign(key, data).await
        }
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        if self.p2pqkh.can_sign_with(key) {
            self.p2pqkh.sign_create_witness(key, data).await
        } else {
            self.other.sign_create_witness(key, data).await
        }
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        self.p2pqkh.can_sign_with(key) || self.other.can_sign_with(key)
    }
}

#[cfg(test)]
mod tests;
