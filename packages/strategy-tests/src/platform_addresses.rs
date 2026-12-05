//! The platform addresses the strategies credit and spend from, by protocol version.
//!
//! A protocol version may refuse to credit some address types (dpp's
//! `validate_credited_address_types`; from protocol version 16 it refuses `P2pkh` and `P2sh`).
//! Where a strategy creates an address to credit, it creates one of a type the version accepts,
//! and it picks no existing address of a refused type as an output. An address of a refused
//! type stays spendable, so an input is any funded address the signer holds the key of.
//!
//! An input that spends from a `P2pqkh` address carries the public key and the signature of its
//! ML-DSA-65 key, over 5 KB, so a transition holds only a few of them within
//! `max_state_transition_size`: [`max_p2pqkh_inputs_per_transition`] says how many.

use dpp::address_funds::fee_strategy::AddressFundsFeeStrategyStep;
use dpp::address_funds::{
    validate_credited_address_types, AddressWitness, PlatformAddress, P2PQKH_HASH_SIZE,
};
use dpp::fee::Credits;
use dpp::identity::KeyType;
use dpp::prelude::{AddressNonce, UserFeeIncrease};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::StateTransition;
use dpp::util::ml_dsa_65;
use dpp::version::PlatformVersion;
use rand::RngCore;
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;

/// Whether a transition may credit `address` at `platform_version`, as dpp's rule decides.
pub fn may_be_credited(address: &PlatformAddress, platform_version: &PlatformVersion) -> bool {
    validate_credited_address_types([address], platform_version).is_valid()
}

/// Creates a new address whose key `signer` holds, of a type a transition may credit at
/// `platform_version`: a `P2pkh` address where the version credits one, as every version before
/// 16 does, and otherwise the `P2pqkh` address of an ML-DSA-65 key. Either takes 32 bytes of
/// `rng`, so the values a seeded run draws afterwards do not depend on the type.
pub fn add_random_creditable_address_key<R: RngCore + ?Sized>(
    signer: &mut SimpleSigner,
    rng: &mut R,
    platform_version: &PlatformVersion,
) -> PlatformAddress {
    // The rule refuses by address type, so any hash stands for the type.
    if may_be_credited(&PlatformAddress::P2pkh([0; 20]), platform_version) {
        signer.add_random_address_key(rng)
    } else {
        signer
            .add_random_p2pqkh_address_key(rng)
            .expect("an ML-DSA-65 key pair comes from any 32 byte seed")
    }
}

/// The most inputs spending from a `P2pqkh` address that one transition the strategies build
/// may carry at `platform_version`: as many as fit `max_state_transition_size`, and no more than
/// `max_address_inputs`. Read from the version tables, so it follows a change of either.
///
/// Each such input carries the witness `SimpleSigner` makes for it, with the public key and the
/// signature of an ML-DSA-65 key. The sizes are measured on serialized transfers
/// (`largest_transfer_with_p2pqkh_inputs`), without inputs and with one. Room is kept for a
/// transfer with the most outputs a transition may have and the longest fee strategy; the
/// other transitions the strategies build carry less beside their inputs: at most one output,
/// with a Core script or an identity's few classical keys.
pub fn max_p2pqkh_inputs_per_transition(platform_version: &PlatformVersion) -> usize {
    let reserved = serialized_size(largest_transfer_with_p2pqkh_inputs(0, platform_version));
    let per_input = serialized_size(largest_transfer_with_p2pqkh_inputs(1, platform_version))
        .saturating_sub(reserved);
    let fitting = platform_version
        .system_limits
        .max_state_transition_size
        .saturating_sub(reserved)
        .checked_div(per_input)
        .unwrap_or(u64::MAX);
    usize::try_from(fitting)
        .unwrap_or(usize::MAX)
        .min(usize::from(
            platform_version.dpp.state_transitions.max_address_inputs,
        ))
}

/// A transfer, unsigned, as large as one with `input_count` `P2pqkh` inputs can be at
/// `platform_version`: each input at the largest nonce and amount with the witness
/// `SimpleSigner` makes, which carries an ML-DSA-65 public key
/// (`ml_dsa_65::PUBLIC_KEY_SIZE`) and signature (`ml_dsa_65::SIGNATURE_SIZE`), and
/// `max_address_outputs` outputs, each crediting a `P2pqkh` address the largest amount, with a
/// fee strategy of `max_address_fee_strategies` steps.
fn largest_transfer_with_p2pqkh_inputs(
    input_count: usize,
    platform_version: &PlatformVersion,
) -> AddressFundsTransferTransitionV0 {
    let limits = &platform_version.dpp.state_transitions;
    // Distinct hashes for distinct entries; every hash has the same length.
    let p2pqkh_address = |index: u16| {
        let mut hash = [0; P2PQKH_HASH_SIZE];
        hash[..2].copy_from_slice(&index.to_be_bytes());
        PlatformAddress::P2pqkh(hash)
    };
    let inputs = (0..input_count)
        .map(|index| {
            (
                p2pqkh_address(u16::try_from(index).unwrap_or(u16::MAX)),
                (AddressNonce::MAX, Credits::MAX),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let input_witnesses = inputs
        .keys()
        .map(|_| AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            public_key: vec![0; ml_dsa_65::PUBLIC_KEY_SIZE].into(),
            signature: vec![0; ml_dsa_65::SIGNATURE_SIZE].into(),
            store_public_key: false,
        })
        .collect();
    AddressFundsTransferTransitionV0 {
        inputs,
        // Never signed or validated, so an output may share an input's address.
        outputs: (0..limits.max_address_outputs)
            .map(|index| (p2pqkh_address(index), Credits::MAX))
            .collect(),
        fee_strategy: (0..limits.max_address_fee_strategies)
            .map(AddressFundsFeeStrategyStep::ReduceOutput)
            .collect(),
        user_fee_increase: UserFeeIncrease::MAX,
        input_witnesses,
    }
}

/// The length of `transition` serialized as a state transition, which is what the size limit
/// is checked against.
fn serialized_size(transition: AddressFundsTransferTransitionV0) -> u64 {
    let bytes =
        StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(transition))
            .serialize_to_bytes()
            .expect("a transfer within the serialization limit serializes");
    bytes.len() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[test]
    fn should_create_p2pkh_addresses_to_credit_before_protocol_version_16_and_p2pqkh_after() {
        let mut signer = SimpleSigner::default();
        let mut rng = StdRng::seed_from_u64(1);
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        let latest = PlatformVersion::latest();

        let classical = add_random_creditable_address_key(&mut signer, &mut rng, version_15);
        assert!(
            matches!(classical, PlatformAddress::P2pkh(_)),
            "{classical}"
        );
        assert!(may_be_credited(&classical, version_15));

        let post_quantum = add_random_creditable_address_key(&mut signer, &mut rng, latest);
        assert!(
            matches!(post_quantum, PlatformAddress::P2pqkh(_)),
            "{post_quantum}"
        );
        assert!(may_be_credited(&post_quantum, latest));
        assert!(!may_be_credited(&classical, latest));
    }

    /// A transfer as large as one with that many `P2pqkh` inputs can be fits the size limit,
    /// and one more input would not, unless `max_address_inputs` binds first.
    #[test]
    fn should_fit_as_many_p2pqkh_inputs_as_the_size_limit_holds() {
        let platform_version = PlatformVersion::latest();
        let max_inputs = max_p2pqkh_inputs_per_transition(platform_version);
        assert!(max_inputs >= 1, "no P2pqkh input fits a transition");

        let size_with = |input_count: usize| {
            serialized_size(largest_transfer_with_p2pqkh_inputs(
                input_count,
                platform_version,
            ))
        };
        let max_size = platform_version.system_limits.max_state_transition_size;
        assert!(size_with(max_inputs) <= max_size);
        if max_inputs < usize::from(platform_version.dpp.state_transitions.max_address_inputs) {
            assert!(size_with(max_inputs + 1) > max_size);
        }
    }
}
