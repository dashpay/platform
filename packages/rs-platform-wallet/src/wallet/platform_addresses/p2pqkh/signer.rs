//! Seed-backed [`Signer`] for a wallet's `P2pqkh` platform addresses.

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

/// Signs spends from a wallet's `P2pqkh` addresses using keys derived on demand from its BIP-39
/// seed (emitting full public-key witnesses with `store_public_key = false`).
pub struct P2pqkhSeedSigner {
    /// Heap-allocated zeroizing seed so moves never leave stack copies behind.
    seed: Box<Zeroizing<[u8; 64]>>,
    network: Network,
    slots: BTreeMap<P2pqkhAddressHash, P2pqkhAddressSlot>,
}

impl fmt::Debug for P2pqkhSeedSigner {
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
            slots: book.records().map(|r| (r.hash, r.slot)).collect(),
        }
    }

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

/// Composite signer delegating `P2pqkh` addresses to [`P2pqkhSeedSigner`] and all others to `other`.
pub struct WithP2pqkhSigner<'a, S> {
    pub p2pqkh: &'a P2pqkhSeedSigner,
    pub other: &'a S,
}

impl<S> fmt::Debug for WithP2pqkhSigner<'_, S> {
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
mod tests {
    use dpp::address_funds::AddressFundsFeeStrategyStep;
    use dpp::serialization::Signable;
    use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
    use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
    use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
    use dpp::version::PlatformVersion;

    use super::*;
    use crate::test_support::doubles::StubPlatformSigner;
    use crate::wallet::platform_addresses::test_harness::{p2pqkh_book, test_seed};

    #[tokio::test]
    async fn should_sign_verifiable_witnesses_and_transfer_transitions() {
        let book = p2pqkh_book(2);
        let signer = P2pqkhSeedSigner::new(&test_seed(), Network::Testnet, &book);
        let pv = PlatformVersion::latest();
        let addrs: Vec<_> = book.records().map(|r| r.address()).collect();

        for addr in &addrs {
            assert!(signer.can_sign_with(addr));
            let w = signer
                .sign_create_witness(addr, b"signable bytes")
                .await
                .expect("signs");
            assert_eq!(w.p2pqkh_form(), Some(P2pqkhWitnessForm::CarriesPublicKey));
            assert_eq!(w.public_key_to_store(), None);
            addr.verify_bytes_against_witness(&w, None, b"signable bytes", pv)
                .expect("ok");
            assert!(addr
                .verify_bytes_against_witness(&w, None, b"other", pv)
                .is_err());
            let sig = signer.sign(addr, b"signable bytes").await.expect("sign");
            assert!(matches!(w, AddressWitness::P2pqkh { signature, .. } if signature == sig));
        }

        let [from, to] = addrs[..] else {
            panic!("two addresses")
        };
        let tx = AddressFundsTransferTransition::try_from_inputs_with_signer(
            BTreeMap::from([(from, (1, 1_000_000_000))]),
            BTreeMap::from([(to, 1_000_000_000)]),
            vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
            &signer,
            0,
            pv,
        )
        .await
        .expect("signed transfer");
        let signable = tx.signable_bytes().expect("signable bytes");
        let StateTransition::AddressFundsTransfer(t) = &tx else {
            panic!("transfer")
        };
        let [w] = &t.witnesses()[..] else {
            panic!("one witness")
        };
        assert!(w.is_p2pqkh());
        from.verify_bytes_against_witness(w, None, &signable, pv)
            .expect("verifies");
        assert!(to
            .verify_bytes_against_witness(w, None, &signable, pv)
            .is_err());
    }

    #[tokio::test]
    async fn should_refuse_unknown_addresses_wrong_seed_and_redact_debug() {
        let book = p2pqkh_book(2);
        let owned = book.records().next().expect("addr").address();
        let signer = P2pqkhSeedSigner::new(&test_seed(), Network::Testnet, &book);

        for unknown in [
            PlatformAddress::P2pqkh([9; 32]),
            PlatformAddress::P2pkh([9; 20]),
            PlatformAddress::P2pqsh([9; 32]),
        ] {
            assert!(!signer.can_sign_with(&unknown));
            let res = signer.sign_create_witness(&unknown, b"data").await;
            assert!(matches!(res, Err(ProtocolError::AddressWitnessError(_))));
            assert!(signer.sign(&unknown, b"data").await.is_err());
        }

        let mut wrong_seed = *test_seed();
        wrong_seed[0] ^= 1;
        let wrong = P2pqkhSeedSigner::new(&wrong_seed, Network::Testnet, &book);
        assert!(wrong.can_sign_with(&owned));
        let res = wrong.sign_create_witness(&owned, b"data").await;
        assert!(matches!(res, Err(ProtocolError::AddressWitnessError(_))));
        let mainnet = P2pqkhSeedSigner::new(&test_seed(), Network::Mainnet, &book);
        assert!(mainnet.sign_create_witness(&owned, b"data").await.is_err());

        let redacted = P2pqkhSeedSigner::new(&[0xAB; 64], Network::Testnet, &book);
        let printed = format!("{redacted:?}");
        assert!(printed.contains("addresses: 2") && !printed.contains("171"));

        let other = StubPlatformSigner::accepting().with_filter(PlatformAddress::is_p2pkh);
        let combined = WithP2pqkhSigner {
            p2pqkh: &signer,
            other: &other,
        };
        let dbg = format!("{combined:?}");
        assert!(dbg.contains("addresses: 2") && !dbg.contains("StubPlatformSigner"));

        let p2pkh = PlatformAddress::P2pkh([4; 20]);
        assert!(combined.can_sign_with(&owned) && combined.can_sign_with(&p2pkh));
        assert!(!combined.can_sign_with(&PlatformAddress::P2sh([4; 20])));
        assert!(combined
            .sign_create_witness(&owned, b"data")
            .await
            .expect("pq")
            .is_p2pqkh());
        assert!(combined
            .sign_create_witness(&p2pkh, b"data")
            .await
            .expect("p")
            .is_p2pkh());
        assert_eq!(
            combined.sign(&p2pkh, b"data").await.expect("s"),
            BinaryData::new(vec![0; 65])
        );
    }
}
