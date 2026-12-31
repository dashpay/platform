//! Signs spends from a wallet's `P2pqkh` addresses with keys derived from its seed.

use std::collections::{BTreeMap, BTreeSet};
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
/// It holds no key for a `P2pqsh` address (a key set with a threshold) and refuses to sign for
/// one. The wallet derives no such address: it can pay to one, and has no key to spend from one.
/// A spend is a co-signing flow between the holders of the keys, which no shipped signer has.
pub struct P2pqkhSeedSigner {
    seed: Box<Zeroizing<[u8; 64]>>,
    network: Network,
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
    pub(crate) fn new(seed: &[u8; 64], network: Network, book: &P2pqkhAddressBook) -> Self {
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

/// Stands in for a [`WithP2pqkhSigner`] while a spend is planned without the seed: it names
/// the addresses that signer would sign for, and signs nothing.
pub(super) struct HeldP2pqkhAddresses<'a, S> {
    /// The `P2pqkh` addresses the wallet holds, and so its seed signs for.
    pub(super) held: BTreeSet<PlatformAddress>,
    /// Signs for every other address.
    pub(super) other: &'a S,
}

impl<S> fmt::Debug for HeldP2pqkhAddresses<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeldP2pqkhAddresses")
            .field("held", &self.held.len())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl<S: Signer<PlatformAddress>> Signer<PlatformAddress> for HeldP2pqkhAddresses<'_, S> {
    async fn sign(&self, key: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(plans_only(key))
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(plans_only(key))
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        self.held.contains(key) || self.other.can_sign_with(key)
    }
}

fn plans_only(address: &PlatformAddress) -> ProtocolError {
    ProtocolError::AddressWitnessError(format!(
        "a spend that is only planned is not signed for the address {address}"
    ))
}

#[cfg(test)]
mod tests;
