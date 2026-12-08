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
//! fit beside them, keeps those its fee strategy deducts from, and skips a creation that no
//! valid transition fits, leaving none of the candidate identity's keys in the signer.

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
use dpp::state_transition::{StateTransition, StateTransitionStructureValidation};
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

/// Adds every key `staged` holds to `signer`, each to the map of `signer` it was staged in:
/// a key kept apart while a transition that brings it in may still be skipped joins the signer
/// once the transition is emitted.
pub fn add_staged_keys(signer: &mut SimpleSigner, staged: SimpleSigner) {
    // Destructured whole, so a key map added to the signer does not compile until it says
    // where its staged keys go.
    let SimpleSigner {
        private_keys,
        private_keys_in_creation,
        private_keys_of_other_sizes,
        address_private_keys,
        address_private_keys_in_creation,
        p2pqkh_address_private_keys,
        p2pqkh_address_private_keys_in_creation,
        p2pqkh_address_private_keys_of_other_sizes,
    } = staged;
    signer.private_keys.extend(private_keys);
    signer
        .private_keys_in_creation
        .extend(private_keys_in_creation);
    signer
        .private_keys_of_other_sizes
        .extend(private_keys_of_other_sizes);
    signer.address_private_keys.extend(address_private_keys);
    signer
        .address_private_keys_in_creation
        .extend(address_private_keys_in_creation);
    signer
        .p2pqkh_address_private_keys
        .extend(p2pqkh_address_private_keys);
    signer
        .p2pqkh_address_private_keys_in_creation
        .extend(p2pqkh_address_private_keys_in_creation);
    signer
        .p2pqkh_address_private_keys_of_other_sizes
        .extend(p2pqkh_address_private_keys_of_other_sizes);
}

/// Signs the creation of `identity` from `inputs`, leaving out, and giving back to
/// `addresses_with_balance`, the inputs that do not fit `max_state_transition_size` beside the
/// rest of the transition.
///
/// Beside its inputs the transition carries every key of the identity with its proof of
/// possession: an ML-DSA-65 key and its signature take about as much as a `P2pqkh` input. The
/// cap of [`max_p2pqkh_inputs_per_transition`] keeps room for a transfer's outputs, not for
/// keys, so it can let in more inputs than fit. When the signed transition is too large, the
/// inputs `fee_strategy` deducts from are kept (without them the strategy names no input),
/// then the input of the largest amount, which reaches the minimum of the amount range by
/// itself (the first input [`AddressesWithBalance::take_random_amounts_with_range`] takes
/// does), and the other inputs, largest amount first, while the transition still fits; the
/// rest are given back, `fee_strategy` is numbered again for the inputs kept, and the
/// transition is signed again. Sizes are measured on the signed transition with inputs left
/// out: a signature has the same size over any bytes.
///
/// Leaving out inputs can leave too little to fund the identity beside `output`, so a
/// transition that lost inputs is returned only when it passes dpp's structure validation.
///
/// `inputs` were taken from `addresses_with_balance` this block, and nothing has staged their
/// addresses since, so giving one back restores its state from before the take
/// ([`AddressesWithBalance::give_back_taken_input`]).
///
/// `candidate_keys` holds the private keys of `identity` and of `output`'s address, which
/// `signer` does not hold yet; `signer` holds those of the inputs. The candidate's keys join
/// `signer` ([`add_staged_keys`]) only when the transition is returned, so a creation that is
/// skipped leaves none of them behind.
///
/// # Returns
/// The signed transition, the inputs it spends from and the fee strategy it carries, numbered
/// for those inputs; or `None`, every input given back and `signer` unchanged, when the inputs
/// the fee strategy names, or with none named the input of the largest amount, do not fit
/// beside the identity's keys, or when the inputs that fit do not make a valid transition.
#[allow(clippy::too_many_arguments)]
pub async fn sign_identity_create_from_addresses_within_size_limit(
    identity: &Identity,
    mut inputs: AddressInputs,
    output: Option<(PlatformAddress, Credits)>,
    fee_strategy: AddressFundsFeeStrategy,
    candidate_keys: SimpleSigner,
    signer: &mut SimpleSigner,
    addresses_with_balance: &mut AddressesWithBalance,
    platform_version: &PlatformVersion,
) -> Option<(StateTransition, AddressInputs, AddressFundsFeeStrategy)> {
    let max_size = platform_version.system_limits.max_state_transition_size;
    let fee_steps = fee_steps_by_address(&fee_strategy, &inputs);
    let fee_payers = fee_steps
        .iter()
        .filter_map(|step| match step {
            FeeStepByAddress::DeductFromInput(address) => Some(*address),
            FeeStepByAddress::DeductFromMissingInput(_) | FeeStepByAddress::ReduceOutput(_) => None,
        })
        .collect::<BTreeSet<_>>();
    let mut left_out_inputs = false;
    // Each round either returns or leaves out at least one input, so it ends.
    loop {
        // Every input a step names is kept, so the strategy always numbers again.
        let Some(numbered_fee_strategy) = fee_strategy_for(&fee_steps, &inputs) else {
            give_back_inputs(addresses_with_balance, &inputs);
            return None;
        };
        let state_transition =
            IdentityCreateFromAddressesTransitionV0::try_from_inputs_with_signer(
                identity,
                inputs.clone(),
                output,
                numbered_fee_strategy.clone(),
                &candidate_keys, // identity public key signer
                &*signer,        // address signer
                0,               // user_fee_increase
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
        let fitting = inputs_fitting(signed, &fee_payers, max_size);
        if fitting.len() == inputs.len() {
            if left_out_inputs && !signed.validate_structure(platform_version).is_valid() {
                give_back_inputs(addresses_with_balance, &inputs);
                return None;
            }
            add_staged_keys(signer, candidate_keys);
            return Some((state_transition, inputs, numbered_fee_strategy));
        }
        left_out_inputs = true;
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

/// Gives every one of `inputs` back to `addresses_with_balance`.
fn give_back_inputs(addresses_with_balance: &mut AddressesWithBalance, inputs: &AddressInputs) {
    for address in inputs.keys() {
        addresses_with_balance.give_back_taken_input(address);
    }
}

/// A step of a fee strategy, with the input a `DeductFromInput` step names resolved to its
/// address, so the strategy can be numbered again for any of the inputs that keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeeStepByAddress {
    /// Deducts from the input of this address.
    DeductFromInput(PlatformAddress),
    /// A `DeductFromInput` whose index names none of the inputs, kept as it is: it names none
    /// of the inputs kept either.
    DeductFromMissingInput(u16),
    /// Reduces the output of this index, which leaving out inputs never moves.
    ReduceOutput(u16),
}

/// The steps of `fee_strategy`, each `DeductFromInput` resolved against `inputs`.
fn fee_steps_by_address(
    fee_strategy: &AddressFundsFeeStrategy,
    inputs: &AddressInputs,
) -> Vec<FeeStepByAddress> {
    let addresses = inputs.keys().copied().collect::<Vec<_>>();
    fee_strategy
        .iter()
        .map(|step| match step {
            AddressFundsFeeStrategyStep::DeductFromInput(index) => {
                match addresses.get(usize::from(*index)) {
                    Some(address) => FeeStepByAddress::DeductFromInput(*address),
                    None => FeeStepByAddress::DeductFromMissingInput(*index),
                }
            }
            AddressFundsFeeStrategyStep::ReduceOutput(index) => {
                FeeStepByAddress::ReduceOutput(*index)
            }
        })
        .collect()
}

/// The fee strategy `steps` make for `inputs`, each `DeductFromInput` numbered by the position
/// of its address among them: for the inputs the steps were resolved against, the strategy they
/// came from. `None` when a step names an address `inputs` does not hold.
fn fee_strategy_for(
    steps: &[FeeStepByAddress],
    inputs: &AddressInputs,
) -> Option<AddressFundsFeeStrategy> {
    steps
        .iter()
        .map(|step| match step {
            FeeStepByAddress::DeductFromInput(address) => inputs
                .keys()
                .position(|input| input == address)
                .and_then(|position| u16::try_from(position).ok())
                .map(AddressFundsFeeStrategyStep::DeductFromInput),
            FeeStepByAddress::DeductFromMissingInput(index) => {
                Some(AddressFundsFeeStrategyStep::DeductFromInput(*index))
            }
            FeeStepByAddress::ReduceOutput(index) => {
                Some(AddressFundsFeeStrategyStep::ReduceOutput(*index))
            }
        })
        .collect()
}

/// The inputs of `signed` that fit `max_size` beside the rest of the transition: all of them
/// when the transition fits; otherwise `fee_payers`, then, largest amount first, each other
/// input that still fits beside those kept; none when `fee_payers` do not fit together, or,
/// with no fee payer, when the input of the largest amount does not fit even alone.
fn inputs_fitting(
    signed: &IdentityCreateFromAddressesTransitionV0,
    fee_payers: &BTreeSet<PlatformAddress>,
    max_size: u64,
) -> BTreeSet<PlatformAddress> {
    let all = signed.inputs.keys().copied().collect::<BTreeSet<_>>();
    if size_with_inputs(signed, &all) <= max_size {
        return all;
    }
    // Without the inputs the fee strategy deducts from, it names no input.
    let mut kept = signed
        .inputs
        .keys()
        .filter(|address| fee_payers.contains(*address))
        .copied()
        .collect::<BTreeSet<_>>();
    if !kept.is_empty() && size_with_inputs(signed, &kept) > max_size {
        return BTreeSet::new();
    }
    let mut by_amount = signed
        .inputs
        .iter()
        .filter(|(address, _)| !kept.contains(*address))
        .map(|(address, (_, amount))| (*address, *amount))
        .collect::<Vec<_>>();
    by_amount.sort_by_key(|(address, amount)| (Reverse(*amount), *address));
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

    /// The unit of the amounts [`take_p2pqkh_inputs`] takes: each input is a multiple of it,
    /// so it is above `min_input_amount` and funds an identity by itself
    /// (`min_identity_funding_amount`), and a transition that loses inputs stays valid.
    const INPUT_AMOUNT_UNIT: Credits = 1_000_000;

    /// `count` inputs spending from `P2pqkh` addresses `signer` holds the keys of, taken from
    /// `addresses` as `take_random_amounts_with_range` takes them: each address staged with its
    /// nonce bumped and what is left. The amounts differ, the largest `count` times
    /// [`INPUT_AMOUNT_UNIT`].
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
                let amount = index * INPUT_AMOUNT_UNIT;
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

    /// The position of `address` among the addresses of `inputs`, as a fee strategy names it.
    fn position_of(address: &PlatformAddress, inputs: &AddressInputs) -> u16 {
        let position = inputs
            .keys()
            .position(|input| input == address)
            .expect("expected the address among the inputs");
        u16::try_from(position).expect("expected a position a fee strategy can name")
    }

    /// `identity`'s creation from `inputs`, signed with every input, whatever its size: the
    /// identity's keys from `candidate_keys`, the inputs' from `signer`.
    async fn sign_with_every_input(
        identity: &Identity,
        inputs: &AddressInputs,
        candidate_keys: &SimpleSigner,
        signer: &SimpleSigner,
        platform_version: &PlatformVersion,
    ) -> StateTransition {
        IdentityCreateFromAddressesTransitionV0::try_from_inputs_with_signer(
            identity,
            inputs.clone(),
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            candidate_keys,
            signer,
            0,
            platform_version,
        )
        .await
        .expect("expected a signed transition")
    }

    /// An identity whose keys `candidate_keys` holds, with as many ML-DSA-65 keys as leave no
    /// room for every one of `inputs`, whose keys `signer` holds.
    async fn identity_too_large_for_every_input(
        candidate_keys: &mut SimpleSigner,
        signer: &SimpleSigner,
        inputs: &AddressInputs,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Identity {
        let max_size = platform_version.system_limits.max_state_transition_size;
        let mut identity = identity_with_classical_keys(candidate_keys, rng, platform_version);
        while serialized_size(
            &sign_with_every_input(&identity, inputs, candidate_keys, signer, platform_version)
                .await,
        ) <= max_size
        {
            add_ml_dsa_65_key(&mut identity, candidate_keys, rng, platform_version);
        }
        identity
    }

    /// The identity creation `state_transition` is.
    fn signed_creation(
        state_transition: &StateTransition,
    ) -> &IdentityCreateFromAddressesTransitionV0 {
        let StateTransition::IdentityCreateFromAddresses(
            IdentityCreateFromAddressesTransition::V0(signed),
        ) = state_transition
        else {
            panic!("expected an identity creation from addresses, got {state_transition:?}");
        };
        signed
    }

    /// An identity with as many ML-DSA-65 keys as leave no room for the `P2pqkh` inputs
    /// `max_p2pqkh_inputs_per_transition` lets a transition take: the inputs that do not fit
    /// are given back, the input of the largest amount, which the fee strategy deducts from,
    /// is kept, the transition spends from the inputs returned, fits and is valid, and the
    /// identity's keys join the signer.
    #[tokio::test]
    async fn should_leave_out_the_inputs_that_do_not_fit_beside_an_identitys_keys() {
        let platform_version = PlatformVersion::latest();
        let max_size = platform_version.system_limits.max_state_transition_size;
        let mut rng = StdRng::seed_from_u64(3);
        let mut signer = SimpleSigner::default();
        let mut candidate_keys = SimpleSigner::default();
        let mut addresses = AddressesWithBalance::new();
        let max_inputs = max_p2pqkh_inputs_per_transition(platform_version);
        assert!(max_inputs > 1, "no input to leave out beside the one kept");
        let inputs = take_p2pqkh_inputs(max_inputs, &mut signer, &mut addresses, &mut rng);
        let identity = identity_too_large_for_every_input(
            &mut candidate_keys,
            &signer,
            &inputs,
            &mut rng,
            platform_version,
        )
        .await;
        let largest = largest_input(&inputs);
        assert!(
            serialized_size(
                &sign_with_every_input(
                    &identity,
                    &largest,
                    &candidate_keys,
                    &signer,
                    platform_version
                )
                .await
            ) <= max_size,
            "not even the largest input fits beside the keys: the test shows no input kept"
        );
        let largest_address = *largest.keys().next().expect("expected an input");

        let (state_transition, kept, fee_strategy) =
            sign_identity_create_from_addresses_within_size_limit(
                &identity,
                inputs.clone(),
                None,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(position_of(
                    &largest_address,
                    &inputs,
                ))],
                candidate_keys,
                &mut signer,
                &mut addresses,
                platform_version,
            )
            .await
            .expect("expected the identity to be created");

        assert!(serialized_size(&state_transition) <= max_size);
        assert!(kept.len() < inputs.len());
        assert!(kept.contains_key(&largest_address));
        let signed = signed_creation(&state_transition);
        assert_eq!(signed.inputs, kept);
        assert_eq!(signed.input_witnesses.len(), kept.len());
        assert_eq!(
            fee_strategy,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(position_of(
                &largest_address,
                &kept
            ))]
        );
        assert_eq!(signed.fee_strategy, fee_strategy);
        let validation = signed.validate_structure(platform_version);
        assert!(validation.is_valid(), "{:?}", validation.errors);
        for address in inputs.keys() {
            assert_eq!(
                addresses
                    .addresses_in_block_with_new_balance
                    .contains_key(address),
                kept.contains_key(address),
                "an input left out is given back, and only such an input"
            );
        }
        assert!(
            identity
                .public_keys()
                .values()
                .all(|key| signer.private_keys.contains_key(key)),
            "the identity's keys join the signer with the transition"
        );
    }

    /// The input the fee strategy deducts from is kept when inputs are left out, though it is
    /// the one of the smallest amount, and the strategy names it at its position among the
    /// inputs kept.
    #[tokio::test]
    async fn should_keep_and_renumber_the_input_the_fee_strategy_deducts_from() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(5);
        let mut signer = SimpleSigner::default();
        let mut candidate_keys = SimpleSigner::default();
        let mut addresses = AddressesWithBalance::new();
        let max_inputs = max_p2pqkh_inputs_per_transition(platform_version);
        assert!(max_inputs > 1, "no input to leave out beside the one kept");
        let inputs = take_p2pqkh_inputs(max_inputs, &mut signer, &mut addresses, &mut rng);
        let identity = identity_too_large_for_every_input(
            &mut candidate_keys,
            &signer,
            &inputs,
            &mut rng,
            platform_version,
        )
        .await;
        let (smallest_address, _) = inputs
            .iter()
            .min_by_key(|(_, (_, amount))| *amount)
            .expect("expected an input");
        let smallest_address = *smallest_address;
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(position_of(
            &smallest_address,
            &inputs,
        ))];

        let (state_transition, kept, numbered) =
            sign_identity_create_from_addresses_within_size_limit(
                &identity,
                inputs.clone(),
                None,
                fee_strategy,
                candidate_keys,
                &mut signer,
                &mut addresses,
                platform_version,
            )
            .await
            .expect("expected the identity to be created");

        assert!(
            kept.len() < inputs.len(),
            "the test shows no input left out"
        );
        assert!(kept.contains_key(&smallest_address));
        assert_eq!(
            numbered,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(position_of(
                &smallest_address,
                &kept
            ))]
        );
        let signed = signed_creation(&state_transition);
        assert_eq!(signed.fee_strategy, numbered);
        let validation = signed.validate_structure(platform_version);
        assert!(validation.is_valid(), "{:?}", validation.errors);
    }

    /// When the inputs that fit beside the identity's keys do not fund the identity beside its
    /// change output, no transition is signed, every input is given back, and the signer keeps
    /// none of the candidate's keys, its change address key included. Without the change output
    /// the same inputs fit and fund it.
    #[tokio::test]
    async fn should_create_no_identity_when_the_inputs_that_fit_do_not_fund_it_beside_its_change() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(6);
        let mut signer = SimpleSigner::default();
        let mut candidate_keys = SimpleSigner::default();
        let mut addresses = AddressesWithBalance::new();
        let max_inputs = max_p2pqkh_inputs_per_transition(platform_version);
        assert!(max_inputs > 1, "no input to leave out beside the one kept");
        let inputs = take_p2pqkh_inputs(max_inputs, &mut signer, &mut addresses, &mut rng);
        let identity = identity_too_large_for_every_input(
            &mut candidate_keys,
            &signer,
            &inputs,
            &mut rng,
            platform_version,
        )
        .await;
        // A change every input together funds beside the identity, and no fewer do.
        let every_input: Credits = inputs.values().map(|(_, amount)| *amount).sum();
        let change = every_input
            - platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_identity_funding_amount;
        let change_address =
            add_random_creditable_address_key(&mut candidate_keys, &mut rng, platform_version);
        let signer_before = signer.clone();

        let created = sign_identity_create_from_addresses_within_size_limit(
            &identity,
            inputs.clone(),
            Some((change_address, change)),
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            candidate_keys.clone(),
            &mut signer,
            &mut addresses,
            platform_version,
        )
        .await;

        assert!(created.is_none(), "{created:?}");
        assert!(addresses.addresses_in_block_with_new_balance.is_empty());
        assert!(
            signer == signer_before,
            "the signer keeps none of the candidate's keys"
        );

        let (_, kept, _) = sign_identity_create_from_addresses_within_size_limit(
            &identity,
            inputs.clone(),
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            candidate_keys,
            &mut signer,
            &mut AddressesWithBalance::new(),
            platform_version,
        )
        .await
        .expect("without the change the inputs that fit fund the identity");
        assert!(
            kept.len() < inputs.len(),
            "the test shows no input left out"
        );
    }

    /// When an identity's keys leave no room for the input of the largest amount, no
    /// transition is signed, every input is given back, and the signer keeps none of the
    /// identity's keys.
    #[tokio::test]
    async fn should_create_no_identity_when_not_even_one_input_fits_beside_its_keys() {
        let platform_version = PlatformVersion::latest();
        let max_size = platform_version.system_limits.max_state_transition_size;
        let mut rng = StdRng::seed_from_u64(4);
        let mut signer = SimpleSigner::default();
        let mut candidate_keys = SimpleSigner::default();
        let mut addresses = AddressesWithBalance::new();
        let mut identity =
            identity_with_classical_keys(&mut candidate_keys, &mut rng, platform_version);
        let inputs = take_p2pqkh_inputs(2, &mut signer, &mut addresses, &mut rng);
        let largest = largest_input(&inputs);
        // As many ML-DSA-65 keys as leave no room for that input.
        while serialized_size(
            &sign_with_every_input(
                &identity,
                &largest,
                &candidate_keys,
                &signer,
                platform_version,
            )
            .await,
        ) <= max_size
        {
            add_ml_dsa_65_key(
                &mut identity,
                &mut candidate_keys,
                &mut rng,
                platform_version,
            );
        }
        let signer_before = signer.clone();

        let created = sign_identity_create_from_addresses_within_size_limit(
            &identity,
            inputs,
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            candidate_keys,
            &mut signer,
            &mut addresses,
            platform_version,
        )
        .await;

        assert!(created.is_none(), "{created:?}");
        assert!(addresses.addresses_in_block_with_new_balance.is_empty());
        assert!(
            signer == signer_before,
            "the signer keeps none of the identity's keys"
        );
    }

    /// Staged keys join the signer in the maps they were staged in.
    #[test]
    fn should_add_staged_keys_to_the_maps_they_were_staged_in() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(7);
        let mut staged = SimpleSigner::default();
        let identity = identity_with_classical_keys(&mut staged, &mut rng, platform_version);
        let p2pkh = staged.add_random_address_key(&mut rng);
        let p2pqkh = staged
            .add_random_p2pqkh_address_key(&mut rng)
            .expect("expected an address");
        let mut signer = SimpleSigner::default();

        add_staged_keys(&mut signer, staged.clone());

        assert!(signer == staged);
        assert!(identity
            .public_keys()
            .values()
            .all(|key| signer.private_keys.contains_key(key)));
        let (PlatformAddress::P2pkh(p2pkh_hash), PlatformAddress::P2pqkh(p2pqkh_hash)) =
            (p2pkh, p2pqkh)
        else {
            panic!("expected a P2pkh and a P2pqkh address, got {p2pkh} and {p2pqkh}");
        };
        assert!(signer
            .address_private_keys_in_creation
            .contains_key(&p2pkh_hash));
        assert!(signer
            .p2pqkh_address_private_keys_in_creation
            .contains_key(&p2pqkh_hash));
    }
}
