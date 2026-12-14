use super::*;
use crate::wallet::platform_addresses::p2pqkh::derivation::{
    P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE,
};
use dpp::address_funds::AddressFundsFeeStrategyStep;
use dpp::serialization::Signable;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::version::PlatformVersion;
use key_wallet::Mnemonic;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

/// A book of the first two addresses of the test mnemonic, as the seed derives them.
fn book() -> P2pqkhAddressBook {
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed(), Network::Testnet, &[branch])
        .expect("derives")
        .into_iter()
        .take(2)
    {
        book.insert_derived(slot, hash).expect("a new address");
    }
    book
}

fn addresses(book: &P2pqkhAddressBook) -> Vec<PlatformAddress> {
    book.records().map(|record| record.address()).collect()
}

#[tokio::test]
async fn should_sign_a_witness_platform_verifies_for_the_address() {
    let book = book();
    let signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let platform_version = PlatformVersion::latest();
    let data = b"signable bytes";

    for address in addresses(&book) {
        assert!(signer.can_sign_with(&address));
        let witness = signer
            .sign_create_witness(&address, data)
            .await
            .expect("signs");
        // The full witness: it carries the key and does not ask to have it stored.
        assert_eq!(
            witness.p2pqkh_form(),
            Some(P2pqkhWitnessForm::CarriesPublicKey)
        );
        assert_eq!(witness.public_key_to_store(), None);
        address
            .verify_bytes_against_witness(&witness, None, data, platform_version)
            .expect("the witness verifies for its address");
        // And for no other data.
        assert!(address
            .verify_bytes_against_witness(&witness, None, b"other bytes", platform_version)
            .is_err());

        // `sign` gives the signature of that witness.
        let signature = signer.sign(&address, data).await.expect("signs");
        let AddressWitness::P2pqkh {
            signature: witness_signature,
            ..
        } = witness
        else {
            panic!("a P2PQKH witness");
        };
        assert_eq!(signature, witness_signature);
    }
}

/// The signer as a transfer uses it: dpp builds the transition, asks the signer for the
/// witness of its one input, and that witness verifies for the input's address over the
/// transition's signable bytes.
#[tokio::test]
async fn should_sign_a_transfer_that_spends_from_an_address_of_the_wallet() {
    let book = book();
    let signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let platform_version = PlatformVersion::latest();
    let [from, to] = addresses(&book)[..] else {
        panic!("two addresses");
    };

    let transition = AddressFundsTransferTransition::try_from_inputs_with_signer(
        BTreeMap::from([(from, (1, 1_000_000_000))]),
        BTreeMap::from([(to, 1_000_000_000)]),
        vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
        &signer,
        0,
        platform_version,
    )
    .await
    .expect("the transition is built and signed");

    let signable_bytes = transition.signable_bytes().expect("signable bytes");
    let StateTransition::AddressFundsTransfer(transfer) = &transition else {
        panic!("an address funds transfer");
    };
    let [witness] = &transfer.witnesses()[..] else {
        panic!("one witness for one input");
    };
    assert!(witness.is_p2pqkh());
    from.verify_bytes_against_witness(witness, None, &signable_bytes, platform_version)
        .expect("the witness spends from the input address");
    assert!(to
        .verify_bytes_against_witness(witness, None, &signable_bytes, platform_version)
        .is_err());
}

#[tokio::test]
async fn should_not_sign_for_an_address_it_holds_no_key_for() {
    let signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book());
    for address in [
        PlatformAddress::P2pqkh([9; 32]),
        PlatformAddress::P2pkh([9; 20]),
        PlatformAddress::P2pqsh([9; 32]),
    ] {
        assert!(!signer.can_sign_with(&address));
        assert!(matches!(
            signer.sign_create_witness(&address, b"data").await,
            Err(ProtocolError::AddressWitnessError(_))
        ));
        assert!(signer.sign(&address, b"data").await.is_err());
    }
}

/// A signer handed another seed than the one the addresses were derived from makes no
/// witness: the key it derives does not hash to the address.
#[tokio::test]
async fn should_refuse_to_sign_with_a_key_that_is_not_the_addresss() {
    let book = book();
    let mut other = *seed();
    other[0] ^= 1;
    let signer = P2pqkhSeedSigner::new(&other, Network::Testnet, &book);
    let address = addresses(&book)[0];
    // It lists the address, as it cannot tell before deriving.
    assert!(signer.can_sign_with(&address));
    assert!(matches!(
        signer.sign_create_witness(&address, b"data").await,
        Err(ProtocolError::AddressWitnessError(_))
    ));
    // The same seed on another network derives other keys too.
    let signer = P2pqkhSeedSigner::new(&seed(), Network::Mainnet, &book);
    assert!(signer.sign_create_witness(&address, b"data").await.is_err());
}

#[test]
fn should_not_print_the_seed() {
    let signer = P2pqkhSeedSigner::new(&[0xAB; 64], Network::Testnet, &book());
    let printed = format!("{signer:?}");
    assert!(printed.contains("addresses: 2"));
    assert!(!printed.to_lowercase().contains("ab, ab"));
    assert!(!printed.contains("171"));

    // Nor does the combined signer, which prints nothing of the other signer either.
    let other = OtherSigner;
    let combined = format!(
        "{:?}",
        WithP2pqkhSigner {
            p2pqkh: &signer,
            other: &other,
        }
    );
    assert!(combined.contains("addresses: 2"));
    assert!(!combined.contains("OtherSigner"));
    assert!(!combined.contains("171"));
}

/// A signer of another kind of address, which records what it was asked.
#[derive(Debug, Default)]
struct OtherSigner;

#[async_trait]
impl Signer<PlatformAddress> for OtherSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Ok(BinaryData::new(vec![1]))
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: BinaryData::new(vec![1]),
        })
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        key.is_p2pkh()
    }
}

#[tokio::test]
async fn should_hand_every_other_address_to_the_other_signer() {
    let book = book();
    let p2pqkh = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let other = OtherSigner;
    let signer = WithP2pqkhSigner {
        p2pqkh: &p2pqkh,
        other: &other,
    };
    let owned = addresses(&book)[0];
    let p2pkh = PlatformAddress::P2pkh([4; 20]);

    assert!(signer.can_sign_with(&owned));
    assert!(signer.can_sign_with(&p2pkh));
    assert!(!signer.can_sign_with(&PlatformAddress::P2sh([4; 20])));
    assert!(signer
        .sign_create_witness(&owned, b"data")
        .await
        .expect("signs")
        .is_p2pqkh());
    assert!(signer
        .sign_create_witness(&p2pkh, b"data")
        .await
        .expect("signs")
        .is_p2pkh());
    assert_eq!(
        signer.sign(&p2pkh, b"data").await.expect("signs"),
        BinaryData::new(vec![1])
    );
}
