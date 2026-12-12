use std::collections::BTreeMap;

use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::state_transition::address_credit_withdrawal_transition::{
    AddressCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::version::PlatformVersion;
use dpp::withdrawal::{min_withdrawal_amount_with_core_fee, Pooling};

use super::InputSelection;
use crate::error::promote_address_nonce_error_or_sdk;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::address_credit_withdrawal::WithdrawAddressFunds;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;

/// The fully-planned shape of an AUTO withdrawal, computed by
/// [`PlatformAddressWallet::plan_withdrawal`] without any signing, broadcast,
/// or Core-address consumption.
///
/// A `WithdrawalPlan` is the single source of truth for *can this account
/// withdraw, and for how much*: it carries the dust-filtered, fee-reserved
/// input map and matching fee strategy that the real `withdraw(...)` path
/// signs and submits, alongside the two figures a UI preflight needs
/// (`net_withdrawable`, `estimated_fee`). Building the plan and executing it
/// from the **same** function guarantees the preflight gate and the spend
/// path can never drift — there is no second, parallel fee/min computation to
/// fall out of sync with the protocol version.
///
/// Every per-input amount in [`inputs`](Self::inputs) is sized from the
/// address's **authoritative on-chain balance** — the value
/// [`plan_withdrawal`](PlatformAddressWallet::plan_withdrawal) fetches with
/// `AddressInfo::fetch_many`, which is the SAME balance the spend path
/// re-fetches and hard-checks in `fetch_inputs_with_nonce` before signing.
/// The plan is therefore never built from the wallet's cached
/// `address_credit_balance` (which a stale or racing sync could double or lag
/// behind chain), so a preflight can never approve — nor the AUTO spend
/// select — an input amount that exceeds what the address actually holds,
/// which would otherwise fail with `AddressNotEnoughFundsError`.
///
/// Constructing a plan issues one `fetch_many` proof query over the account's
/// funded addresses; it does **not** touch the Core receive pool (the fee
/// estimate depends only on the input/output *counts*, not on any destination
/// script), so a preflight can be run without burning a receive address.
#[derive(Debug, Clone)]
pub struct WithdrawalPlan {
    /// The adjusted **withdraw-amount** map: each chosen input address mapped
    /// to the amount to withdraw from it (the fee-source input's amount is
    /// already reduced by `estimated_fee` so the chain has fee headroom). This
    /// is what `withdraw(...)` hands to the SDK as the explicit input set.
    pub inputs: BTreeMap<PlatformAddress, Credits>,
    /// The fee strategy targeting the fee-source (largest-balance) input by
    /// its BTreeMap index. The AUTO path owns this because only the planner
    /// knows the final input ordering.
    pub fee_strategy: AddressFundsFeeStrategy,
    /// The net credits that will actually be withdrawn:
    /// `Σ inputs − estimated_fee`. This is the figure a UI should show as
    /// "amount to withdraw" and the figure that must clear the protocol's
    /// minimum withdrawal at the chosen Core fee rate (see
    /// `min_withdrawal_amount_for`).
    pub net_withdrawable: Credits,
    /// The estimated address-credit-withdrawal transition fee reserved on the
    /// fee-source input, sized from the selected input count (no change
    /// output) and the active platform version's fee schedule.
    pub estimated_fee: Credits,
}

impl PlatformAddressWallet {
    /// Withdraw platform credits to a Core L1 address.
    ///
    /// Input addresses can be specified explicitly or selected automatically
    /// from the account via [`InputSelection::Auto`].
    ///
    /// If `platform_version` is `None`, the wallet's SDK version
    /// (`self.sdk.version()`) is used for fee estimation and every
    /// version-keyed limit during auto-selection — the same source the UI
    /// preflight reads, so the gate and the spend path never diverge on a
    /// non-latest-pinned SDK. An explicit `Some(v)` is honored as given.
    ///
    /// `address_signer` produces ECDSA signatures for the input
    /// [`PlatformAddress`]es; the wallet struct carries no key material
    /// itself (see the type-level docs on
    /// [`PlatformAddressWallet`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        // Validate that the output script is a supported type (P2PKH or P2SH).
        if !output_script.is_p2pkh() && !output_script.is_p2sh() {
            return Err(PlatformWalletError::AddressOperation(
                "Output script must be P2PKH or P2SH".to_string(),
            ));
        }

        // Single source of truth for the planning version: when the caller
        // pins an explicit `Some(v)` we honor it, but the default is the
        // wallet's SDK version (`self.sdk.version()`) — NOT
        // `LATEST_PLATFORM_VERSION`. This is the same network-floored,
        // protocol-version-tracking accessor that `preflight_withdrawal`,
        // `min_input_amount`, and `min_output_amount` read, so the preflight
        // gate and this spend path size every version-keyed value
        // (min_input_amount, min_withdrawal_amount, max_address_inputs,
        // max_withdrawal_amount, and `estimate_min_fee`) against the SAME
        // version. Defaulting to LATEST here would let the gate and the spend
        // path diverge on a non-latest-pinned SDK.
        let version = platform_version.unwrap_or_else(|| self.core().sdk.version());

        // `proof_height` is the broadcast proof's committed block — the
        // height pin for the reconciled absolutes below.
        let (address_infos, proof_height) = match input_selection {
            InputSelection::Explicit(inputs) => {
                if inputs.is_empty() {
                    return Err(PlatformWalletError::AddressOperation(
                        "Withdrawal requires at least one input address".to_string(),
                    ));
                }
                self.core()
                    .sdk
                    .withdraw_address_funds(
                        inputs,
                        None,
                        fee_strategy,
                        core_fee_per_byte,
                        Pooling::Never,
                        output_script,
                        address_signer,
                        None,
                    )
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::ExplicitWithNonces(inputs) => {
                if inputs.is_empty() {
                    return Err(PlatformWalletError::AddressOperation(
                        "Withdrawal requires at least one input address".to_string(),
                    ));
                }
                self.core()
                    .sdk
                    .withdraw_address_funds_with_nonce(
                        inputs,
                        None,
                        fee_strategy,
                        core_fee_per_byte,
                        Pooling::Never,
                        output_script,
                        address_signer,
                        None,
                    )
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::Auto => {
                // The AUTO path owns its own fee strategy: it picks the
                // fee-source input by balance (largest selected input) and
                // emits the matching `DeductFromInput(index)`, ignoring the
                // caller's `fee_strategy`. The caller cannot know the final
                // BTreeMap ordering of auto-selected inputs, so trusting a
                // hardcoded index (e.g. the wrapper's `DeductFromInput(0)`,
                // which resolves to the lex-smallest address regardless of
                // balance) would reserve the fee on an arbitrarily small
                // input and reject otherwise-fundable withdrawals.
                //
                // Selection, fee estimation, fee reservation, and the
                // minimum-withdrawal check all live in `plan_withdrawal`, the
                // SAME function the UI preflight calls. Executing the plan it
                // returns (rather than re-deriving inputs/fee here) guarantees
                // the preflight gate and this spend path can never disagree
                // about whether — or for how much — the account can withdraw.
                let plan = self
                    .plan_withdrawal(account_index, core_fee_per_byte, version)
                    .await?;
                self.core()
                    .sdk
                    .withdraw_address_funds(
                        plan.inputs,
                        None,
                        plan.fee_strategy,
                        core_fee_per_byte,
                        Pooling::Never,
                        output_script,
                        address_signer,
                        None,
                    )
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
        };

        // Apply + persist the proof-attested post-withdrawal balances via
        // the shared seam, pinned at `proof_height`. Input addresses
        // resolve through the provider's persisted index bijection (with
        // live-pool fallback), so a restored address that is no longer in
        // a live derived pool keeps its real derivation index instead of
        // corrupting index 0.
        //
        // Withdrawal inputs are recorded on-chain as `SetBalanceToAddress`
        // (absolute `SetCredits` ops), which were already replay-safe; the
        // pin additionally protects a future change output (an
        // `AddBalanceToAddress` delta) without any caller-side bookkeeping.
        Ok(self
            .reconcile_address_infos(&address_infos, proof_height, "address withdrawal")
            .await)
    }

    /// Plan an AUTO withdrawal for `account_index` against the SDK's
    /// **current** platform version, without signing, broadcasting, or
    /// touching the Core receive pool.
    ///
    /// Issues one `AddressInfo::fetch_many` proof query to read the account's
    /// authoritative on-chain balances (see
    /// [`plan_withdrawal`](Self::plan_withdrawal)); it does not sign,
    /// broadcast, or consume a receive address.
    ///
    /// This is the public preflight entry point: it resolves the version from
    /// the wallet's SDK (the same network-floored, protocol-version-tracking
    /// source the real spend runs under) and delegates to
    /// [`plan_withdrawal`](Self::plan_withdrawal). On success the returned
    /// [`WithdrawalPlan`] reports `net_withdrawable`/`estimated_fee` for a UI
    /// summary; the *typed* error variants distinguish a genuine "can't fund"
    /// (`OnlyDustInputs`, or the `AddressOperation` fee/minimum-withdrawal
    /// failures) from a hard failure (missing wallet/account), letting the FFI
    /// surface "can't fund" as a normal disabled-button result rather than an
    /// error.
    ///
    /// Because the plan it returns is the exact same object `withdraw(...)`'s
    /// AUTO path executes, gating the UI on this can never enable a withdrawal
    /// the spend path would then reject (or vice versa).
    pub async fn preflight_withdrawal(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        let version = self.core().sdk.version();
        self.plan_withdrawal(account_index, core_fee_per_byte, version)
            .await
    }

    /// Build the full [`WithdrawalPlan`] for an AUTO withdrawal: select the
    /// withdrawable funded addresses, estimate the transition fee, reserve it
    /// on the largest-balance input, and verify the result clears the minimum
    /// withdrawal amount — the complete planning phase shared by the UI
    /// preflight and the real `withdraw(...)` spend path. NO signing,
    /// broadcast, or receive-address consumption happens here.
    ///
    /// # Balance source: on-chain, not the cache
    ///
    /// The account's derived address pool supplies the *set* of candidate
    /// addresses, but every candidate's **balance** is read from an
    /// `AddressInfo::fetch_many` proof query — the SAME authoritative value
    /// the spend path re-fetches in `fetch_inputs_with_nonce` and hard-checks
    /// with `ensure_address_balance` before signing. The wallet's cached
    /// `address_credit_balance` is deliberately NOT used to size inputs: a
    /// stale cache (lagging the chain) or a doubled cache (a sync/reconcile
    /// race writing a balance larger than reality) would let the planner
    /// select an input amount the spend path then rejects with
    /// `AddressNotEnoughFundsError` (the account's balance looked fundable in
    /// preflight, but the per-input on-chain balance was short). Sizing the
    /// plan from the same on-chain truth the spend fetches is what makes the
    /// "single source of truth" guarantee hold even when the cache is wrong.
    /// Addresses the proof reports as absent or missing (no on-chain balance)
    /// are treated as zero and filtered out as dust.
    ///
    /// Only addresses whose balance reaches `min_input_amount` are selected:
    /// DPP's `AddressCreditWithdrawalTransition` v0 validator rejects the
    /// *entire* transition if any input amount is below
    /// `platform_version.dpp.state_transitions.address_funds.min_input_amount`
    /// (see `InputBelowMinimumError` in
    /// `address_credit_withdrawal_transition/v0/state_transition_validation.rs`),
    /// so a single sub-minimum "dust" address would otherwise fail an
    /// otherwise-fundable withdrawal. The auto path therefore withdraws the
    /// full *withdrawable* (≥ `min_input_amount`) balance, NOT literally every
    /// credit — sub-minimum dust is left in place. This mirrors the transfer
    /// path's `build_auto_select_candidates`, which applies the same filter.
    /// When every funded address is dust we return a typed
    /// [`PlatformWalletError::OnlyDustInputs`], matching the transfer path's
    /// `detect_no_selectable_inputs`.
    ///
    /// The per-input `Credits` value in the plan's `inputs` map is the amount
    /// to *withdraw* from that address, not its on-chain balance. The chain
    /// deducts the transition fee from each input's **remaining** balance
    /// (`on_chain_balance − withdraw_amount`), so a withdraw amount equal to
    /// the full balance leaves zero remaining and is rejected with
    /// `fee_fully_covered = false` — see
    /// `test_exact_balance_withdrawal_fails_insufficient_remaining_for_fees`
    /// in the drive-abci address-credit-withdrawal tests, and the transfer
    /// path's `select_inputs_deduct_from_input` for the same invariant.
    ///
    /// We therefore select every withdrawable address at its full balance, then
    /// reduce the withdraw amount on the **largest-balance** selected input
    /// by the estimated fee so that input keeps `≥ estimated_fee` of
    /// remaining balance for the chain to deduct. The largest input is the
    /// most likely to absorb the fee while staying above `min_input_amount`,
    /// so picking it (rather than the lexicographically-smallest index-0
    /// entry) avoids rejecting an otherwise-fundable withdrawal when the
    /// lex-smallest input happens to be tiny.
    ///
    /// The plan's `fee_strategy` targets the fee-source input. The AUTO path
    /// owns this strategy because only it knows the final BTreeMap ordering of
    /// the auto-selected inputs (and therefore which `DeductFromInput(index)`
    /// resolves to the largest input).
    pub(crate) async fn plan_withdrawal(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
        platform_version: &PlatformVersion,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        // Candidate SET only — balances are read fresh from the chain below,
        // NOT from the account cache. Drops the wallet-manager read lock before
        // the network fetch so a concurrent sync/reconcile isn't blocked behind
        // the proof round-trip.
        let candidate_addresses = self.candidate_address_set(account_index).await?;

        if candidate_addresses.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "No funded addresses available for withdrawal".to_string(),
            ));
        }

        // Read the authoritative on-chain balance for each candidate. This is
        // the exact query the spend path runs in `fetch_inputs_with_nonce`
        // (`AddressInfo::fetch_many` over a `BTreeSet<PlatformAddress>`), so
        // the amounts the plan reserves per input match what the spend will
        // re-fetch and hard-check — a stale or doubled cache can no longer
        // make the planner over-request. An address the proof reports as
        // absent / missing (`None`) has no on-chain balance and maps to 0,
        // which the dust filter then drops.
        let on_chain: dash_sdk::query_types::AddressInfos =
            AddressInfo::fetch_many(self.core().sdk.as_ref(), candidate_addresses).await?;

        // Collect every funded address's (PlatformAddress, on-chain balance)
        // pair, then let the helper apply the per-input-minimum filter and
        // classify the dust-only case. Keeping the filter in a free function
        // mirrors the transfer path and makes the dust policy unit-testable
        // without a live wallet.
        let funded = on_chain.into_iter().map(|(address, info)| {
            let balance = info.map(|i| i.balance).unwrap_or(0);
            (address, balance)
        });

        let selected = select_withdrawable_inputs(funded, platform_version)?;

        reserve_withdrawal_fee_on_largest_input(selected, core_fee_per_byte, platform_version)
    }
}

/// Filter the funded addresses to those withdrawable on their own — i.e. with a
/// balance of at least `min_input_amount`.
///
/// DPP's `AddressCreditWithdrawalTransition` v0 validator rejects the **entire**
/// transition if *any* input amount is below
/// `platform_version.dpp.state_transitions.address_funds.min_input_amount`, so a
/// single sub-minimum "dust" address would otherwise sink an otherwise-fundable
/// withdrawal. We therefore drop dust here, mirroring the transfer path's
/// `build_auto_select_candidates`.
///
/// Returns the selected full-balance input map. When no address clears the
/// minimum we return a typed error: [`PlatformWalletError::OnlyDustInputs`] when
/// every funded address is dust (an actionable consolidate-funds case, mirroring
/// the transfer path's `detect_no_selectable_inputs`), or
/// [`PlatformWalletError::AddressOperation`] when there are no funds at all.
fn select_withdrawable_inputs<I>(
    funded: I,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError>
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    let mut selected = BTreeMap::new();
    let mut sub_min_count: usize = 0;
    let mut sub_min_aggregate: Credits = 0;

    for (address, balance) in funded {
        if balance >= min_input_amount {
            selected.insert(address, balance);
        } else if balance > 0 {
            sub_min_count = sub_min_count.saturating_add(1);
            sub_min_aggregate = sub_min_aggregate.saturating_add(balance);
        }
    }

    if selected.is_empty() {
        if sub_min_count > 0 {
            return Err(PlatformWalletError::OnlyDustInputs {
                sub_min_count,
                sub_min_aggregate,
                min_input_amount,
            });
        }
        return Err(PlatformWalletError::AddressOperation(
            "No funded addresses available for withdrawal".to_string(),
        ));
    }

    Ok(selected)
}

/// Convert a full-balance input map into a withdraw-amount map that leaves the
/// chain enough fee headroom on the fee-source input, and compute the fee
/// strategy that targets that input.
///
/// `selected` maps each chosen input address to its **full on-chain balance**.
/// The chain deducts the transition fee from each input's *remaining* balance
/// (`on_chain_balance − withdraw_amount`); since the auto path has no change
/// output, withdrawing the full balance everywhere leaves zero remaining and
/// the chain rejects the transition with `fee_fully_covered = false`. We reduce
/// the withdraw amount on the **largest-balance** selected input by the
/// estimated fee, so that input retains exactly `estimated_fee` of remaining
/// balance for the chain to deduct. This mirrors the transfer path's
/// `select_inputs_deduct_from_input` invariant: the `DeductFromInput` target
/// must keep `balance − consumed ≥ estimated_fee`.
///
/// Picking the largest input as the fee source (rather than the
/// lexicographically-smallest index-0 entry) is what makes an otherwise-
/// fundable withdrawal succeed: the on-chain `DeductFromInput(index)` resolves
/// against BTreeMap iteration order, which is address-hash ordering — unrelated
/// to balance. A tiny lex-smallest input could fail to absorb the fee even
/// when a much larger peer trivially could. We therefore locate the largest
/// input, then emit `DeductFromInput(<its position in BTreeMap order>)`.
///
/// Also enforces the two DPP structure limits the auto path could otherwise
/// trip after signing, so the preflight gate, this spend path, and the DPP
/// validator stay in lockstep: the selected input count must not exceed
/// `platform_version.dpp.state_transitions.max_address_inputs`
/// (`TransitionOverMaxInputsError`), and the net withdrawal must not exceed
/// `platform_version.system_limits.max_withdrawal_amount`
/// (`WithdrawalBelowMinAmountError`, the range error). Both surface as typed
/// "can't fund" errors with consolidate/split guidance rather than auto-capping
/// (which would change the "withdraw the full withdrawable balance" semantics).
///
/// Returns a [`WithdrawalPlan`] carrying the adjusted withdraw-amount map, the
/// fee strategy targeting the fee-source input, and the `net_withdrawable` /
/// `estimated_fee` figures; or a typed [`PlatformWalletError::AddressOperation`]
/// when no input can absorb the fee while respecting the per-input minimum, the
/// net falls below the minimum withdrawal amount, there are too many inputs, or
/// the net exceeds the maximum withdrawal amount.
/// The minimum net withdrawal the protocol version accepts at `core_fee_per_byte`.
///
/// From the version whose address withdrawal structure rules are fee-capped, the Core fee of
/// the asset unlock is carved out of the withdrawn amount, so the floor is
/// `min_withdrawal_amount` plus that fee (`validate_structure_v1` in dpp). Earlier versions
/// draw the fee from the Core credit pool and floor at `min_withdrawal_amount` alone.
///
/// A rate below `MIN_CORE_FEE_PER_BYTE` is never valid on-chain, so it is treated as that
/// minimum: a binding that defaults the rate to zero must not plan against a lower floor than
/// any withdrawal can actually use.
fn min_withdrawal_amount_for(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Credits {
    let core_fee_per_byte = core_fee_per_byte.max(MIN_CORE_FEE_PER_BYTE);
    if platform_version
        .dpp
        .state_transitions
        .address_funds
        .validate_credit_withdrawal_structure
        == 0
    {
        platform_version.system_limits.min_withdrawal_amount
    } else {
        min_withdrawal_amount_with_core_fee(core_fee_per_byte, platform_version)
    }
}

fn reserve_withdrawal_fee_on_largest_input(
    mut selected: BTreeMap<PlatformAddress, Credits>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<WithdrawalPlan, PlatformWalletError> {
    // DPP's `AddressCreditWithdrawalTransition` v0 validator rejects the whole
    // transition when `inputs.len() > max_address_inputs` (16 on v2/v3) with
    // `TransitionOverMaxInputsError` — see `validate_structure` in
    // `address_credit_withdrawal_transition/v0/state_transition_validation.rs`.
    // The auto path uses exactly one input per selected withdrawable address,
    // so an account with more than `max_address_inputs` funded (≥ min_input)
    // addresses would otherwise preflight as withdrawable, sign, then
    // deterministically fail structure validation. Gate it here so the
    // preflight reports `can_withdraw = false` with an actionable
    // "too many inputs — consolidate" reason BEFORE signing. We ERROR rather
    // than silently dropping inputs down to the cap: capping would change the
    // "withdraw the full withdrawable balance" semantics and is a product
    // decision out of scope.
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    if selected.len() > max_address_inputs {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Too many funded addresses to withdraw at once: {} addresses clear the \
             per-input minimum but the protocol allows at most {} inputs per \
             withdrawal. Consolidate funds onto fewer addresses, then withdraw.",
            selected.len(),
            max_address_inputs
        )));
    }

    let accumulated: Credits = selected
        .values()
        .copied()
        .fold(0, |acc, b| acc.saturating_add(b));

    // Estimate the transition fee for the selected input count (no change
    // output on the auto path).
    let estimated_fee = AddressCreditWithdrawalTransition::estimate_min_fee(
        selected.len(),
        false, // no change output
        platform_version,
    );

    // Locate the fee-source input: the largest balance, ties broken by the
    // first in BTreeMap (address-hash) order so the choice is deterministic.
    // `max_by_key` returns the *last* maximal element on ties, so iterate and
    // keep the first occurrence of the maximum explicitly.
    let (fee_source_index, fee_source_addr, fee_source_balance) = selected
        .iter()
        .enumerate()
        .fold(None, |best, (idx, (&addr, &balance))| match best {
            Some((_, _, best_balance)) if best_balance >= balance => best,
            _ => Some((idx, addr, balance)),
        })
        .expect("selected is non-empty: callers reject empty input maps");

    // The reduced fee-source amount must still be ≥ `min_input_amount`, and the
    // overall withdrawal (accumulated − estimated_fee) must clear the minimum
    // withdrawal amount at the chosen Core fee rate, otherwise the transition
    // is rejected on-chain.
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    let min_withdrawal_amount = min_withdrawal_amount_for(core_fee_per_byte, platform_version);
    // DPP rejects `withdrawal_amount > max_withdrawal_amount` (50_000_000_000_000
    // = 500 DASH on v1/v2 system_limits) with `WithdrawalBelowMinAmountError`
    // (the range error carries both bounds) — see `validate_structure` in
    // `address_credit_withdrawal_transition/v0/state_transition_validation.rs`.
    // The auto path withdraws the full withdrawable balance, so an account whose
    // aggregate-minus-fee exceeds the maximum would otherwise preflight as
    // withdrawable, sign, then fail structure validation. Fold the max into the
    // same range check as the min below.
    let max_withdrawal_amount = platform_version.system_limits.max_withdrawal_amount;

    let withdraw_total = accumulated.saturating_sub(estimated_fee);
    if accumulated <= estimated_fee || withdraw_total < min_withdrawal_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Insufficient balance for withdrawal fee: available {} credits, \
             estimated fee {}, leaving {} below the minimum withdrawal amount {}",
            accumulated, estimated_fee, withdraw_total, min_withdrawal_amount
        )));
    }
    if withdraw_total > max_withdrawal_amount {
        // ERROR rather than auto-cap: capping would change the "withdraw the
        // full withdrawable balance" semantics and is a product decision out
        // of scope. A clear "exceeds the maximum — split it up" message
        // matches the validator and tells the user what to do.
        return Err(PlatformWalletError::AddressOperation(format!(
            "Withdrawal amount {} exceeds the maximum single withdrawal of {} \
             credits. Withdraw to fewer addresses at a time, or split the \
             withdrawal into multiple transactions.",
            withdraw_total, max_withdrawal_amount
        )));
    }

    let fee_source_amount = fee_source_balance.saturating_sub(estimated_fee);
    if fee_source_amount < min_input_amount {
        // The largest input cannot absorb the fee while staying above the
        // per-input minimum, so no input can: a genuine insufficiency.
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot reserve withdrawal fee on the fee-source input: largest input \
             balance {} minus estimated fee {} leaves {}, below the minimum input \
             amount {}. Consolidate funds onto fewer addresses or fund the largest \
             address more before withdrawing.",
            fee_source_balance, estimated_fee, fee_source_amount, min_input_amount
        )));
    }

    // Same key → BTreeMap ordering (and thus the index resolution below) is
    // preserved; only the withdraw amount on the fee-source input shrinks.
    selected.insert(fee_source_addr, fee_source_amount);

    // The fee-strategy index is a u16; guard the narrowing so a pathological
    // input count (> u16::MAX) errors instead of silently wrapping to the
    // wrong fee-source input.
    let fee_source_index_u16: u16 = fee_source_index.try_into().map_err(|_| {
        PlatformWalletError::AddressOperation(format!(
            "Too many withdrawal inputs: fee-source index {} exceeds u16::MAX",
            fee_source_index
        ))
    })?;

    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(
        fee_source_index_u16,
    )];

    Ok(WithdrawalPlan {
        inputs: selected,
        fee_strategy,
        // `withdraw_total = accumulated − estimated_fee` is the net amount the
        // chain pays out (the fee is booked from the fee-source input's
        // remaining balance). We computed and validated it above against
        // `min_withdrawal_amount`, so it is the figure a UI should display.
        net_withdrawable: withdraw_total,
        estimated_fee,
    })
}

#[cfg(test)]
mod tests;

/// Integration test for the cache-vs-chain seam that this PR moves: the
/// `plan_withdrawal` orchestrator must size each input from the balance the
/// SDK's `AddressInfo::fetch_many` proof query returns (the on-chain truth the
/// spend re-checks), NOT from the wallet's cached `address_credit_balance`.
///
/// This is the behavior the pure-function tests above can't reach, because
/// they call `reserve_withdrawal_fee_on_largest_input` directly with balances
/// already chosen. Here we deliberately make the cache DISAGREE with the
/// chain (a doubled/stale cached balance for one address) and assert the plan
/// follows the chain. A future regression that reintroduced a cache read
/// (e.g. `.unwrap_or_else(|| cached_balance)`) would fail this test.
#[cfg(test)]
mod plan_withdrawal_seam_tests;
