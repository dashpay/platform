//! Shielding from the `P2pqkh` addresses of a Platform payment account as well as its `P2pkh`
//! ones, and the input plan of a shield where Platform charges for a transition's bytes.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::OrchardProver;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::state_transitions::shielded::common_validation::ENCRYPTED_NOTE_SIZE;
use dpp::state_transition::{validate_state_transition_size, StateTransition};
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::{PaymentAddress, Proof};
use zeroize::Zeroizing;

use super::{
    checked_credit_sum, PlatformWallet, ShieldInputKinds, ShieldedShieldInputPlan,
    ShieldedShieldPreflight,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::{archive_fee_of_size, WithP2pqkhSigner};
use crate::wallet::shielded::operations::SHIELD_NUM_ACTIONS;
use crate::wallet::shielded::NetworkShieldedCoordinator;

/// What bounds the inputs of a shield, all of it from the protocol version the shield is built
/// for.
pub(super) struct ShieldInputLimits<'v> {
    /// What input 0 keeps for the fee Platform meters
    /// ([`shield_fee_reserve_credits`](crate::wallet::shielded::operations::shield_fee_reserve_credits)).
    /// The archive fee of the shield's bytes is kept on top of it.
    pub(super) fee_reserve: Credits,
    /// The least an input may claim.
    pub(super) min_input_amount: Credits,
    /// The most inputs a transition takes.
    pub(super) max_address_inputs: usize,
    /// Gives the archive fee of a size and the largest transition a node takes.
    pub(super) platform_version: &'v PlatformVersion,
}

impl ShieldInputLimits<'_> {
    /// What input 0 keeps when the shield is `size` bytes: the metered-fee reserve and the
    /// archive fee of those bytes. `Credits::MAX`, which no address holds, when the archive
    /// fee cannot be worked out.
    fn reserve_at(&self, size: u64) -> Credits {
        self.fee_reserve
            .saturating_add(archive_fee_of_size(size, self.platform_version))
    }

    fn holds(&self, size: u64) -> bool {
        validate_state_transition_size(size, self.platform_version).is_ok()
    }
}

/// The size of a shield without inputs, and what each candidate input adds to it with its full
/// witness, measured once so that every selection tried can be sized and priced.
pub(super) struct ShieldInputSizes {
    without_inputs: u64,
    of_input: BTreeMap<PlatformAddress, u64>,
}

impl ShieldInputSizes {
    /// Measures `candidates`, the `P2pqkh` ones with the witness of their key type in
    /// `p2pqkh_key_types`.
    ///
    /// # Errors
    /// [`PlatformWalletError::ShieldedBuildError`] when a candidate has no witness of a known
    /// size (a `P2pqkh` address without a key type, a script address), or the shield cannot be
    /// serialized.
    pub(super) fn measure(
        candidates: &[(PlatformAddress, Credits)],
        p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    ) -> Result<Self, PlatformWalletError> {
        let without_inputs = shield_size_with_full_witnesses(&BTreeMap::new(), p2pqkh_key_types)?;
        let of_input = candidates
            .iter()
            .map(|(address, balance)| {
                let with_input = shield_size_with_full_witnesses(
                    &BTreeMap::from([(*address, *balance)]),
                    p2pqkh_key_types,
                )?;
                Ok((*address, with_input.saturating_sub(without_inputs)))
            })
            .collect::<Result<_, PlatformWalletError>>()?;
        Ok(Self {
            without_inputs,
            of_input,
        })
    }

    /// What `address` adds. `u64::MAX`, which no transition holds, for one that was not
    /// measured.
    fn of(&self, address: &PlatformAddress) -> u64 {
        self.of_input.get(address).copied().unwrap_or(u64::MAX)
    }
}

/// The serialized size of the shield that spends `inputs`, each with the largest witness its
/// address takes, before anything is proved or signed: the bundle's two actions and the proof
/// Orchard makes over them have a fixed length, and the amounts are taken as given, which for a
/// candidate is its whole balance.
pub(super) fn shield_size_with_full_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Result<u64, PlatformWalletError> {
    let input_witnesses = inputs
        .keys()
        .map(|address| {
            AddressWitness::unsigned_placeholder(address, p2pqkh_key_types.get(address).copied())
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "the input {address:?} has no witness of a known size"
                    ))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let action = SerializedAction {
        nullifier: [0xFF; 32],
        rk: [0xFF; 32],
        cmx: [0xFF; 32],
        encrypted_note: vec![0xFF; ENCRYPTED_NOTE_SIZE],
        cv_net: [0xFF; 32],
        spend_auth_sig: [0xFF; 64],
    };
    let transition = StateTransition::Shield(ShieldTransition::V0(ShieldTransitionV0 {
        inputs: inputs
            .iter()
            .map(|(address, credits)| (*address, (AddressNonce::MAX, *credits)))
            .collect(),
        actions: vec![action; SHIELD_NUM_ACTIONS],
        amount: u64::MAX,
        anchor: [0xFF; 32],
        proof: vec![0xFF; Proof::expected_proof_size(SHIELD_NUM_ACTIONS)],
        binding_signature: [0xFF; 64],
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        user_fee_increase: 0,
        input_witnesses,
    }));
    transition
        .serialize_to_bytes()
        .map(|bytes| bytes.len() as u64)
        .map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!(
                "could not work out the size of the shield: {e}"
            ))
        })
}

/// The input plan of a shield where a transition's bytes are charged for, or where the
/// account's `P2pqkh` addresses are candidates beside its `P2pkh` ones.
///
/// Input 0, the lowest address of the inputs, pays the whole fee (`DeductFromInput(0)`), so it
/// keeps `limits.fee_reserve` and the archive fee of the shield from every input of the plan.
/// A witness of a `P2pqkh` address is several kilobytes, so both the archive fee and the size
/// of the transition depend on which addresses are spent, and the plan is the one that shields
/// the most among those tried: every candidate able to pay the fee is tried as input 0, with
/// none, one, two and so on of the higher `P2pqkh` addresses allowed, joined by the allowed
/// higher addresses, those that add the most after their own bytes first, that
/// - hold at least `limits.min_input_amount`,
/// - hold more than the archive fee their own bytes add,
/// - leave input 0 able to keep the reserve,
/// - and fit the transition, by count and by size.
///
/// A shield of less than the plan's maximum spends a leading part of these inputs with the same
/// reserve, which covers it: fewer inputs are fewer bytes.
pub(super) fn plan_shield_inputs_paying_for_bytes(
    candidates: Vec<(PlatformAddress, Credits)>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    limits: &ShieldInputLimits,
) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
    // The sizes are those of the one shield format this wallet knows. A protocol version
    // that builds another is refused here, not priced as this one.
    let format = limits
        .platform_version
        .dpp
        .state_transition_serialization_versions
        .shield_state_transition
        .default_current_version;
    if format != 0 {
        return Err(PlatformWalletError::ShieldedBuildError(format!(
            "cannot size a shield transition of version {format}: only version 0 is known"
        )));
    }
    let sizes = ShieldInputSizes::measure(&candidates, p2pqkh_key_types)?;
    plan_shield_inputs_of_sizes(candidates, &sizes, limits)
}

/// The inputs tried with one candidate as input 0.
struct TriedInputs {
    /// The most they shield.
    max_shieldable: Credits,
    /// What input 0 keeps.
    reserve: Credits,
    /// Input 0 first.
    inputs: Vec<(PlatformAddress, Credits)>,
}

/// [`plan_shield_inputs_paying_for_bytes`] over sizes already measured.
pub(super) fn plan_shield_inputs_of_sizes(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    sizes: &ShieldInputSizes,
    limits: &ShieldInputLimits,
) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
    candidates.sort_by_key(|(address, _)| *address);
    let account_balance_credits =
        checked_credit_sum(candidates.iter().map(|(_, balance)| balance))?;

    let mut best: Option<TriedInputs> = None;
    for (index, first) in candidates.iter().enumerate() {
        let size = sizes.without_inputs.saturating_add(sizes.of(&first.0));
        let reserve = limits.reserve_at(size);
        if !limits.holds(size) || first.1 <= reserve {
            continue;
        }
        let mut later: Vec<(PlatformAddress, Credits)> = candidates[index + 1..]
            .iter()
            .copied()
            .filter(|(_, balance)| *balance >= limits.min_input_amount)
            .collect();
        // By what an input adds once its own bytes are paid for: a `P2pqkh` input costs
        // some thirty-five million credits more than a `P2pkh` one holding the same.
        later.sort_by_key(|(address, balance)| {
            let its_bytes = limits
                .reserve_at(sizes.without_inputs.saturating_add(sizes.of(address)))
                .saturating_sub(limits.reserve_at(sizes.without_inputs));
            (Reverse(balance.saturating_sub(its_bytes)), *address)
        });

        // With none of the later `P2pqkh` addresses, with the best one, the best two and so
        // on: the bytes of a `P2pqkh` input can cost the fee payer the reserve for several
        // `P2pkh` ones, so the most is not always shielded with all of them, and counting
        // more kinds of address must never shield less.
        let p2pqkh_later = later
            .iter()
            .filter(|(address, _)| address.is_p2pqkh())
            .count()
            .min(limits.max_address_inputs);
        for p2pqkh_allowed in 0..=p2pqkh_later {
            let mut size = size;
            let mut reserve = reserve;
            let mut inputs = vec![*first];
            let mut p2pqkh_seen = 0usize;
            for input in later.iter().filter(|(address, _)| {
                if !address.is_p2pqkh() {
                    return true;
                }
                p2pqkh_seen += 1;
                p2pqkh_seen <= p2pqkh_allowed
            }) {
                if inputs.len() >= limits.max_address_inputs {
                    break;
                }
                let size_with = size.saturating_add(sizes.of(&input.0));
                let reserve_with = limits.reserve_at(size_with);
                let worth_its_bytes = input.1 > reserve_with.saturating_sub(reserve);
                if limits.holds(size_with) && worth_its_bytes && first.1 > reserve_with {
                    inputs.push(*input);
                    size = size_with;
                    reserve = reserve_with;
                }
            }

            let usable = checked_credit_sum(inputs.iter().map(|(_, balance)| balance))?;
            let max_shieldable = usable.saturating_sub(reserve);
            if best
                .as_ref()
                .is_none_or(|best| max_shieldable > best.max_shieldable)
            {
                best = Some(TriedInputs {
                    max_shieldable,
                    reserve,
                    inputs,
                });
            }
        }
    }

    let Some(TriedInputs {
        max_shieldable: max_shieldable_credits,
        reserve: fee_reserve_credits,
        inputs: usable_candidates,
    }) = best
    else {
        // What the cheapest candidate would have to keep, for the host to show.
        let least_reserve = candidates
            .iter()
            .map(|(address, _)| {
                limits.reserve_at(sizes.without_inputs.saturating_add(sizes.of(address)))
            })
            .min()
            .unwrap_or_else(|| limits.reserve_at(sizes.without_inputs));
        return Ok(ShieldedShieldInputPlan {
            preflight: ShieldedShieldPreflight {
                can_shield: false,
                account_balance_credits,
                usable_balance_credits: 0,
                fee_reserve_credits: least_reserve,
                max_shieldable_credits: 0,
                reason: Some(format!(
                    "Platform payment account has {account_balance_credits} credits, but no \
                     address can retain the {least_reserve}-credit shield fee reserve"
                )),
            },
            usable_candidates: Vec::new(),
            min_input_amount: limits.min_input_amount,
        });
    };
    let usable_balance_credits =
        checked_credit_sum(usable_candidates.iter().map(|(_, balance)| balance))?;
    Ok(ShieldedShieldInputPlan {
        preflight: ShieldedShieldPreflight {
            // Input 0 holds more than the reserve, so at least one credit is shielded.
            can_shield: true,
            account_balance_credits,
            usable_balance_credits,
            fee_reserve_credits,
            max_shieldable_credits,
            reason: None,
        },
        usable_candidates,
        min_input_amount: limits.min_input_amount,
    })
}

impl PlatformWallet {
    /// [`Self::shielded_shield_preflight`] with the `P2pqkh` addresses the wallet holds in
    /// `payment_account` counted beside its `P2pkh` ones: the capacity of
    /// [`Self::shielded_shield_from_account_with_p2pqkh_seed`] and
    /// [`Self::shielded_shield_from_account_to_recipient_with_p2pqkh_seed`]. It needs no seed,
    /// since the wallet knows which `P2pqkh` addresses its seed signs for. Nothing is signed,
    /// proved or sent.
    ///
    /// A `P2pqkh` address counts with the credits the last proof for it showed; one no proof
    /// has spoken for yet counts for nothing, so sync the balances first. While the network
    /// does not have the address type, or this SDK is pinned below it, none counts and the
    /// answer is that of [`Self::shielded_shield_preflight`].
    ///
    /// Where the protocol version charges for a transition's bytes the plan is the one that
    /// shields the most among the sets tried (see [`plan_shield_inputs_paying_for_bytes`]), and
    /// `fee_reserve_credits` includes the archive fee of the shield from all its inputs. The
    /// maximum it reports is the amount the shield then executes with.
    ///
    /// # Errors
    /// Those of [`Self::shielded_shield_preflight`], and the SDK's error when the account
    /// holds a funded `P2pqkh` address, nothing shows the network's protocol version yet and
    /// asking it failed.
    pub async fn shielded_shield_preflight_with_held_p2pqkh(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldPreflight, PlatformWalletError> {
        Ok(self
            .shielded_shield_plan_for_account(
                payment_account,
                ShieldInputKinds::WithHeldP2pqkh,
                None,
            )
            .await?
            .preflight)
    }

    /// [`Self::shielded_shield_from_account`], spending from the `P2pqkh` addresses the wallet
    /// holds in `payment_account` as well as its `P2pkh` ones. The `P2pqkh` inputs are signed
    /// with keys derived from the wallet's BIP39 `seed`, every other input by `other`.
    ///
    /// `seed` is `None` when
    /// [`shield_needs_p2pqkh_seed`](crate::wallet::platform_addresses::PlatformAddressWallet::shield_needs_p2pqkh_seed)
    /// says the shield needs none; the shield then chooses among the `P2pkh` addresses alone,
    /// as [`Self::shielded_shield_from_account`] does.
    /// [`Self::shielded_shield_preflight_with_held_p2pqkh`] gives the most it shields.
    ///
    /// The inputs are chosen from the balances the wallet holds, and the wallet does not
    /// record what a shield leaves on them: sync the balances after it.
    ///
    /// # Errors
    /// Those of [`Self::shielded_shield_from_account`], and before anything is read, proved
    /// or sent ([`PlatformWalletError::RefusedBeforeDispatch`] or a `NotSent` error):
    /// [`PlatformWalletError::SeedMismatch`] when `seed` is not the seed of this wallet, and
    /// [`PlatformWalletError::WalletRemovedBeforeSend`] when the wallet is no longer the one
    /// registered under its id.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_with_p2pqkh_seed<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        amount: u64,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        self.shield_from_account_with_p2pqkh_seed(
            coordinator,
            shielded_account,
            payment_account,
            None,
            amount,
            [0u8; 36], // empty memo
            seed,
            other,
            prover,
        )
        .await
    }

    /// [`Self::shielded_shield_from_account_to_recipient`], spending from the `P2pqkh`
    /// addresses the wallet holds in `payment_account` as well as its `P2pkh` ones, as
    /// [`Self::shielded_shield_from_account_with_p2pqkh_seed`] does.
    ///
    /// # Errors
    /// Those of [`Self::shielded_shield_from_account_to_recipient`] and of
    /// [`Self::shielded_shield_from_account_with_p2pqkh_seed`].
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_account_to_recipient_with_p2pqkh_seed<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let recipient = Option::<PaymentAddress>::from(PaymentAddress::from_raw_address_bytes(
            recipient_raw_43,
        ))
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "invalid Orchard payment address bytes".to_string(),
            )
        })?;
        self.shield_from_account_with_p2pqkh_seed(
            coordinator,
            shielded_account,
            payment_account,
            Some(recipient),
            amount,
            memo,
            seed,
            other,
            prover,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn shield_from_account_with_p2pqkh_seed<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        payment_account: u32,
        recipient: Option<PaymentAddress>,
        amount: u64,
        memo: [u8; 36],
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let Some(seed) = seed else {
            return self
                .shielded_shield_from_account_impl(
                    coordinator,
                    shielded_account,
                    payment_account,
                    ShieldInputKinds::P2pkhOnly,
                    recipient,
                    amount,
                    memo,
                    other,
                    prover,
                )
                .await;
        };
        let p2pqkh = self.platform.p2pqkh_signer(&seed).await?;
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.shielded_shield_from_account_impl(
            coordinator,
            shielded_account,
            payment_account,
            ShieldInputKinds::WithHeldP2pqkh,
            recipient,
            amount,
            memo,
            &signer,
            prover,
        )
        .await
    }
}

#[cfg(test)]
mod tests;
