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
//! `max_state_transition_size`: [`max_p2pqkh_inputs_per_transition`] says how many beside a
//! transfer's outputs. An identity creation also carries the identity's keys, each with its
//! proof of possession, and an ML-DSA-65 key takes about as much as such an input:
//! [`sign_identity_create_from_addresses_within_size_limit`] leaves out the inputs that do not
//! fit beside them.

use crate::addresses_with_balance::AddressesWithBalance;
use dpp::address_funds::fee_strategy::AddressFundsFeeStrategyStep;
use dpp::address_funds::{
    validate_credited_address_types, AddressFundsFeeStrategy, AddressWitness, PlatformAddress,
    P2PQKH_HASH_SIZE,
};
use dpp::fee::Credits;
use dpp::identity::{Identity, KeyType};
use dpp::prelude::{AddressNonce, UserFeeIncrease};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::StateTransition;
use dpp::util::ml_dsa_65;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use rand::RngCore;
use simple_signer::signer::SimpleSigner;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// The inputs of a transition that spends from addresses: each address with its nonce and the
/// amount taken from it.
pub type AddressInputs = BTreeMap<PlatformAddress, (AddressNonce, Credits)>;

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
/// other transitions the strategies build carry less beside their inputs, at most one output
/// with a Core script, except an identity creation, whose keys may take more: it is signed
/// with [`sign_identity_create_from_addresses_within_size_limit`].
pub fn max_p2pqkh_inputs_per_transition(platform_version: &PlatformVersion) -> usize {
    let reserved = transfer_size(largest_transfer_with_p2pqkh_inputs(0, platform_version));
    let per_input = transfer_size(largest_transfer_with_p2pqkh_inputs(1, platform_version))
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

/// The length of `transition` serialized as a state transition.
fn transfer_size(transition: AddressFundsTransferTransitionV0) -> u64 {
    serialized_size(&StateTransition::AddressFundsTransfer(
        AddressFundsTransferTransition::V0(transition),
    ))
}

/// The length of `state_transition` serialized, which is what `max_state_transition_size` is
/// checked against; `u64::MAX` for one past the encoding limit of a state transition, which
/// does not serialize and so fits no size limit either.
fn serialized_size(state_transition: &StateTransition) -> u64 {
    match state_transition.serialize_to_bytes() {
        Ok(bytes) => bytes.len() as u64,
        Err(ProtocolError::MaxEncodedBytesReachedError { .. }) => u64::MAX,
        Err(error) => panic!("expected the state transition to serialize: {error}"),
    }
}

/// Signs the creation of `identity` from `inputs`, leaving out, and giving back to
/// `addresses_with_balance`, the inputs that do not fit `max_state_transition_size` beside the
/// rest of the transition.
///
/// Beside its inputs the transition carries every key of the identity with its proof of
/// possession: an ML-DSA-65 key and its signature take about as much as a `P2pqkh` input. The
/// cap of [`max_p2pqkh_inputs_per_transition`] keeps room for a transfer's outputs, not for
/// keys, so it can let in more inputs than fit. When the signed transition is too large, the
/// input of the largest amount is kept, which reaches the minimum of the amount range by itself
/// (the first input [`AddressesWithBalance::take_random_amounts_with_range`] takes does), the
/// other inputs are added back, largest amount first, while the transition still fits, the
/// rest are given back, and the transition is signed again. Sizes are measured on the signed
/// transition with inputs left out: a signature has the same size over any bytes.
///
/// `inputs` were taken from `addresses_with_balance` this block, and nothing has staged their
/// addresses since, so giving one back restores its state from before the take
/// ([`AddressesWithBalance::give_back_taken_input`]).
///
/// # Returns
/// The signed transition and the inputs it spends from, or `None`, every input given back,
/// when the input of the largest amount does not fit beside the identity's keys even alone.
pub async fn sign_identity_create_from_addresses_within_size_limit(
    identity: &Identity,
    mut inputs: AddressInputs,
    output: Option<(PlatformAddress, Credits)>,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &SimpleSigner,
    addresses_with_balance: &mut AddressesWithBalance,
    platform_version: &PlatformVersion,
) -> Option<(StateTransition, AddressInputs)> {
    let max_size = platform_version.system_limits.max_state_transition_size;
    // Each round either returns or leaves out at least one input, so it ends.
    loop {
        let state_transition =
            IdentityCreateFromAddressesTransitionV0::try_from_inputs_with_signer(
                identity,
                inputs.clone(),
                output,
                fee_strategy.clone(),
                signer, // identity public key signer
                signer, // address signer
                0,      // user_fee_increase
                platform_version,
            )
            .await
            .expect("expected to create identity from addresses transition");
        let StateTransition::IdentityCreateFromAddresses(
            IdentityCreateFromAddressesTransition::V0(signed),
        ) = &state_transition
        else {
            unreachable!("an identity creation from addresses is signed as one");
        };
        let fitting = inputs_fitting(signed, max_size);
        if fitting.len() == inputs.len() {
            return Some((state_transition, inputs));
        }
        inputs.retain(|address, _| {
            let fits = fitting.contains(address);
            if !fits {
                addresses_with_balance.give_back_taken_input(address);
            }
            fits
        });
        if inputs.is_empty() {
            return None;
        }
    }
}

/// The inputs of `signed` that fit `max_size` beside the rest of the transition: all of them
/// when the transition fits; otherwise the input of the largest amount and, largest amount
/// first, each other input that still fits beside those kept; none when the input of the
/// largest amount does not fit even alone.
fn inputs_fitting(
    signed: &IdentityCreateFromAddressesTransitionV0,
    max_size: u64,
) -> BTreeSet<PlatformAddress> {
    let all = signed.inputs.keys().copied().collect::<BTreeSet<_>>();
    if size_with_inputs(signed, &all) <= max_size {
        return all;
    }
    let mut by_amount = signed
        .inputs
        .iter()
        .map(|(address, (_, amount))| (*address, *amount))
        .collect::<Vec<_>>();
    by_amount.sort_by_key(|(address, amount)| (Reverse(*amount), *address));
    let mut kept = BTreeSet::new();
    for (address, _) in by_amount {
        kept.insert(address);
        if size_with_inputs(signed, &kept) > max_size {
            kept.remove(&address);
            if kept.is_empty() {
                // Without the input of the largest amount the inputs may not reach the minimum.
                break;
            }
        }
    }
    kept
}

/// The length of `signed` serialized with only the inputs in `kept`, and their witnesses.
fn size_with_inputs(
    signed: &IdentityCreateFromAddressesTransitionV0,
    kept: &BTreeSet<PlatformAddress>,
) -> u64 {
    // The witnesses are in the order of the inputs.
    let (inputs, input_witnesses): (AddressInputs, Vec<AddressWitness>) = signed
        .inputs
        .iter()
        .zip(&signed.input_witnesses)
        .filter(|((address, _), _)| kept.contains(*address))
        .map(|((address, entry), witness)| ((*address, *entry), witness.clone()))
        .unzip();
    serialized_size(&StateTransition::from(
        IdentityCreateFromAddressesTransitionV0 {
            public_keys: signed.public_keys.clone(),
            inputs,
            output: signed.output,
            fee_strategy: signed.fee_strategy.clone(),
            user_fee_increase: signed.user_fee_increase,
            input_witnesses,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::{IdentityPublicKey, KeyID, Purpose, SecurityLevel};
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
            transfer_size(largest_transfer_with_p2pqkh_inputs(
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

    /// Adds an ML-DSA-65 key to `identity`, its private key to `signer`.
    fn add_ml_dsa_65_key(
        identity: &mut Identity,
        signer: &mut SimpleSigner,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) {
        let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
            (identity.public_keys().len() + 1) as KeyID,
            rng,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ML_DSA_65,
            None,
            platform_version,
        )
        .expect("expected an ML-DSA-65 key");
        identity.add_public_key(key.clone());
        signer.add_identity_public_key(key, private_key);
    }

    /// An identity with two classical keys, whose private keys `signer` holds.
    fn identity_with_classical_keys(
        signer: &mut SimpleSigner,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Identity {
        let (identity, keys) = Identity::random_identity_with_main_keys_with_private_key::<Vec<_>>(
            2,
            rng,
            platform_version,
        )
        .expect("expected an identity");
        signer.add_identity_public_keys(keys);
        identity
    }

    /// `count` inputs spending from `P2pqkh` addresses `signer` holds the keys of, taken from
    /// `addresses` as `take_random_amounts_with_range` takes them: each address staged with its
    /// nonce bumped and what is left. The amounts differ, the largest 1,000 times `count`.
    fn take_p2pqkh_inputs(
        count: usize,
        signer: &mut SimpleSigner,
        addresses: &mut AddressesWithBalance,
        rng: &mut StdRng,
    ) -> AddressInputs {
        (1..=count as Credits)
            .map(|index| {
                let address = signer
                    .add_random_p2pqkh_address_key(rng)
                    .expect("expected an address");
                let amount = index * 1_000;
                addresses
                    .addresses_with_balance
                    .insert(address, (0, amount + 1));
                addresses
                    .addresses_in_block_with_new_balance
                    .insert(address, (1, 1));
                (address, (1, amount))
            })
            .collect()
    }

    /// The input of the largest amount in `inputs`, alone.
    fn largest_input(inputs: &AddressInputs) -> AddressInputs {
        inputs
            .iter()
            .max_by_key(|(_, (_, amount))| *amount)
            .map(|(address, entry)| (*address, *entry))
            .into_iter()
            .collect()
    }

    /// `identity`'s creation from `inputs`, signed with every input, whatever its size.
    async fn sign_with_every_input(
        identity: &Identity,
        inputs: &AddressInputs,
        signer: &SimpleSigner,
        platform_version: &PlatformVersion,
    ) -> StateTransition {
        IdentityCreateFromAddressesTransitionV0::try_from_inputs_with_signer(
            identity,
            inputs.clone(),
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            signer,
            signer,
            0,
            platform_version,
        )
        .await
        .expect("expected a signed transition")
    }

    /// An identity with as many ML-DSA-65 keys as leave no room for the `P2pqkh` inputs
    /// `max_p2pqkh_inputs_per_transition` lets a transition take: the inputs that do not fit
    /// are given back, the input of the largest amount is kept, and the transition spends from
    /// the inputs returned and fits.
    #[tokio::test]
    async fn should_leave_out_the_inputs_that_do_not_fit_beside_an_identitys_keys() {
        let platform_version = PlatformVersion::latest();
        let max_size = platform_version.system_limits.max_state_transition_size;
        let mut rng = StdRng::seed_from_u64(3);
        let mut signer = SimpleSigner::default();
        let mut addresses = AddressesWithBalance::new();
        let mut identity = identity_with_classical_keys(&mut signer, &mut rng, platform_version);
        let max_inputs = max_p2pqkh_inputs_per_transition(platform_version);
        assert!(max_inputs > 1, "no input to leave out beside the one kept");
        let inputs = take_p2pqkh_inputs(max_inputs, &mut signer, &mut addresses, &mut rng);
        while serialized_size(
            &sign_with_every_input(&identity, &inputs, &signer, platform_version).await,
        ) <= max_size
        {
            add_ml_dsa_65_key(&mut identity, &mut signer, &mut rng, platform_version);
        }
        let largest = largest_input(&inputs);
        assert!(
            serialized_size(
                &sign_with_every_input(&identity, &largest, &signer, platform_version).await
            ) <= max_size,
            "not even the largest input fits beside the keys: the test shows no input kept"
        );

        let (state_transition, kept) = sign_identity_create_from_addresses_within_size_limit(
            &identity,
            inputs.clone(),
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            &signer,
            &mut addresses,
            platform_version,
        )
        .await
        .expect("expected the identity to be created");

        assert!(serialized_size(&state_transition) <= max_size);
        assert!(kept.len() < inputs.len());
        assert!(largest.keys().all(|address| kept.contains_key(address)));
        let StateTransition::IdentityCreateFromAddresses(
            IdentityCreateFromAddressesTransition::V0(signed),
        ) = &state_transition
        else {
            panic!("expected an identity creation from addresses, got {state_transition:?}");
        };
        assert_eq!(signed.inputs, kept);
        assert_eq!(signed.input_witnesses.len(), kept.len());
        for address in inputs.keys() {
            assert_eq!(
                addresses
                    .addresses_in_block_with_new_balance
                    .contains_key(address),
                kept.contains_key(address),
                "an input left out is given back, and only such an input"
            );
        }
    }

    /// When an identity's keys leave no room for the input of the largest amount, no
    /// transition is signed and every input is given back.
    #[tokio::test]
    async fn should_create_no_identity_when_not_even_one_input_fits_beside_its_keys() {
        let platform_version = PlatformVersion::latest();
        let max_size = platform_version.system_limits.max_state_transition_size;
        let mut rng = StdRng::seed_from_u64(4);
        let mut signer = SimpleSigner::default();
        let mut addresses = AddressesWithBalance::new();
        let mut identity = identity_with_classical_keys(&mut signer, &mut rng, platform_version);
        let inputs = take_p2pqkh_inputs(2, &mut signer, &mut addresses, &mut rng);
        let largest = largest_input(&inputs);
        // As many ML-DSA-65 keys as leave no room for that input.
        while serialized_size(
            &sign_with_every_input(&identity, &largest, &signer, platform_version).await,
        ) <= max_size
        {
            add_ml_dsa_65_key(&mut identity, &mut signer, &mut rng, platform_version);
        }

        let created = sign_identity_create_from_addresses_within_size_limit(
            &identity,
            inputs,
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            &signer,
            &mut addresses,
            platform_version,
        )
        .await;

        assert!(created.is_none(), "{created:?}");
        assert!(addresses.addresses_in_block_with_new_balance.is_empty());
    }
}
