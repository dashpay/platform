use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress,
};
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
use dpp::state_transition::address_credit_withdrawal_transition::{
    AddressCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::state_transition::{validate_state_transition_size, StateTransition};
use dpp::version::PlatformVersion;
use dpp::withdrawal::{
    max_withdrawal_amount_with_core_fee, min_withdrawal_amount_with_core_fee, Pooling,
};

use super::transfer::{candidates_by_witness_kind, counts_per_kind, AutoSelectCandidates};
use super::{address_lookup_batches, checked_sum_credits, saturating_sum_credits, InputSelection};
use crate::error::promote_address_nonce_error_or_sdk;
use crate::wallet::identity::network::NoStoredKeyAddressSigner;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::address_credit_withdrawal::WithdrawAddressFunds;
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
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
/// `AddressInfo::fetch_many`; the AUTO spend path signs from that same read,
/// with the nonces it returned, and reads nothing else before signing.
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
    /// The credits reserved for Core: the sum of the adjusted amounts in
    /// [`Self::inputs`] (the fee-source entry already leaves room for
    /// [`Self::estimated_fee`]). From protocol version 14 the Core fee at the
    /// plan's rate is carved out of it, so it is not the L1 payout. It is
    /// the figure that must clear the protocol's minimum withdrawal at the
    /// chosen Core fee rate (see `min_withdrawal_amount_for`).
    pub net_withdrawable: Credits,
    /// The estimated address-credit-withdrawal transition fee reserved on the
    /// fee-source input, sized from the selected input count (no change
    /// output) and the active platform version's fee schedule.
    pub estimated_fee: Credits,
    /// The smallest amount a withdrawal may carry at the chosen Core fee
    /// rate (see `min_withdrawal_amount_for`).
    pub min_withdrawable: Credits,
    /// The largest amount this account can withdraw in one transition. For a
    /// plan of everything it equals `net_withdrawable`; for a plan of a
    /// requested amount it is the ceiling that amount was checked against.
    pub max_withdrawable: Credits,
}

impl PlatformAddressWallet {
    /// Withdraw platform credits to a Core L1 address.
    ///
    /// Input addresses can be specified explicitly or selected automatically
    /// from the account via [`InputSelection::Auto`] (everything) or
    /// [`InputSelection::AutoForAmount`].
    ///
    /// The automatic variants choose among the account's `P2pkh` addresses
    /// and those of its `P2pqkh` addresses `address_signer` can sign for
    /// (`can_sign_with`), the `P2pqkh` ones only where the network has the
    /// type: the candidates of a transfer's automatic selection. A `P2pqkh`
    /// address is spent with a key derived from the wallet's seed, which only
    /// a signer built for it holds
    /// ([`P2pqkhSeedSigner`](super::P2pqkhSeedSigner), by itself or inside a
    /// [`WithP2pqkhSigner`](super::WithP2pqkhSigner)); with any other signer
    /// the plan is made of `P2pkh` addresses alone.
    ///
    /// The automatic selections leave the fee-source input the estimated fee,
    /// which counts no stored input key. A signer whose `P2pqkh` witness asks
    /// Platform to store its public key is therefore refused before anything
    /// is sent; to store keys, name the inputs
    /// ([`InputSelection::Explicit`]).
    ///
    /// If `platform_version` is `None`, the wallet's SDK version
    /// (`self.sdk.version()`) is used for fee estimation and every
    /// version-keyed limit during auto-selection — the same source the UI
    /// preflight reads, so the gate and the spend path never diverge on a
    /// non-latest-pinned SDK. An explicit `Some(v)` is honored as given.
    ///
    /// `address_signer` signs for the input [`PlatformAddress`]es; the wallet
    /// struct carries no key material itself (see the type-level docs on
    /// [`PlatformAddressWallet`]).
    ///
    /// A `core_fee_per_byte` of 0 pays [`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`],
    /// as in rs-sdk-ffi and the preflights; any other rate is submitted as given.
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
        let core_fee_per_byte = core_fee_per_byte_or_default(core_fee_per_byte);
        // Validate that the output script is a supported type (P2PKH or P2SH).
        if !output_script.is_p2pkh() && !output_script.is_p2sh() {
            return Err(PlatformWalletError::AddressOperation(
                "Output script must be P2PKH or P2SH".to_string(),
            ));
        }

        // `proof_height` is the broadcast proof's committed block — the
        // height pin for the reconciled absolutes below.
        let (address_infos, proof_height) = match input_selection {
            InputSelection::Explicit(inputs) => {
                if inputs.is_empty() {
                    return Err(PlatformWalletError::AddressOperation(
                        "Withdrawal requires at least one input address".to_string(),
                    ));
                }
                self.sdk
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
                self.sdk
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
            selection @ (InputSelection::Auto | InputSelection::AutoForAmount(_)) => {
                // `Auto` withdraws everything; `AutoForAmount` withdraws the
                // amount it carries. Both run the same planner.
                let amount = match selection {
                    InputSelection::AutoForAmount(amount) => Some(amount),
                    _ => None,
                };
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
                //
                // The plan leaves the fee-source input the fee by the estimate,
                // which counts no stored input key: a `P2pqkh` witness that
                // asks Platform to store its public key costs far more than
                // that. So the signer is held to witnesses that store none
                // (the wallet's own `P2pqkh` signer makes no other), and one
                // that asks is refused before anything is sent. A caller that
                // wants keys stored names its inputs and their amounts.
                let address_signer = NoStoredKeyAddressSigner::new(address_signer);
                // Planning signs and sends nothing, so a failure there,
                // including its balance read, is refused before dispatch.
                // The transition is signed with the nonces from that same
                // read: a second read after planning could fail too, and its
                // failure would read as possibly sent.
                let (plan, nonces) = self
                    .plan_withdrawal_with_nonces(
                        account_index,
                        amount,
                        core_fee_per_byte,
                        &address_signer,
                        platform_version,
                    )
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let inputs = inputs_with_next_nonce(plan.inputs, &nonces)?;
                self.sdk
                    .withdraw_address_funds_with_nonce(
                        inputs,
                        None,
                        plan.fee_strategy,
                        core_fee_per_byte,
                        Pooling::Never,
                        output_script,
                        &address_signer,
                        None,
                    )
                    .await
                    .map_err(|error| {
                        if address_signer.refused_a_stored_key() {
                            stored_input_key_withdrawal_refusal()
                        } else {
                            promote_address_nonce_error_or_sdk(error)
                        }
                    })?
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
    ///
    /// The plan is made of the account's `P2pkh` addresses alone: the plan of
    /// a withdrawal whose signer holds no key of a `P2pqkh` address. For a
    /// signer that does, use
    /// [`preflight_withdrawal_with_signer`](Self::preflight_withdrawal_with_signer).
    pub async fn preflight_withdrawal(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal_from_p2pkh(account_index, None, core_fee_per_byte, None)
            .await
    }

    /// Plan the withdrawal of everything `withdraw(...)` would make with
    /// [`InputSelection::Auto`] and `address_signer`, without signing or
    /// broadcasting: [`preflight_withdrawal`](Self::preflight_withdrawal) with
    /// the account's `P2pqkh` addresses the signer can sign for among the
    /// candidates.
    ///
    /// The signer is only asked which addresses it can sign for
    /// (`can_sign_with`). The plan is the one `withdraw(...)` executes with the
    /// same signer and no planning version of the caller's own.
    pub async fn preflight_withdrawal_with_signer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
        address_signer: &S,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal(account_index, None, core_fee_per_byte, address_signer, None)
            .await
    }

    /// Plan a withdrawal of exactly `amount` credits from `account_index`
    /// ([`InputSelection::AutoForAmount`]), without signing or broadcasting.
    ///
    /// The amount counterpart of
    /// [`preflight_withdrawal`](Self::preflight_withdrawal): same balance
    /// read, same planner the spend runs. An amount the account cannot meet
    /// comes back as [`PlatformWalletError::WithdrawalAmountOutOfRange`],
    /// which carries the smallest and largest amount that would work.
    ///
    /// As [`preflight_withdrawal`](Self::preflight_withdrawal), it plans from
    /// the account's `P2pkh` addresses alone; for a signer that holds keys of
    /// `P2pqkh` addresses, use
    /// [`preflight_withdrawal_amount_with_signer`](Self::preflight_withdrawal_amount_with_signer).
    pub async fn preflight_withdrawal_amount(
        &self,
        account_index: u32,
        amount: Credits,
        core_fee_per_byte: u32,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal_from_p2pkh(account_index, Some(amount), core_fee_per_byte, None)
            .await
    }

    /// Plan the withdrawal of exactly `amount` credits `withdraw(...)` would
    /// make with [`InputSelection::AutoForAmount`] and `address_signer`,
    /// without signing or broadcasting:
    /// [`preflight_withdrawal_amount`](Self::preflight_withdrawal_amount) with
    /// the account's `P2pqkh` addresses the signer can sign for among the
    /// candidates.
    pub async fn preflight_withdrawal_amount_with_signer<
        S: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        account_index: u32,
        amount: Credits,
        core_fee_per_byte: u32,
        address_signer: &S,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal(
            account_index,
            Some(amount),
            core_fee_per_byte,
            address_signer,
            None,
        )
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
    /// `AddressInfo::fetch_many` proof query. For the AUTO spend path this is
    /// the only balance read before signing: it signs from this read, nonces
    /// included, and Platform checks that the input amounts still fit the
    /// balances when it validates the transition. The wallet's cached
    /// `address_credit_balance` is deliberately NOT used to size inputs: a
    /// stale cache (lagging the chain) or a doubled cache (a sync/reconcile
    /// race writing a balance larger than reality) would let the planner
    /// select an input amount Platform then rejects with
    /// `AddressNotEnoughFundsError` (the account's balance looked fundable in
    /// preflight, but the per-input on-chain balance was short). Sizing the
    /// plan from on-chain balances is what makes the "single source of
    /// truth" guarantee hold even when the cache is wrong.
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
    ///
    /// With `amount: Some(credits)` the same candidates feed
    /// [`plan_withdrawal_of_amount`] instead, which draws exactly that amount
    /// from as few addresses as possible.
    ///
    /// # Candidates
    ///
    /// The account's `P2pkh` addresses and those of its `P2pqkh` addresses
    /// `address_signer` can sign for, the latter only where their type can be
    /// used: not below the protocol version that brought it, by the caller's
    /// `explicit_version` if it gave one and by what the SDK knows of the
    /// network ([`Self::spendable_candidate_addresses`], the candidates of a
    /// transfer's automatic selection). The signer is asked nothing else.
    pub(crate) async fn plan_withdrawal<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal_with_nonces(
            account_index,
            amount,
            core_fee_per_byte,
            address_signer,
            explicit_version,
        )
        .await
        .map(|(plan, _)| plan)
    }

    /// [`plan_withdrawal`](Self::plan_withdrawal), with the current nonce of
    /// every funded address from the same balance read.
    async fn plan_withdrawal_with_nonces<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<(WithdrawalPlan, BTreeMap<PlatformAddress, AddressNonce>), PlatformWalletError>
    {
        let (candidate_addresses, p2pqkh_key_types) = self
            .spendable_candidate_addresses(account_index, address_signer, explicit_version)
            .await?;
        self.plan_withdrawal_among(
            candidate_addresses,
            &p2pqkh_key_types,
            amount,
            core_fee_per_byte,
            explicit_version,
        )
        .await
    }

    /// [`plan_withdrawal`](Self::plan_withdrawal) among the `P2pkh` addresses
    /// of `account_index` alone: the plan of a withdrawal whose signer holds
    /// no key of a `P2pqkh` address. Planned at `explicit_version` when the
    /// caller gave one, and at the SDK's otherwise.
    pub(crate) async fn plan_withdrawal_from_p2pkh(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        let candidate_addresses = self.candidate_address_set(account_index).await?;
        self.plan_withdrawal_among(
            candidate_addresses,
            &BTreeMap::new(),
            amount,
            core_fee_per_byte,
            explicit_version,
        )
        .await
        .map(|(plan, _)| plan)
    }

    /// The plan of a withdrawal among `candidate_addresses`, with their
    /// balances read from Platform, and the nonce that read returned for each
    /// funded address. `p2pqkh_key_types` names the key type of each
    /// `P2pqkh` candidate, which decides the size of its witness.
    async fn plan_withdrawal_among(
        &self,
        candidate_addresses: BTreeSet<PlatformAddress>,
        p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<(WithdrawalPlan, BTreeMap<PlatformAddress, AddressNonce>), PlatformWalletError>
    {
        // The same rate `withdraw` submits for this input, so a preflight at 0
        // plans what the withdrawal at 0 pays.
        let core_fee_per_byte = core_fee_per_byte_or_default(core_fee_per_byte);
        // Candidate SET only — balances are read fresh from the chain below,
        // NOT from the account cache. The wallet-manager read lock was dropped
        // when the set was gathered, so a concurrent sync/reconcile isn't
        // blocked behind the proof round-trip.
        if candidate_addresses.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "No funded addresses available for withdrawal".to_string(),
            ));
        }

        // Read the authoritative on-chain balance for each candidate
        // (`AddressInfo::fetch_many` over a `BTreeSet<PlatformAddress>`), so
        // a stale or doubled cache can no longer make the planner
        // over-request. An address the proof reports as
        // absent / missing (`None`) has no on-chain balance and maps to 0,
        // which the dust filter then drops.
        //
        // A node answers for a limited number of addresses in one query, so
        // the candidates are asked for in batches of that many.
        let lookup_limit = explicit_version
            .unwrap_or_else(|| self.sdk.version())
            .drive_abci
            .query
            .max_returned_elements as usize;
        let mut funded: Vec<(PlatformAddress, Credits)> = Vec::new();
        let mut nonces = BTreeMap::new();
        for batch in address_lookup_batches(candidate_addresses, lookup_limit) {
            let on_chain: dash_sdk::query_types::AddressInfos =
                AddressInfo::fetch_many(self.sdk.as_ref(), batch).await?;
            nonces.extend(
                on_chain
                    .iter()
                    .filter_map(|(address, info)| info.as_ref().map(|info| (*address, info.nonce))),
            );
            funded.extend(
                on_chain
                    .into_iter()
                    .map(|(address, info)| (address, info.map(|i| i.balance).unwrap_or(0))),
            );
        }

        // Single source of truth for the planning version: when the caller
        // pins an explicit `Some(v)` we honor it, but the default is the
        // wallet's SDK version (`self.sdk.version()`) — NOT
        // `LATEST_PLATFORM_VERSION`. This is the same network-floored,
        // protocol-version-tracking accessor that `min_input_amount` and
        // `min_output_amount` read, so the preflight gate and the spend path
        // size every version-keyed value (min_input_amount,
        // min_withdrawal_amount, max_address_inputs, max_withdrawal_amount,
        // the size of a transition and `estimate_min_fee`) against the SAME
        // version. Defaulting to LATEST here would let the gate and the spend
        // path diverge on a non-latest-pinned SDK.
        //
        // It is read after the balances were: their proofs bring an SDK that
        // tracks the network up to the network's version, so the first plan
        // of a fresh SDK is made with the network's limits (the most a
        // withdrawal may carry among them) and not those of the version the
        // SDK starts at. A pinned SDK stays at its version.
        let platform_version = explicit_version.unwrap_or_else(|| self.sdk.version());

        // Let the helper apply the per-input-minimum filter and classify the
        // dust-only case. Keeping the filter in a free function mirrors the
        // transfer path and makes the dust policy unit-testable without a
        // live wallet.
        let selected = select_withdrawable_inputs(funded, platform_version)?;

        let plan = match amount {
            None => reserve_withdrawal_fee_on_largest_input(
                selected,
                p2pqkh_key_types,
                core_fee_per_byte,
                platform_version,
            ),
            Some(amount) => plan_withdrawal_of_amount(
                selected,
                p2pqkh_key_types,
                amount,
                core_fee_per_byte,
                platform_version,
            ),
        }?;
        Ok((plan, nonces))
    }
}

/// The plan's inputs with the nonce each must be signed with: one past the
/// nonce the planning read returned.
fn inputs_with_next_nonce(
    inputs: BTreeMap<PlatformAddress, Credits>,
    nonces: &BTreeMap<PlatformAddress, AddressNonce>,
) -> Result<BTreeMap<PlatformAddress, (AddressNonce, Credits)>, PlatformWalletError> {
    inputs
        .into_iter()
        .map(|(address, credits)| {
            let next = nonces
                .get(&address)
                .and_then(|nonce| nonce.checked_add(1))
                .ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(format!(
                        "{address:?} has no nonce left to fund a withdrawal"
                    ))
                })?;
            Ok((address, (next, credits)))
        })
        .collect()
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

/// The Core fee rate a Platform address withdrawal pays for the rate its caller
/// gave: 0 means [`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`], as it does in
/// rs-sdk-ffi, so a host that passes 0 for "the default" plans and submits the
/// same rate on every layer. Any other rate is kept, valid or not: the protocol
/// judges it.
fn core_fee_per_byte_or_default(core_fee_per_byte: u32) -> u32 {
    if core_fee_per_byte == 0 {
        DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE
    } else {
        core_fee_per_byte
    }
}

/// The minimum net withdrawal the protocol version accepts at `core_fee_per_byte`.
///
/// From the version whose address withdrawal structure rules are fee-capped, the Core fee of
/// the asset unlock is carved out of the withdrawn amount, so the floor is
/// `min_withdrawal_amount` plus that fee (`validate_structure_v1` in dpp). Earlier versions
/// draw the fee from the Core credit pool and floor at `min_withdrawal_amount` alone.
///
/// Callers pass the effective rate ([`core_fee_per_byte_or_default`] has already read 0 as
/// the default). A rate below `MIN_CORE_FEE_PER_BYTE` is never valid on-chain, so it is still
/// treated as that minimum rather than planning against a floor no withdrawal can use.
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

/// The most one withdrawal may reserve at `core_fee_per_byte`, as the structure validation
/// reads it (`max_withdrawal_amount_with_core_fee` in dpp): `max_withdrawal_amount` (500 DASH)
/// up to protocol version 15, and `max_withdrawal_amount` (4000 DASH) plus the Core fee from
/// 16, where the limit applies to the output.
///
/// A rate below `MIN_CORE_FEE_PER_BYTE` is treated as that minimum, as in
/// [`min_withdrawal_amount_for`].
fn max_withdrawal_amount_for(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    max_withdrawal_amount_with_core_fee(
        core_fee_per_byte.max(MIN_CORE_FEE_PER_BYTE),
        platform_version,
    )
    .map_err(|e| PlatformWalletError::AddressOperation(e.to_string()))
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
/// the most a withdrawal may reserve, `max_withdrawal_amount_with_core_fee`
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
fn reserve_withdrawal_fee_on_largest_input(
    mut selected: BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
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

    // The same for the size a state transition may have, which `P2pqkh`
    // inputs reach before the input cap: the witness of one carries a
    // post-quantum public key and signature of several kilobytes. As with the
    // cap, this errors and does not trim.
    let size = withdrawal_size_with_full_witnesses(
        &selected,
        p2pqkh_key_types,
        core_fee_per_byte,
        platform_version,
    )?;
    if let Err(too_large) = validate_state_transition_size(size as u64, platform_version) {
        let post_quantum = selected.keys().filter(|a| a.is_p2pqkh()).count();
        return Err(PlatformWalletError::AddressOperation(format!(
            "Withdrawing from every funded address makes a transition of {} bytes, above \
             the limit of {}: {post_quantum} of its {} inputs are post-quantum addresses, \
             whose witnesses are several kilobytes each. Withdraw an amount instead, or \
             consolidate funds onto fewer addresses, then withdraw.",
            too_large.actual_size_bytes(),
            too_large.max_size_bytes(),
            selected.len(),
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
    // DPP rejects a `withdrawal_amount` above the most a withdrawal may reserve
    // with `WithdrawalBelowMinAmountError` (the range error carries both bounds)
    // — see `validate_structure` in
    // `address_credit_withdrawal_transition/v0/state_transition_validation.rs`.
    // `max_withdrawal_amount_for` reads that maximum through the helper the
    // validator reads.
    // The auto path withdraws the full withdrawable balance, so an account whose
    // aggregate-minus-fee exceeds the maximum would otherwise preflight as
    // withdrawable, sign, then fail structure validation. Fold the max into the
    // same range check as the min below.
    let max_withdrawal_amount = max_withdrawal_amount_for(core_fee_per_byte, platform_version)?;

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

    // The account ceiling, computed as the amount planner computes it, so
    // both plans report the same figure. It can exceed `withdraw_total`: an
    // address holding less than one input adds to the fee lowers the sweep.
    let max_withdrawable = withdrawal_ceiling(
        &reachable_selections(
            selected.clone(),
            p2pqkh_key_types,
            core_fee_per_byte,
            platform_version,
        )?,
        max_withdrawal_amount,
    );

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
        min_withdrawable: min_withdrawal_amount,
        max_withdrawable,
        inputs: selected,
        fee_strategy,
        // `withdraw_total = accumulated − estimated_fee` is the amount that
        // leaves Platform for Core (the transition fee is booked from the
        // fee-source input's remaining balance). From protocol version 14 the
        // Core fee is carved out of it, so the L1 payout is lower. We validated
        // it above against `min_withdrawal_amount`.
        net_withdrawable: withdraw_total,
        estimated_fee,
    })
}

/// Plan a withdrawal of exactly `amount` credits from `withdrawable`, the
/// account's addresses that clear `min_input_amount` mapped to their full
/// on-chain balance (the output of [`select_withdrawable_inputs`]).
///
/// `amount` is what leaves Platform: the sum of the planned inputs. The
/// transition fee is paid on top of it, out of what stays on the largest
/// chosen address.
///
/// Selection:
/// 1. Order the addresses largest balance first and keep those one transition
///    may spend: at most `max_address_inputs` of them, within the size a
///    transition may have ([`largest_first`]). `p2pqkh_key_types` names the
///    key type of each `P2pqkh` address, which decides the size of its
///    witness.
/// 2. Take addresses from the top until their balances cover `amount` plus the
///    fee for that many inputs. Fewer inputs means a lower fee.
/// 3. Every chosen address except the largest gives its whole balance. The
///    largest gives the rest of `amount` and keeps what is left over, which is
///    at least the fee.
/// 4. If that would have the largest give less than `min_input_amount`, it
///    gives exactly the minimum and the difference stays on the smallest
///    chosen addresses instead, each still giving at least the minimum.
///
/// An amount below the protocol minimum at `core_fee_per_byte`, or above what
/// the addresses can cover, is refused with
/// [`PlatformWalletError::WithdrawalAmountOutOfRange`] carrying both bounds.
/// The size, in bytes, the signed withdrawal of `inputs` will have at most, when each input is
/// spent with its full witness: computed by serializing the transition with a witness of the
/// right size in place of each signature (`AddressWitness::unsigned_placeholder`), in the form
/// the signing path builds, so it follows any change to the transition's encoding.
/// `p2pqkh_key_types` names the key type of each `P2pqkh` input, which decides its witness.
///
/// What the plan does not know yet is taken at its largest: the nonce of every input, each
/// input's amount (its whole balance) and the Core script paid to (a P2PKH one, the longer of
/// the two a withdrawal may pay). So the result is never below the signed withdrawal's size.
///
/// An input with no witness whose size the address shows (a `P2pqkh` one missing from the key
/// types, a `P2sh` or `P2pqsh` one) is an internal error: automatic selection offers none.
fn withdrawal_size_with_full_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    let input_witnesses = inputs
        .keys()
        .map(|address| {
            AddressWitness::unsigned_placeholder(address, p2pqkh_key_types.get(address).copied())
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation(
                "Internal selection error: a selected input has no witness of a known size"
                    .to_string(),
            )
        })?;
    let withdrawal: StateTransition = match platform_version
        .dpp
        .state_transitions
        .address_funds
        .credit_withdrawal
    {
        0 => AddressCreditWithdrawalTransitionV0 {
            inputs: inputs
                .iter()
                .map(|(address, credits)| (*address, (AddressNonce::MAX, *credits)))
                .collect(),
            output: None,
            fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            core_fee_per_byte,
            pooling: Pooling::Never,
            output_script: CoreScript::new_p2pkh([0; 20]),
            user_fee_increase: 0,
            input_witnesses,
        }
        .into(),
        version => {
            return Err(PlatformWalletError::AddressOperation(format!(
                "could not work out the size of the withdrawal: this wallet does not know \
                 version {version} of the address credit withdrawal transition"
            )))
        }
    };
    withdrawal
        .serialize_to_bytes()
        .map(|bytes| bytes.len())
        .map_err(|e| {
            PlatformWalletError::AddressOperation(format!(
                "could not work out the size of the withdrawal: {e}"
            ))
        })
}

/// The refusal of an automatic withdrawal whose address signer asked to store an input's
/// public key ([`NoStoredKeyAddressSigner`]), made before anything was sent.
fn stored_input_key_withdrawal_refusal() -> PlatformWalletError {
    PlatformWalletError::AddressOperation(
        "The address signer asked Platform to store an input's public key, which costs more \
         than the fee automatic input selection leaves on the paying input; nothing was sent. \
         Sign without storing keys, or name the inputs and their amounts, leaving the input \
         the fee strategy deducts from the cost of storing the key."
            .to_string(),
    )
    .before_dispatch()
}

/// A set of addresses one withdrawal can spend from together: the addresses with their
/// balances, largest first, their balances summed, and the fee a withdrawal from that many
/// inputs pays.
type ReachableSelection = (AutoSelectCandidates, Credits, Credits);

/// The selections of `withdrawable` one withdrawal can spend from: each within
/// `max_address_inputs` and the size a state transition may have, and with a largest address
/// that can hold the fee back and still give `min_input_amount`.
///
/// Inputs of one kind (a `P2pkh` address, or a `P2pqkh` address of one key type, which
/// `p2pqkh_key_types` names) take the same room in a transition, so of each kind only the
/// largest balances are worth taking, and a selection is described by how many of each kind it
/// takes: every such selection is listed. With one kind they are the largest address, the two
/// largest, and so on. With several, a selection may leave out a larger address whose witness
/// is larger (an SLH-DSA one beside ML-DSA-65 ones) for smaller ones that fit in its place.
///
/// The size matters for `P2pqkh` addresses, whose witnesses are several kilobytes each: about a
/// dozen ML-DSA-65 ones fill a transition, below the input cap.
fn reachable_selections(
    withdrawable: BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<Vec<ReachableSelection>, PlatformWalletError> {
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    // The sort is stable and the map iterates in address order, so equal balances keep a
    // deterministic order.
    let mut candidates: AutoSelectCandidates = withdrawable.into_iter().collect();
    candidates.sort_by_key(|candidate| Reverse(candidate.1));
    let kinds = candidates_by_witness_kind(candidates, p2pqkh_key_types);
    let kind_sizes: Vec<usize> = kinds.iter().map(Vec::len).collect();

    let mut reachable = Vec::new();
    for taken in counts_per_kind(&kind_sizes, max_address_inputs) {
        let mut inputs: AutoSelectCandidates = kinds
            .iter()
            .zip(&taken)
            .flat_map(|(kind, count)| kind[..*count].iter().copied())
            .collect();
        inputs.sort_by_key(|candidate| Reverse(candidate.1));
        let Some(&(_, fee_source_balance)) = inputs.first() else {
            continue;
        };
        let fee = AddressCreditWithdrawalTransition::estimate_min_fee(
            inputs.len(),
            false,
            platform_version,
        );
        if fee_source_balance.saturating_sub(fee) < min_input_amount {
            continue;
        }
        let size = withdrawal_size_with_full_witnesses(
            &inputs.iter().copied().collect(),
            p2pqkh_key_types,
            core_fee_per_byte,
            platform_version,
        )?;
        if validate_state_transition_size(size as u64, platform_version).is_err() {
            continue;
        }
        let covered = saturating_sum_credits(inputs.iter().map(|(_, balance)| *balance));
        reachable.push((inputs, covered, fee));
    }
    Ok(reachable)
}

/// The most an account can withdraw in one transition: the most any of its
/// [`reachable_selections`] gives after its fee. An address holding less than one input adds
/// to the fee can lower it, so that is not always the selection with the most inputs. Never
/// more than `max_withdrawal_amount`, the most one withdrawal may reserve
/// ([`max_withdrawal_amount_for`]): the bound the structure validation holds
/// the amount to, so the ceiling is an amount the chain accepts and no lower.
fn withdrawal_ceiling(reachable: &[ReachableSelection], max_withdrawal_amount: Credits) -> Credits {
    reachable
        .iter()
        .map(|(_, covered, fee)| covered.saturating_sub(*fee))
        .max()
        .unwrap_or(0)
        .min(max_withdrawal_amount)
}

fn plan_withdrawal_of_amount(
    withdrawable: BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    amount: Credits,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<WithdrawalPlan, PlatformWalletError> {
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    let min_withdrawable = min_withdrawal_amount_for(core_fee_per_byte, platform_version);

    let Some(largest_balance) = withdrawable.values().copied().max() else {
        return Err(PlatformWalletError::AddressOperation(
            "No funded addresses available for withdrawal".to_string(),
        ));
    };

    let reachable = reachable_selections(
        withdrawable,
        p2pqkh_key_types,
        core_fee_per_byte,
        platform_version,
    )?;
    if reachable.is_empty() {
        let fee = AddressCreditWithdrawalTransition::estimate_min_fee(1, false, platform_version);
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot reserve the withdrawal fee: the largest address holds {} credits, and it \
             must keep the fee of {} on top of giving at least {}. Consolidate funds onto one \
             address before withdrawing.",
            largest_balance, fee, min_input_amount
        )));
    }
    let max_withdrawable = withdrawal_ceiling(
        &reachable,
        max_withdrawal_amount_for(core_fee_per_byte, platform_version)?,
    );

    if max_withdrawable < min_withdrawable {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Insufficient balance for withdrawal: at most {} credits can be withdrawn after \
             the fee, below the minimum withdrawal amount {}",
            max_withdrawable, min_withdrawable
        )));
    }
    if amount < min_withdrawable || amount > max_withdrawable {
        return Err(PlatformWalletError::WithdrawalAmountOutOfRange {
            requested: amount,
            min: min_withdrawable,
            max: max_withdrawable,
        });
    }

    // The fewest inputs that cover the amount and the fee, and of the
    // selections with as few, the one holding the most. `amount` is within the
    // ceiling, so one of the reachable selections covers it.
    let Some((candidates, covered, estimated_fee)) = reachable
        .iter()
        .filter(|(_, covered, fee)| *covered >= amount.saturating_add(*fee))
        .min_by_key(|(inputs, covered, _)| (inputs.len(), Reverse(*covered)))
    else {
        return Err(PlatformWalletError::WithdrawalAmountOutOfRange {
            requested: amount,
            min: min_withdrawable,
            max: max_withdrawable,
        });
    };

    // Start from every chosen address giving its whole balance, then leave
    // `surplus` behind: on the largest address first, down to the per-input
    // minimum, and the remainder on the smallest ones.
    let input_count = candidates.len();
    let Some(&(fee_source, fee_source_balance)) = candidates.first() else {
        return Err(PlatformWalletError::AddressOperation(
            "Internal selection error: a reachable selection has no input".to_string(),
        ));
    };
    let estimated_fee = *estimated_fee;
    let mut inputs: BTreeMap<PlatformAddress, Credits> = candidates.iter().copied().collect();
    let mut surplus = covered.saturating_sub(amount);

    let kept_on_fee_source = surplus.min(fee_source_balance.saturating_sub(min_input_amount));
    inputs.insert(
        fee_source,
        fee_source_balance.saturating_sub(kept_on_fee_source),
    );
    surplus = surplus.saturating_sub(kept_on_fee_source);

    for (address, balance) in candidates.iter().skip(1).rev() {
        if surplus == 0 {
            break;
        }
        let kept = surplus.min(balance.saturating_sub(min_input_amount));
        inputs.insert(*address, balance.saturating_sub(kept));
        surplus = surplus.saturating_sub(kept);
    }

    if surplus > 0 {
        // Every chosen address is already down to the per-input minimum and
        // together they still exceed the amount.
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot withdraw {} credits from {} addresses: each must give at least {} \
             credits. Consolidate funds onto fewer addresses, or withdraw a larger amount.",
            amount, input_count, min_input_amount
        )));
    }

    let planned = checked_sum_credits(inputs.values().copied())?;
    if planned != amount || kept_on_fee_source < estimated_fee {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: planned {planned} credits for a withdrawal of \
             {amount}, keeping {kept_on_fee_source} for a fee of {estimated_fee}"
        )));
    }

    let fee_source_index = inputs
        .keys()
        .position(|address| *address == fee_source)
        .and_then(|index| u16::try_from(index).ok())
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation(
                "Internal selection error: the fee-source address is not among the inputs"
                    .to_string(),
            )
        })?;

    Ok(WithdrawalPlan {
        inputs,
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(
            fee_source_index,
        )],
        net_withdrawable: amount,
        estimated_fee,
        min_withdrawable,
        max_withdrawable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `PlatformAddress::P2pkh` is `Ord`-derived, so a smaller leading byte sorts
    /// first in the BTreeMap and becomes the `DeductFromInput(0)` target.
    fn addr(first_byte: u8) -> PlatformAddress {
        let mut bytes = [0u8; 20];
        bytes[0] = first_byte;
        PlatformAddress::P2pkh(bytes)
    }

    fn estimated_fee(input_count: usize, pv: &PlatformVersion) -> Credits {
        AddressCreditWithdrawalTransition::estimate_min_fee(input_count, false, pv)
    }

    /// A single funded input must keep `estimated_fee` of headroom: the withdraw
    /// amount on the fee-source input is its balance minus the estimated fee, NOT
    /// the full balance (which would leave zero remaining → `fee_fully_covered =
    /// false` on-chain). With one input it is trivially the largest, so the
    /// emitted strategy targets index 0.
    #[test]
    fn reserves_fee_headroom_on_single_input() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(1, pv);
        let balance = fee + dpp::dash_to_credits!(1.0);

        let mut input = BTreeMap::new();
        input.insert(addr(1), balance);

        let plan = reserve_withdrawal_fee_on_largest_input(input, &BTreeMap::new(), 1, pv)
            .expect("single funded input above the fee should select");

        assert_eq!(plan.inputs.get(&addr(1)).copied(), Some(balance - fee));
        assert_eq!(
            plan.fee_strategy,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            "the single input is the fee source at index 0"
        );
        // The plan's reported figures: the net is the full balance minus the
        // reserved fee, and `estimated_fee` matches the schedule for 1 input.
        assert_eq!(plan.estimated_fee, fee);
        assert_eq!(plan.net_withdrawable, balance - fee);
    }

    /// The reviewer's scenario, corrected: input[0] (lex-smallest, BTreeMap
    /// index 0) is much smaller than the fee while a larger peer exists. The fee
    /// must now be reserved on the LARGER peer (the fee source picked by
    /// balance), so the small lex-smallest input is withdrawn in full and the
    /// larger input's withdraw amount drops by the fee. The emitted strategy
    /// must target the larger input's BTreeMap index, NOT index 0.
    #[test]
    fn reserves_fee_on_largest_input_even_when_lex_smallest_is_tiny() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(2, pv);
        // Small lex-smallest input: too small to absorb the fee on its own
        // (would have failed the old index-0 path), but withdrawn in full here.
        let small = dpp::dash_to_credits!(0.001);
        let large = dpp::dash_to_credits!(10.0);

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(1), small); // lex-smallest → BTreeMap index 0
        inputs.insert(addr(9), large); // larger → BTreeMap index 1

        let plan = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect("the larger peer can absorb the fee");

        assert_eq!(
            plan.inputs.get(&addr(1)).copied(),
            Some(small),
            "the small lex-smallest input is withdrawn in full"
        );
        assert_eq!(
            plan.inputs.get(&addr(9)).copied(),
            Some(large - fee),
            "the fee is reserved on the largest input"
        );
        assert_eq!(
            plan.fee_strategy,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(1)],
            "the emitted DeductFromInput index points at the largest input (BTreeMap index 1)"
        );
        // The net withdrawable is the aggregate minus the reserved fee, the
        // figure a UI preflight would display.
        assert_eq!(plan.estimated_fee, fee);
        assert_eq!(plan.net_withdrawable, small + large - fee);
    }

    /// The emitted `DeductFromInput` index points at the largest input even when
    /// that input is NOT the last in BTreeMap (address-hash) order — i.e. the
    /// balance ranking and the address-hash ranking disagree.
    #[test]
    fn emitted_index_points_at_largest_input_not_last() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(3, pv);
        let large = dpp::dash_to_credits!(10.0);
        let small_a = dpp::dash_to_credits!(0.01);
        let small_b = dpp::dash_to_credits!(0.02);

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(1), large); // lex-smallest → BTreeMap index 0, largest balance
        inputs.insert(addr(5), small_a); // index 1
        inputs.insert(addr(9), small_b); // index 2

        let plan = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect("the largest input can absorb the fee");

        assert_eq!(
            plan.fee_strategy,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            "the largest input is at BTreeMap index 0, so the fee deducts from index 0"
        );
        assert_eq!(plan.inputs.get(&addr(1)).copied(), Some(large - fee));
        assert_eq!(plan.inputs.get(&addr(5)).copied(), Some(small_a));
        assert_eq!(plan.inputs.get(&addr(9)).copied(), Some(small_b));
        assert_eq!(plan.estimated_fee, fee);
        assert_eq!(plan.net_withdrawable, large + small_a + small_b - fee);
    }

    /// Genuine insufficiency: even the LARGEST input cannot retain
    /// `estimated_fee` while keeping its withdraw amount ≥ `min_input_amount`,
    /// so no input can. We error rather than ship a guaranteed-rejected
    /// transition (mirrors the transfer path's headroom error). The aggregate
    /// here clears `min_withdrawal_amount`, so the error is specifically the
    /// per-input headroom failure, not the aggregate-too-small gate.
    #[test]
    fn errors_when_largest_input_too_small_to_absorb_fee() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(3, pv);
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
        let min_withdrawal = min_withdrawal_amount_for(1, pv);

        // Largest input leaves < min_input after the fee is reserved.
        let large = fee + min_input - 1;
        // Two equal peers, each smaller than `large` so it stays the maximum,
        // sized so the aggregate clears `min_withdrawal_amount + fee`.
        let peer = large / 2;

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(1), peer);
        inputs.insert(addr(5), peer);
        inputs.insert(addr(9), large);

        // Sanity: the aggregate clears the withdrawal minimum, so the only
        // remaining failure path is the largest-input headroom check.
        let accumulated = peer + peer + large;
        assert!(
            accumulated.saturating_sub(fee) >= min_withdrawal,
            "test setup: aggregate must clear the withdrawal minimum"
        );

        let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect_err("largest input below fee + min_input must error");
        assert!(matches!(err, PlatformWalletError::AddressOperation(_)));
    }

    /// Aggregate balance below the fee (or leaving less than the minimum
    /// withdrawal amount) is rejected up front.
    #[test]
    fn errors_when_total_below_fee() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(1, pv);

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(1), fee - 1);

        let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect_err("balance below the fee must error");
        assert!(matches!(err, PlatformWalletError::AddressOperation(_)));
    }

    // ---- Planner-shaped tests for the new `WithdrawalPlan` contract ----
    //
    // These exercise the planning phase the UI preflight and the real
    // `withdraw(...)` path share, focusing on the three figures the preflight
    // surfaces: a fee-covering success returns the expected net, and the two
    // genuine "can't-fund" cases the FFI must report as `can_withdraw = false`.

    /// Covers-fee success: a single input comfortably above `min_input_amount`
    /// + the fee yields a plan whose `net_withdrawable` is exactly
    /// `Σ inputs − estimated_fee` and whose `inputs` reserve that fee on the
    /// fee-source input. This is the figure a UI preflight displays as "amount
    /// to withdraw".
    #[test]
    fn plan_covers_fee_returns_expected_net() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(1, pv);
        let balance = fee + dpp::dash_to_credits!(2.0);

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(3), balance);

        let plan = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect("a balance above min_input + fee must plan successfully");

        assert_eq!(plan.estimated_fee, fee);
        assert_eq!(
            plan.net_withdrawable,
            balance - fee,
            "net withdrawable is the input sum minus the reserved fee"
        );
        assert_eq!(
            plan.inputs.get(&addr(3)).copied(),
            Some(balance - fee),
            "the fee-source input keeps fee headroom"
        );
    }

    /// Single-input-below-(min_input + fee): the only funded input cannot keep
    /// `≥ min_input_amount` after reserving the fee, so no input can absorb it.
    /// The planner must return a typed "can't-fund" error (NOT a panic, NOT a
    /// success) so the FFI can report `can_withdraw = false`.
    ///
    /// The two guards (`accumulated ≤ fee || net < min_withdrawal`) are checked
    /// before the per-input headroom check, so this test sizes the input to net
    /// **above** `min_withdrawal_amount` — isolating the per-input headroom
    /// failure. With more than one input (so the largest is not trivially the
    /// whole aggregate) the per-input check is the only one left to fire. This
    /// is the multi-input variant of `errors_when_largest_input_too_small_to_
    /// absorb_fee`, reframed around the planner's "can't-fund" contract.
    #[test]
    fn plan_largest_input_below_min_plus_fee_cant_fund() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(2, pv);
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
        let min_withdrawal = min_withdrawal_amount_for(1, pv);

        // Largest input leaves < min_input after the fee is reserved on it.
        let large = fee + min_input - 1;
        // A peer (smaller than `large`, so `large` stays the maximum) sized so
        // the aggregate-after-fee clears the withdrawal minimum, isolating the
        // per-input headroom failure from the aggregate gate.
        let peer = min_withdrawal + min_input; // ≥ min_input, < large
        assert!(
            peer < large,
            "test setup: peer must stay below the largest input"
        );

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(2), peer);
        inputs.insert(addr(8), large);

        // Sanity: the aggregate clears the withdrawal minimum after the fee, so
        // the only remaining failure path is the largest-input headroom check.
        let accumulated = peer + large;
        assert!(
            accumulated.saturating_sub(fee) >= min_withdrawal,
            "test setup: aggregate-after-fee must clear the withdrawal minimum"
        );

        let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect_err("the largest input below min_input + fee cannot fund a withdrawal");
        assert!(
            matches!(err, PlatformWalletError::AddressOperation(_)),
            "can't-fund must be a typed error the FFI maps to can_withdraw = false"
        );
    }

    /// Aggregate-below-min_withdrawal-after-fee: a single input clears
    /// `min_input_amount` and is larger than the fee (so it is not rejected by
    /// the `accumulated ≤ fee` guard), yet its net (`balance − fee`) is still
    /// below `system_limits.min_withdrawal_amount`. The planner must reject
    /// this as a typed "can't-fund" error so the FFI reports
    /// `can_withdraw = false` rather than shipping a transition the chain
    /// rejects on the minimum.
    ///
    /// Constructed only when `min_withdrawal_amount > 0` (always true on the
    /// real versions). The input is `fee + min_withdrawal − 1`, so it exceeds
    /// the fee but nets exactly one credit short of the withdrawal floor.
    #[test]
    fn plan_aggregate_below_min_withdrawal_cant_fund() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(1, pv);
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
        let min_withdrawal = min_withdrawal_amount_for(1, pv);

        // Net = balance − fee = min_withdrawal − 1, i.e. one credit short of
        // the withdrawal floor while still clearing the fee.
        let balance = fee + min_withdrawal - 1;
        // The input itself clears the per-input minimum, so this is genuinely
        // the aggregate-below-min_withdrawal gate, not the dust filter.
        assert!(
            balance >= min_input,
            "test setup: the input must clear the per-input minimum"
        );
        assert!(
            balance > fee,
            "test setup: the input must exceed the fee so the accumulated ≤ fee guard doesn't fire"
        );

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(4), balance);

        let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect_err("an input that nets below the withdrawal floor cannot fund a withdrawal");
        assert!(
            matches!(err, PlatformWalletError::AddressOperation(_)),
            "can't-fund must be a typed error the FFI maps to can_withdraw = false"
        );
    }

    /// More than `max_address_inputs` funded (≥ min_input) addresses must NOT
    /// preflight as withdrawable: DPP's v0 validator rejects the whole
    /// transition with `TransitionOverMaxInputsError` once `inputs.len()`
    /// exceeds the cap. The auto path uses one input per selected address, so
    /// the planner must surface this as a typed "can't fund — too many inputs"
    /// error (mapped to `can_withdraw = false` by the FFI) rather than shipping
    /// a guaranteed-rejected transition. We size each input well above
    /// `min_input_amount + fee` so neither the per-input headroom nor the
    /// aggregate gates fire — isolating the input-count cap as the only failure.
    /// From protocol version 14 the Core fee comes out of the withdrawn amount, so a net that
    /// clears the bare `min_withdrawal_amount` but not the fee-inclusive floor is rejected
    /// on-chain; the planner must refuse it too, while v13 still accepts it.
    #[test]
    fn plan_net_at_the_bare_minimum_cant_fund_from_v14() {
        let v13 = PlatformVersion::get(13).expect("protocol version 13");
        let v14 = PlatformVersion::get(14).expect("protocol version 14");
        let bare_minimum = v14.system_limits.min_withdrawal_amount;
        assert!(
            min_withdrawal_amount_for(1, v14) > bare_minimum
                && min_withdrawal_amount_for(1, v13) == bare_minimum,
            "test setup: only v14 adds the Core fee to the floor"
        );

        let inputs = |pv: &PlatformVersion| {
            let mut inputs = BTreeMap::new();
            inputs.insert(addr(4), estimated_fee(1, pv) + bare_minimum);
            inputs
        };

        let plan = reserve_withdrawal_fee_on_largest_input(inputs(v13), &BTreeMap::new(), 1, v13)
            .expect("v13 floors at the bare minimum");
        assert_eq!(plan.net_withdrawable, bare_minimum);

        let err = reserve_withdrawal_fee_on_largest_input(inputs(v14), &BTreeMap::new(), 1, v14)
            .expect_err("v14 floors at the minimum plus the Core fee");
        assert!(matches!(err, PlatformWalletError::AddressOperation(_)));

        let mut funded = BTreeMap::new();
        funded.insert(
            addr(4),
            estimated_fee(1, v14) + min_withdrawal_amount_for(1, v14),
        );
        let plan = reserve_withdrawal_fee_on_largest_input(funded, &BTreeMap::new(), 1, v14)
            .expect("a net at the fee-inclusive floor funds a v14 withdrawal");
        assert_eq!(plan.net_withdrawable, min_withdrawal_amount_for(1, v14));
    }

    /// A zero rate is never valid on-chain; the planner floors it at the minimum rate so a
    /// binding that defaults to zero cannot plan below any usable withdrawal's floor.
    #[test]
    fn zero_rate_floors_like_the_minimum_rate() {
        let v14 = PlatformVersion::get(14).expect("protocol version 14");
        assert_eq!(
            min_withdrawal_amount_for(0, v14),
            min_withdrawal_amount_for(MIN_CORE_FEE_PER_BYTE, v14)
        );
        assert!(min_withdrawal_amount_for(0, v14) > v14.system_limits.min_withdrawal_amount);
    }

    /// 0 means the default rate, as in rs-sdk-ffi: `withdraw` and the planner
    /// both resolve it, so a preflight and a withdrawal at 0 agree on 144.
    #[test]
    fn should_pay_the_default_core_fee_rate_for_a_rate_of_zero() {
        assert_eq!(
            core_fee_per_byte_or_default(0),
            DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE
        );
        assert_eq!(core_fee_per_byte_or_default(1), 1);
        assert_eq!(core_fee_per_byte_or_default(4), 4);
    }

    #[test]
    fn plan_more_than_max_inputs_cant_fund() {
        let pv = PlatformVersion::latest();
        let max_inputs = pv.dpp.state_transitions.max_address_inputs as usize;
        // One input per address, one more than the cap. Each input is large
        // enough that the only thing wrong is the count.
        let per_input = dpp::dash_to_credits!(1.0);

        let mut inputs = BTreeMap::new();
        for i in 0..=max_inputs {
            // Distinct addresses via the leading two bytes; max_inputs is 16 on
            // the real versions, so a u8 first byte is plenty.
            let mut bytes = [0u8; 20];
            bytes[0] = i as u8;
            inputs.insert(PlatformAddress::P2pkh(bytes), per_input);
        }
        assert_eq!(
            inputs.len(),
            max_inputs + 1,
            "test setup: must hold one more input than the cap"
        );

        let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect_err("more than max_address_inputs funded inputs cannot withdraw at once");
        match err {
            PlatformWalletError::AddressOperation(msg) => assert!(
                msg.contains("at most") && msg.contains("inputs"),
                "expected a too-many-inputs message, got: {msg}"
            ),
            other => panic!("expected AddressOperation too-many-inputs, got {other:?}"),
        }
    }

    /// A withdrawal whose net (aggregate − fee) exceeds the most a withdrawal
    /// may reserve (`max_withdrawal_amount_with_core_fee`) must NOT preflight
    /// as withdrawable: DPP's v0 validator rejects the transition with the
    /// `WithdrawalBelowMinAmountError` range error once the amount is above it.
    /// A single input keeps the input-count gate trivially satisfied, isolating
    /// the max-amount check. A net exactly at the maximum is plannable.
    #[test]
    fn plan_aggregate_above_max_withdrawal_cant_fund() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(1, pv);
        let max_withdrawal =
            max_withdrawal_amount_with_core_fee(1, pv).expect("expected the maximum");
        assert!(max_withdrawal > pv.system_limits.max_withdrawal_amount);

        let mut at_the_maximum = BTreeMap::new();
        at_the_maximum.insert(addr(7), fee + max_withdrawal);
        reserve_withdrawal_fee_on_largest_input(at_the_maximum, &BTreeMap::new(), 1, pv)
            .expect("a net at the maximum withdrawal is withdrawable");

        // Net = balance − fee = max_withdrawal + 1, i.e. one credit over the
        // maximum while a single input keeps the count gate satisfied.
        let balance = fee + max_withdrawal + 1;

        let mut inputs = BTreeMap::new();
        inputs.insert(addr(7), balance);

        let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
            .expect_err("a net above the maximum withdrawal cannot be withdrawn in one go");
        match err {
            PlatformWalletError::AddressOperation(msg) => assert!(
                msg.contains("exceeds the maximum"),
                "expected an exceeds-maximum message, got: {msg}"
            ),
            other => panic!("expected AddressOperation exceeds-maximum, got {other:?}"),
        }
    }

    /// AUTO selection must drop sub-`min_input_amount` dust: the chain rejects
    /// the whole transition if any input is below the per-input minimum, so a
    /// single dust address must NOT sink an otherwise-fundable withdrawal. The
    /// fundable peers are selected at full balance; the dust address is
    /// excluded. (Withdrawal therefore takes the full *withdrawable* balance,
    /// not literally every credit.)
    #[test]
    fn select_withdrawable_inputs_excludes_dust_keeps_fundable() {
        let pv = PlatformVersion::latest();
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        let dust = min_input - 1; // below the per-input minimum
        let fundable_a = min_input; // exactly at the minimum is withdrawable
        let fundable_b = dpp::dash_to_credits!(1.0);

        let funded = vec![
            (addr(1), dust),
            (addr(5), fundable_a),
            (addr(9), fundable_b),
        ];

        let selected =
            select_withdrawable_inputs(funded, pv).expect("fundable peers exist beside the dust");

        assert_eq!(
            selected.get(&addr(1)).copied(),
            None,
            "the sub-minimum dust address is excluded"
        );
        assert_eq!(selected.get(&addr(5)).copied(), Some(fundable_a));
        assert_eq!(selected.get(&addr(9)).copied(), Some(fundable_b));
        assert_eq!(selected.len(), 2, "only the two fundable inputs survive");
    }

    /// An account whose every funded address is dust returns the typed
    /// `OnlyDustInputs` error (mirroring the transfer path), carrying the
    /// dust count/aggregate and the active `min_input_amount` so the UI can
    /// tell the user to consolidate funds — never a guaranteed-rejected
    /// transition.
    #[test]
    fn select_withdrawable_inputs_only_dust_errors_typed() {
        let pv = PlatformVersion::latest();
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        let dust_a = min_input - 1;
        let dust_b = min_input / 2;
        let funded = vec![(addr(1), dust_a), (addr(9), dust_b)];

        let err = select_withdrawable_inputs(funded, pv)
            .expect_err("an all-dust account cannot withdraw");
        match err {
            PlatformWalletError::OnlyDustInputs {
                sub_min_count,
                sub_min_aggregate,
                min_input_amount,
            } => {
                assert_eq!(sub_min_count, 2);
                assert_eq!(sub_min_aggregate, dust_a + dust_b);
                assert_eq!(min_input_amount, min_input);
            }
            other => panic!("expected OnlyDustInputs, got {other:?}"),
        }
    }

    /// No funds at all (every balance is zero) is distinct from the dust case:
    /// it falls through to the generic `AddressOperation` error rather than
    /// `OnlyDustInputs`.
    #[test]
    fn select_withdrawable_inputs_no_funds_errors_generic() {
        let pv = PlatformVersion::latest();
        let funded = vec![(addr(1), 0u64), (addr(9), 0u64)];

        let err = select_withdrawable_inputs(funded, pv)
            .expect_err("a zero-balance account cannot withdraw");
        assert!(
            matches!(err, PlatformWalletError::AddressOperation(_)),
            "no-funds case is the generic error, not OnlyDustInputs"
        );
    }

    // ---- ADDR-04 spendability regression ------------------------------------
    //
    // The withdrawal that fails at spend time does so because an input's
    // planned withdraw amount exceeds the address's on-chain balance, so the
    // spend path's `ensure_address_balance(on_chain, requested)` throws
    // `AddressNotEnoughFundsError`. The planner math itself never over-
    // requests: a non-fee-source input is planned at exactly its balance and
    // the fee-source input at `balance − fee`. These tests pin that invariant
    // — "every per-input requested amount ≤ that input's balance" — so a
    // future change to `reserve_withdrawal_fee_on_largest_input` can't
    // reintroduce an over-request. A stale/doubled cached balance would be a
    // WRONG INPUT to this function; `plan_withdrawal` sources balances from
    // the same on-chain `AddressInfo::fetch_many` proof the spend re-checks,
    // so the values fed here are the authoritative ones.

    /// Assert the plan is spendable: for every input, the planned withdraw
    /// amount is ≤ the balance that input was selected with. `balances` maps
    /// each address to the full balance passed into
    /// `reserve_withdrawal_fee_on_largest_input`.
    fn assert_plan_spendable(plan: &WithdrawalPlan, balances: &BTreeMap<PlatformAddress, Credits>) {
        for (addr, &requested) in plan.inputs.iter() {
            let balance = balances
                .get(addr)
                .copied()
                .expect("every planned input was among the selected balances");
            assert!(
                requested <= balance,
                "planned withdraw amount {requested} for {addr} exceeds its balance \
                 {balance} — the spend path would reject this with \
                 AddressNotEnoughFundsError",
            );
        }
    }

    /// Mandated multi-input plan test: one input sits at *exactly*
    /// `min_input_amount` (the smallest a withdrawable input can be) alongside
    /// a comfortably larger fee-source input. The plan must:
    ///   * withdraw the exactly-minimum input at its FULL balance (never
    ///     doubled, never more than it holds),
    ///   * reserve the fee on the larger input (`balance − fee`),
    ///   * be spendable: every per-input requested amount ≤ that input's
    ///     balance.
    #[test]
    fn plan_min_input_amount_input_is_spendable_at_full_balance() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(2, pv);
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        // The exactly-minimum input, and a larger fee-source input that can
        // absorb the fee while clearing every minimum.
        let min_amount = min_input;
        let large = fee + dpp::dash_to_credits!(1.0);

        let mut balances = BTreeMap::new();
        balances.insert(addr(1), min_amount); // lex-smallest, exactly the minimum
        balances.insert(addr(9), large); // larger → fee source

        let plan =
            reserve_withdrawal_fee_on_largest_input(balances.clone(), &BTreeMap::new(), 1, pv)
                .expect("an exactly-minimum input beside a fundable fee source must plan");

        // The exactly-minimum input is withdrawn at its FULL balance — not
        // reduced (it isn't the fee source) and never doubled.
        assert_eq!(
            plan.inputs.get(&addr(1)).copied(),
            Some(min_amount),
            "the exactly-min_input_amount input is planned at its full balance"
        );
        // The fee is reserved on the larger input.
        assert_eq!(
            plan.inputs.get(&addr(9)).copied(),
            Some(large - fee),
            "the fee is reserved on the larger fee-source input"
        );
        assert_eq!(
            plan.fee_strategy,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(1)],
            "the emitted DeductFromInput index points at the larger input (BTreeMap index 1)"
        );
        assert_eq!(plan.estimated_fee, fee);
        assert_eq!(plan.net_withdrawable, min_amount + large - fee);

        // Core spendability invariant: nothing is requested beyond balance.
        assert_plan_spendable(&plan, &balances);
    }

    /// ADDR-04 shape regression: the recipient of a prior small transfer holds
    /// exactly 100_000_000 credits and is a NON-fee-source input beside the
    /// large origin address that pays the fee. The recipient input must be
    /// planned at exactly 100_000_000 — the bug reserved a *doubled*
    /// 200_000_000 (its balance had been cached at 2× reality), which the
    /// spend path rejected because on-chain it only held 100_000_000. With the
    /// correct balance fed in, the plan requests exactly the balance and is
    /// spendable.
    #[test]
    fn plan_does_not_over_request_small_recipient_input() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(2, pv);

        // Addr#1: the ADDR-02 transfer recipient, 0.001 DASH.
        let recipient_balance: Credits = 100_000_000;
        // Addr#0: the topped-up origin, comfortably the largest → fee source.
        let origin_balance = fee + dpp::dash_to_credits!(0.0488);

        let mut balances = BTreeMap::new();
        balances.insert(addr(1), recipient_balance);
        balances.insert(addr(9), origin_balance);

        let plan =
            reserve_withdrawal_fee_on_largest_input(balances.clone(), &BTreeMap::new(), 1, pv)
                .expect("both inputs clear the minimums and the origin absorbs the fee");

        assert_eq!(
            plan.inputs.get(&addr(1)).copied(),
            Some(recipient_balance),
            "the recipient input is planned at its true balance, never doubled"
        );
        assert_ne!(
            plan.inputs.get(&addr(1)).copied(),
            Some(recipient_balance * 2),
            "the recipient input must NOT be planned at 2x its balance (ADDR-04)"
        );
        assert_eq!(
            plan.inputs.get(&addr(9)).copied(),
            Some(origin_balance - fee),
            "the origin (fee source) keeps fee headroom"
        );

        // Every input is spendable against its balance — the exact property
        // the spend path's `ensure_address_balance` enforces.
        assert_plan_spendable(&plan, &balances);
    }

    /// Generalised spendability: across a mix of input sizes, EVERY planned
    /// per-input amount stays ≤ that input's balance, and only the fee-source
    /// input is reduced (by exactly the fee). This is the invariant that keeps
    /// the preflight/plan from ever approving what the spend rejects, provided
    /// the balances fed in are the on-chain truth (which `plan_withdrawal` now
    /// guarantees by fetching them).
    #[test]
    fn plan_every_input_is_spendable_and_only_fee_source_is_reduced() {
        let pv = PlatformVersion::latest();
        let fee = estimated_fee(4, pv);

        let mut balances = BTreeMap::new();
        balances.insert(addr(1), dpp::dash_to_credits!(0.01));
        balances.insert(addr(4), dpp::dash_to_credits!(0.05));
        balances.insert(addr(7), dpp::dash_to_credits!(5.0)); // largest → fee source
        balances.insert(addr(9), dpp::dash_to_credits!(0.02));

        let plan =
            reserve_withdrawal_fee_on_largest_input(balances.clone(), &BTreeMap::new(), 1, pv)
                .expect("a spread of fundable inputs must plan");

        assert_plan_spendable(&plan, &balances);

        // The fee source (addr(7), the largest) is the only reduced input.
        let fee_source = addr(7);
        for (addr, &requested) in plan.inputs.iter() {
            let balance = balances[addr];
            if *addr == fee_source {
                assert_eq!(
                    requested,
                    balance - fee,
                    "the fee source is reduced by exactly the fee"
                );
            } else {
                assert_eq!(
                    requested, balance,
                    "a non-fee-source input is withdrawn at its full balance"
                );
            }
        }
    }
}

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
mod plan_withdrawal_seam_tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use dpp::address_funds::PlatformAddress;
    use dpp::version::PlatformVersion;
    use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
    use key_wallet::managed_account::address_pool::{
        AddressInfo as PoolAddressInfo, AddressPool, AddressPoolType,
    };
    use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::{Network, PlatformP2PKHAddress};
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    use crate::test_support::platform_address_wallet_in;

    /// A deterministic testnet P2PKH address for a known 20-byte hash.
    fn address_for(byte: u8) -> dashcore::Address {
        PlatformP2PKHAddress::new([byte; 20]).to_address(Network::Testnet)
    }

    /// The `PlatformAddress::P2pkh` a given hash byte maps to (what
    /// `plan_withdrawal` derives from a pool entry, and the mock query key).
    fn platform_addr(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    /// Build a `PoolAddressInfo` for a known testnet P2PKH address at `index`,
    /// via the public script-pubkey constructor (no private key needed).
    fn pool_entry(byte: u8, index: u32) -> PoolAddressInfo {
        let address = address_for(byte);
        let base_path = DerivationPath::from(vec![
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        PoolAddressInfo::new_from_script_pubkey_p2pkh(
            address.script_pubkey(),
            index,
            base_path,
            Network::Testnet,
        )
        .expect("known testnet P2PKH script")
    }

    /// The DOUBLED cache case: the recipient address's cached
    /// `address_credit_balance` is 200M (2× reality — the ADDR-04 bug), but the
    /// chain (via mocked `fetch_many`) reports its true 100M. `plan_withdrawal`
    /// must size that input at the on-chain 100M, so the plan is spendable and
    /// the spend path's `ensure_address_balance` would accept it — the cache's
    /// doubled value must NOT leak into the plan.
    #[tokio::test]
    async fn plan_withdrawal_sizes_inputs_from_chain_not_doubled_cache() {
        use dash_sdk::query_types::{AddressInfo, AddressInfos};

        const ACCOUNT: u32 = 0;

        // Addr#0 = the ADDR-02 recipient; Addr#1 = the large fee-source origin.
        let recipient_byte = 0x11u8;
        let origin_byte = 0x22u8;
        let recipient_on_chain: u64 = 100_000_000;
        let recipient_cached_doubled: u64 = 200_000_000; // the bug's 2x cache
        let origin_balance: u64 = dpp::dash_to_credits!(0.05);

        // --- Mock SDK: fetch_many returns the TRUE on-chain balances. The
        // query key is the exact BTreeSet plan_withdrawal builds from the pool.
        let mut sdk = dash_sdk::Sdk::new_mock();
        let query: BTreeSet<PlatformAddress> =
            [platform_addr(recipient_byte), platform_addr(origin_byte)]
                .into_iter()
                .collect();
        let response: AddressInfos = [
            (
                platform_addr(recipient_byte),
                Some(AddressInfo {
                    address: platform_addr(recipient_byte),
                    nonce: 1,
                    balance: recipient_on_chain,
                }),
            ),
            (
                platform_addr(origin_byte),
                Some(AddressInfo {
                    address: platform_addr(origin_byte),
                    nonce: 1,
                    balance: origin_balance,
                }),
            ),
        ]
        .into_iter()
        .collect();
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                query,
                Some(response),
            )
            .await
            .expect("set fetch_many expectation");
        let sdk = Arc::new(sdk);

        // --- Wallet manager with a platform account whose pool holds the two
        // known addresses, and whose CACHE is seeded with the DOUBLED recipient
        // balance (the stale/wrong value the planner must ignore).
        let mut wm = WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(
            Network::Testnet,
        );
        let wallet_id = wm
            .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
            .expect("create wallet");
        {
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            let base_path = DerivationPath::from(vec![
                ChildNumber::Hardened(ChildIndex::new_const(9)),
                ChildNumber::Hardened(ChildIndex::new_const(1)),
                ChildNumber::Hardened(ChildIndex::new_const(17)),
                ChildNumber::Hardened(ChildIndex::ZERO),
                ChildNumber::Hardened(ChildIndex::ZERO),
            ]);
            let mut pool = AddressPool::new_without_generation(
                base_path,
                AddressPoolType::Absent,
                20,
                Network::Testnet,
            );
            pool.insert(pool_entry(recipient_byte, 0))
                .expect("store recipient row");
            pool.insert(pool_entry(origin_byte, 1))
                .expect("store origin row");

            let mut platform_account = ManagedPlatformAccount::new(
                ChildIndex::new_const(ACCOUNT),
                ChildIndex::ZERO,
                pool,
                false,
            );
            // Seed the cache to DISAGREE with the chain: recipient doubled.
            platform_account.set_address_credit_balance(
                PlatformP2PKHAddress::new([recipient_byte; 20]),
                recipient_cached_doubled,
                None,
            );
            platform_account.set_address_credit_balance(
                PlatformP2PKHAddress::new([origin_byte; 20]),
                origin_balance,
                None,
            );
            info.core_wallet
                .accounts
                .insert_platform_account(platform_account);
        }

        // Sanity: the cache really holds the doubled value the planner must
        // ignore.
        {
            let account = wm
                .get_wallet_info(&wallet_id)
                .expect("wallet info")
                .core_wallet
                .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
                .expect("platform account");
            assert_eq!(
                account.address_credit_balance(&PlatformP2PKHAddress::new([recipient_byte; 20])),
                recipient_cached_doubled,
                "test setup: the cache must hold the doubled recipient balance"
            );
        }

        let wallet_manager = Arc::new(RwLock::new(wm));
        let wallet = platform_address_wallet_in(sdk, wallet_manager, wallet_id);

        // --- Plan against a fixed version, then assert the recipient input is
        // sized from the CHAIN (100M), not the doubled cache (200M).
        let pv = PlatformVersion::latest();
        let plan = wallet
            .plan_withdrawal_from_p2pkh(ACCOUNT, None, 1, Some(pv))
            .await
            .expect("plan must succeed against the on-chain balances");

        assert_eq!(
            plan.inputs.get(&platform_addr(recipient_byte)).copied(),
            Some(recipient_on_chain),
            "the recipient input must be sized from the on-chain balance (100M), \
             NOT the doubled cache (200M)"
        );
        assert_ne!(
            plan.inputs.get(&platform_addr(recipient_byte)).copied(),
            Some(recipient_cached_doubled),
            "the doubled cached balance must never leak into the plan (ADDR-04)"
        );

        // The origin is the fee source (largest), so it is planned at
        // balance − fee; it must still be ≤ its on-chain balance.
        let origin_planned = plan
            .inputs
            .get(&platform_addr(origin_byte))
            .copied()
            .expect("origin input present");
        assert!(
            origin_planned <= origin_balance,
            "the fee-source input must not exceed its on-chain balance"
        );
        assert_eq!(
            origin_planned,
            origin_balance - plan.estimated_fee,
            "the fee source keeps exactly the estimated-fee headroom"
        );
    }

    /// Post-relaunch hydration bug: right after a fresh app relaunch the
    /// derived pool (`addresses.addresses`) is EMPTY until a platform sync
    /// repopulates it, but `initialize_from_persisted` has already hydrated
    /// the `address_balances` map from the persisted `platform_addresses`
    /// rows via `set_address_credit_balance(.., None)` — which writes the
    /// balance map but never the pool. A candidate enumeration that read only
    /// the pool saw zero candidates and failed with "No funded addresses
    /// available" even though the balance (and the on-chain funds) were
    /// present. This pins the fix: the candidate SET is the UNION of the pool
    /// and the balance-map keys, so a withdraw works immediately after launch.
    /// (`auto_select_inputs` on the transfer path shares the identical union
    /// enumeration.)
    #[tokio::test]
    async fn plan_withdrawal_finds_candidates_from_balance_map_when_pool_empty() {
        use dash_sdk::query_types::{AddressInfo, AddressInfos};

        const ACCOUNT: u32 = 0;
        let funded_byte = 0x33u8;
        let funded_balance: u64 = dpp::dash_to_credits!(0.05);

        // --- Mock SDK: the candidate SET must be built from the hydrated
        // balance map alone (the pool is empty), so the fetch_many query key
        // is exactly the single funded address.
        let mut sdk = dash_sdk::Sdk::new_mock();
        let query: BTreeSet<PlatformAddress> = [platform_addr(funded_byte)].into_iter().collect();
        let response: AddressInfos = [(
            platform_addr(funded_byte),
            Some(AddressInfo {
                address: platform_addr(funded_byte),
                nonce: 1,
                balance: funded_balance,
            }),
        )]
        .into_iter()
        .collect();
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                query,
                Some(response),
            )
            .await
            .expect("set fetch_many expectation");
        let sdk = Arc::new(sdk);

        // --- Wallet manager with a platform account whose derived pool is
        // EMPTY (the post-relaunch state) but whose `address_balances` map is
        // hydrated exactly the way `initialize_from_persisted` leaves it.
        let mut wm = WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(
            Network::Testnet,
        );
        let wallet_id = wm
            .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
            .expect("create wallet");
        {
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            let base_path = DerivationPath::from(vec![
                ChildNumber::Hardened(ChildIndex::new_const(9)),
                ChildNumber::Hardened(ChildIndex::new_const(1)),
                ChildNumber::Hardened(ChildIndex::new_const(17)),
                ChildNumber::Hardened(ChildIndex::ZERO),
                ChildNumber::Hardened(ChildIndex::ZERO),
            ]);
            // Empty pool: no `pool.addresses.insert(..)` — the derived pool
            // has not been repopulated by a sync yet.
            let pool = AddressPool::new_without_generation(
                base_path,
                AddressPoolType::Absent,
                20,
                Network::Testnet,
            );
            let mut platform_account = ManagedPlatformAccount::new(
                ChildIndex::new_const(ACCOUNT),
                ChildIndex::ZERO,
                pool,
                false,
            );
            // Hydrate ONLY the balance map (key_source None ⇒ pool untouched),
            // mirroring `initialize_from_persisted`.
            platform_account.set_address_credit_balance(
                PlatformP2PKHAddress::new([funded_byte; 20]),
                funded_balance,
                None,
            );
            info.core_wallet
                .accounts
                .insert_platform_account(platform_account);
        }

        // Sanity: the derived pool really is empty — the bug's precondition.
        {
            let account = wm
                .get_wallet_info(&wallet_id)
                .expect("wallet info")
                .core_wallet
                .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
                .expect("platform account");
            assert!(
                account.addresses.addresses().is_empty(),
                "test setup: the derived pool must be empty (post-relaunch state)"
            );
        }

        let wallet_manager = Arc::new(RwLock::new(wm));
        let wallet = platform_address_wallet_in(sdk, wallet_manager, wallet_id);

        let pv = PlatformVersion::latest();
        let plan = wallet
            .plan_withdrawal_from_p2pkh(ACCOUNT, None, 1, Some(pv))
            .await
            .expect("plan must succeed from the hydrated balance map even with an empty pool");

        // The funded address — discoverable ONLY via the balance-map union —
        // is the sole input, and as the only (largest) input it is the fee
        // source, planned at balance − fee.
        let planned = plan
            .inputs
            .get(&platform_addr(funded_byte))
            .copied()
            .expect("the balance-map-only address must be selected as an input");
        assert_eq!(
            planned,
            funded_balance - plan.estimated_fee,
            "the sole input is the fee source, planned at balance − estimated fee"
        );
    }

    #[derive(Debug)]
    struct UnusedAddressSigner;

    #[async_trait::async_trait]
    impl dpp::identity::signer::Signer<PlatformAddress> for UnusedAddressSigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            unreachable!("a withdrawal whose planning read failed must not sign")
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
            unreachable!("a withdrawal whose planning read failed must not sign")
        }

        fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
            false
        }
    }

    /// The balance read a withdrawal of a wallet-chosen input set plans from
    /// fails before anything is signed or broadcast, so the withdrawal ends
    /// `NotSent`; an unwrapped SDK error would read as possibly sent.
    #[tokio::test]
    async fn withdraw_with_a_failed_planning_read_is_not_sent() {
        use super::{AddressFundsFeeStrategy, CoreScript, InputSelection, PlatformWalletError};
        use crate::error::PaymentDelivery;

        const ACCOUNT: u32 = 0;
        let funded_byte = 0x44u8;

        // No `fetch_many` expectation: the planner's balance read fails.
        let sdk = Arc::new(dash_sdk::Sdk::new_mock());

        let mut wm = WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(
            Network::Testnet,
        );
        let wallet_id = wm
            .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
            .expect("create wallet");
        {
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            let base_path = DerivationPath::from(vec![
                ChildNumber::Hardened(ChildIndex::new_const(9)),
                ChildNumber::Hardened(ChildIndex::new_const(1)),
                ChildNumber::Hardened(ChildIndex::new_const(17)),
                ChildNumber::Hardened(ChildIndex::ZERO),
                ChildNumber::Hardened(ChildIndex::ZERO),
            ]);
            let mut pool = AddressPool::new_without_generation(
                base_path,
                AddressPoolType::Absent,
                20,
                Network::Testnet,
            );
            pool.insert(pool_entry(funded_byte, 0))
                .expect("store funded row");
            let mut platform_account = ManagedPlatformAccount::new(
                ChildIndex::new_const(ACCOUNT),
                ChildIndex::ZERO,
                pool,
                false,
            );
            platform_account.set_address_credit_balance(
                PlatformP2PKHAddress::new([funded_byte; 20]),
                dpp::dash_to_credits!(0.05),
                None,
            );
            info.core_wallet
                .accounts
                .insert_platform_account(platform_account);
        }
        let wallet = platform_address_wallet_in(sdk, Arc::new(RwLock::new(wm)), wallet_id);

        let error = wallet
            .withdraw(
                ACCOUNT,
                InputSelection::AutoForAmount(dpp::dash_to_credits!(0.01)),
                CoreScript::new_p2pkh([0x55; 20]),
                1,
                AddressFundsFeeStrategy::default(),
                Some(PlatformVersion::latest()),
                &UnusedAddressSigner,
            )
            .await
            .expect_err("the planning read has no answer");

        match &error {
            PlatformWalletError::RefusedBeforeDispatch { source } => assert!(
                matches!(**source, PlatformWalletError::Sdk(_)),
                "the refusal keeps the SDK's read error, got {source:?}"
            ),
            other => panic!("expected a refusal before dispatch, got {other:?}"),
        }
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }

    /// Records the bytes it is asked to sign, then refuses to sign.
    #[derive(Debug, Default)]
    struct RefusingAddressSigner {
        asked: std::sync::Mutex<Vec<Vec<u8>>>,
    }

    impl RefusingAddressSigner {
        fn refuse(&self, data: &[u8]) -> dpp::ProtocolError {
            self.asked.lock().expect("signer log").push(data.to_vec());
            dpp::ProtocolError::Generic("test signer refuses".to_string())
        }

        fn asked(&self) -> Vec<Vec<u8>> {
            self.asked.lock().expect("signer log").clone()
        }
    }

    #[async_trait::async_trait]
    impl dpp::identity::signer::Signer<PlatformAddress> for RefusingAddressSigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            data: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            Err(self.refuse(data))
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            data: &[u8],
        ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
            Err(self.refuse(data))
        }

        fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
            true
        }
    }

    /// After planning, a withdrawal of a wallet-chosen input set goes
    /// straight to signing, one past the nonce the planning read returned.
    /// Only that read is answered here: any other read fails, as a timeout
    /// would, and such a failure could only be classed as possibly sent.
    #[tokio::test]
    async fn withdraw_signs_with_the_planning_read_and_reads_nothing_else() {
        use dash_sdk::query_types::{AddressInfo, AddressInfos};

        use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
        use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
        use dpp::withdrawal::Pooling;

        use super::{AddressFundsFeeStrategy, CoreScript, InputSelection};

        const ACCOUNT: u32 = 0;
        let funded_byte = 0x66u8;
        let dust_byte = 0x77u8;
        let funded_balance: u64 = dpp::dash_to_credits!(0.05);

        // The planning read covers both candidates; a read of the selected
        // input alone has no answer.
        let mut sdk = dash_sdk::Sdk::new_mock();
        let query: BTreeSet<PlatformAddress> =
            [platform_addr(funded_byte), platform_addr(dust_byte)]
                .into_iter()
                .collect();
        let response: AddressInfos = [
            (
                platform_addr(funded_byte),
                Some(AddressInfo {
                    address: platform_addr(funded_byte),
                    nonce: 7,
                    balance: funded_balance,
                }),
            ),
            (
                platform_addr(dust_byte),
                Some(AddressInfo {
                    address: platform_addr(dust_byte),
                    nonce: 1,
                    balance: 1,
                }),
            ),
        ]
        .into_iter()
        .collect();
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                query,
                Some(response),
            )
            .await
            .expect("set fetch_many expectation");
        let sdk = Arc::new(sdk);

        let mut wm = WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(
            Network::Testnet,
        );
        let wallet_id = wm
            .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
            .expect("create wallet");
        {
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            let base_path = DerivationPath::from(vec![
                ChildNumber::Hardened(ChildIndex::new_const(9)),
                ChildNumber::Hardened(ChildIndex::new_const(1)),
                ChildNumber::Hardened(ChildIndex::new_const(17)),
                ChildNumber::Hardened(ChildIndex::ZERO),
                ChildNumber::Hardened(ChildIndex::ZERO),
            ]);
            let mut pool = AddressPool::new_without_generation(
                base_path,
                AddressPoolType::Absent,
                20,
                Network::Testnet,
            );
            pool.insert(pool_entry(funded_byte, 0))
                .expect("store funded row");
            pool.insert(pool_entry(dust_byte, 1))
                .expect("store dust row");
            let mut platform_account = ManagedPlatformAccount::new(
                ChildIndex::new_const(ACCOUNT),
                ChildIndex::ZERO,
                pool,
                false,
            );
            platform_account.set_address_credit_balance(
                PlatformP2PKHAddress::new([funded_byte; 20]),
                funded_balance,
                None,
            );
            platform_account.set_address_credit_balance(
                PlatformP2PKHAddress::new([dust_byte; 20]),
                1,
                None,
            );
            info.core_wallet
                .accounts
                .insert_platform_account(platform_account);
        }
        let wallet = platform_address_wallet_in(sdk, Arc::new(RwLock::new(wm)), wallet_id);

        let amount = dpp::dash_to_credits!(0.01);
        let output_script = CoreScript::new_p2pkh([0x55; 20]);
        let pv = PlatformVersion::latest();
        let signer = RefusingAddressSigner::default();
        let error = wallet
            .withdraw(
                ACCOUNT,
                InputSelection::AutoForAmount(amount),
                output_script.clone(),
                1,
                AddressFundsFeeStrategy::default(),
                Some(pv),
                &signer,
            )
            .await
            .expect_err("the signer refuses");
        assert!(
            !signer.asked().is_empty(),
            "the withdrawal must reach signing without another read, got {error:?}"
        );

        // What the signer is asked to sign for the planned inputs at `nonce`.
        let plan = wallet
            .plan_withdrawal(ACCOUNT, Some(amount), 1, &signer, Some(pv))
            .await
            .expect("plan from the answered read");
        let signable_at = |nonce: u32| {
            let inputs = plan
                .inputs
                .iter()
                .map(|(address, credits)| (*address, (nonce, *credits)))
                .collect();
            let fee_strategy = plan.fee_strategy.clone();
            let output_script = output_script.clone();
            async move {
                let expected = RefusingAddressSigner::default();
                let _ = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
                    inputs,
                    None,
                    fee_strategy,
                    1,
                    Pooling::Never,
                    output_script,
                    &expected,
                    0,
                    pv,
                )
                .await;
                expected.asked()
            }
        };
        assert_ne!(signable_at(7).await, signable_at(8).await);
        assert_eq!(
            signer.asked(),
            signable_at(8).await,
            "signed one past the planning read's nonce 7"
        );
    }

    #[test]
    fn inputs_are_signed_one_past_the_planning_nonce() {
        use std::collections::BTreeMap;

        use super::inputs_with_next_nonce;

        let inputs = BTreeMap::from([(platform_addr(0x01), 5), (platform_addr(0x02), 9)]);
        let nonces = BTreeMap::from([(platform_addr(0x01), 3), (platform_addr(0x02), 0)]);
        assert_eq!(
            inputs_with_next_nonce(inputs, &nonces).expect("nonces left"),
            BTreeMap::from([(platform_addr(0x01), (4, 5)), (platform_addr(0x02), (1, 9))])
        );

        let exhausted = BTreeMap::from([(platform_addr(0x01), u32::MAX)]);
        let error = inputs_with_next_nonce(BTreeMap::from([(platform_addr(0x01), 5)]), &exhausted)
            .expect_err("no nonce left");
        assert_eq!(
            error.payment_delivery(),
            crate::error::PaymentDelivery::NotSent
        );
    }

    /// A wallet whose platform account holds one known address, and a mock SDK
    /// whose `fetch_many` reports `balance` for it: what the planner reads.
    async fn wallet_with_one_funded_address(
        byte: u8,
        balance: u64,
    ) -> crate::wallet::PlatformAddressWallet {
        use dash_sdk::query_types::{AddressInfo, AddressInfos};

        let mut sdk = dash_sdk::Sdk::new_mock();
        let query: BTreeSet<PlatformAddress> = [platform_addr(byte)].into_iter().collect();
        let response: AddressInfos = [(
            platform_addr(byte),
            Some(AddressInfo {
                address: platform_addr(byte),
                nonce: 1,
                balance,
            }),
        )]
        .into_iter()
        .collect();
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
                query,
                Some(response),
            )
            .await
            .expect("set fetch_many expectation");

        let mut wm = WalletManager::<crate::wallet::platform_wallet::PlatformWalletInfo>::new(
            Network::Testnet,
        );
        let wallet_id = wm
            .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
            .expect("create wallet");
        {
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            let base_path = DerivationPath::from(vec![
                ChildNumber::Hardened(ChildIndex::new_const(9)),
                ChildNumber::Hardened(ChildIndex::new_const(1)),
                ChildNumber::Hardened(ChildIndex::new_const(17)),
                ChildNumber::Hardened(ChildIndex::ZERO),
                ChildNumber::Hardened(ChildIndex::ZERO),
            ]);
            let mut pool = AddressPool::new_without_generation(
                base_path,
                AddressPoolType::Absent,
                20,
                Network::Testnet,
            );
            pool.insert(pool_entry(byte, 0)).expect("store the address");
            let platform_account =
                ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, pool, false);
            info.core_wallet
                .accounts
                .insert_platform_account(platform_account);
        }
        platform_address_wallet_in(Arc::new(sdk), Arc::new(RwLock::new(wm)), wallet_id)
    }

    /// The public amount preflight reads 0 as the default rate: 20,000,000
    /// credits clears the minimum at 1 duff/byte but not at 144, and a rate of
    /// 0 reports the same minimum as 144, through the planner `withdraw` runs.
    #[tokio::test]
    async fn should_preflight_a_rate_of_zero_at_the_default_rate() {
        use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
        use dpp::withdrawal::min_withdrawal_amount_with_core_fee;

        const AMOUNT: u64 = 20_000_000;
        let wallet = wallet_with_one_funded_address(0x33, 1_000_000_000).await;
        let default_minimum = min_withdrawal_amount_with_core_fee(
            DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
            wallet.sdk.version(),
        );
        assert!(
            AMOUNT < default_minimum,
            "test setup: below the default rate's minimum"
        );

        wallet
            .preflight_withdrawal_amount(0, AMOUNT, 1)
            .await
            .expect("20,000,000 credits clears the minimum at 1 duff/byte");

        for rate in [0, DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE] {
            let error = wallet
                .preflight_withdrawal_amount(0, AMOUNT, rate)
                .await
                .expect_err("20,000,000 credits is below the minimum at the default rate");
            assert!(
                matches!(
                    error,
                    crate::PlatformWalletError::WithdrawalAmountOutOfRange { min, .. }
                        if min == default_minimum
                ),
                "rate {rate}: {error:?}"
            );
        }
    }

    /// A signer that returns a placeholder P2PKH witness: enough for the SDK to
    /// build a transition and run its structure check, which is all these
    /// tests reach.
    #[derive(Debug)]
    struct PlaceholderSigner;

    #[async_trait::async_trait]
    impl dpp::identity::signer::Signer<PlatformAddress> for PlaceholderSigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            Ok(dpp::platform_value::BinaryData::new(vec![1; 65]))
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
            Ok(dpp::address_funds::AddressWitness::P2pkh {
                signature: dpp::platform_value::BinaryData::new(vec![1; 65]),
            })
        }

        fn can_sign_with(&self, key: &PlatformAddress) -> bool {
            key.is_p2pkh()
        }
    }

    /// Withdraws 100,000,000 credits from one address with a known nonce at
    /// `rate` and returns the failure: the mock SDK answers no broadcast, so a
    /// transition that passes the SDK's structure check fails there instead.
    async fn withdrawal_failure_at(rate: u32) -> String {
        use dpp::address_funds::AddressFundsFeeStrategyStep;
        use dpp::identity::core_script::CoreScript;

        let byte = 0x44;
        let wallet = wallet_with_one_funded_address(byte, 1_000_000_000).await;
        let inputs = [(platform_addr(byte), (1, 100_000_000))]
            .into_iter()
            .collect();
        let error = wallet
            .withdraw(
                0,
                super::InputSelection::ExplicitWithNonces(inputs),
                CoreScript::new_p2pkh([0x55; 20]),
                rate,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                None,
                &PlaceholderSigner,
            )
            .await
            .expect_err("the mock SDK answers no broadcast");
        format!("{error:?}")
    }

    /// `withdraw` itself reads 0 as the default rate before the SDK builds the
    /// transition: at 0 it broadcasts the same transition as at 144, while an
    /// unaccepted rate is refused by the structure check before it gets there.
    #[tokio::test]
    async fn should_submit_a_rate_of_zero_at_the_default_rate() {
        const CORE_FEE_ERROR: &str = "InvalidCreditWithdrawalTransitionCoreFeeError";
        // The mock SDK has no answer for a broadcast, so a transition that
        // passes every check before it fails here and nowhere else.
        const UNANSWERED_BROADCAST: &str = "BroadcastStateTransitionRequest";

        let unaccepted = withdrawal_failure_at(4).await;
        assert!(
            unaccepted.contains(CORE_FEE_ERROR),
            "4 duffs/byte is not a Fibonacci rate: {unaccepted}"
        );

        let at_default = withdrawal_failure_at(super::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE).await;
        assert!(
            at_default.contains(UNANSWERED_BROADCAST),
            "the default rate must pass the structure check and reach the broadcast: {at_default}"
        );
        // The fixture is deterministic, so the same rate builds the same
        // transition: rate 0 must broadcast exactly what the default does,
        // and rate 1, which also reaches the broadcast, something else.
        assert_eq!(
            withdrawal_failure_at(0).await,
            at_default,
            "rate 0 must be submitted at the default rate"
        );
        assert_ne!(
            withdrawal_failure_at(1).await,
            at_default,
            "the broadcast request must tell rates apart"
        );
    }
}

/// The planner for a withdrawal of a requested amount, on balances chosen by
/// hand. The on-chain balance read that feeds it is covered by
/// `plan_withdrawal_seam_tests`.
#[cfg(test)]
mod amount_plan_tests {
    use super::*;

    /// One Dash in credits.
    const DASH: Credits = 100_000_000_000;
    const CORE_FEE_PER_BYTE: u32 = 1;

    fn addr(first_byte: u8) -> PlatformAddress {
        let mut bytes = [0u8; 20];
        bytes[0] = first_byte;
        PlatformAddress::P2pkh(bytes)
    }

    fn fee_for(input_count: usize) -> Credits {
        AddressCreditWithdrawalTransition::estimate_min_fee(
            input_count,
            false,
            PlatformVersion::latest(),
        )
    }

    fn min_input_amount() -> Credits {
        PlatformVersion::latest()
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount
    }

    fn balances<const N: usize>(entries: [(u8, Credits); N]) -> BTreeMap<PlatformAddress, Credits> {
        entries
            .into_iter()
            .map(|(byte, balance)| (addr(byte), balance))
            .collect()
    }

    fn plan(
        balances: &BTreeMap<PlatformAddress, Credits>,
        amount: Credits,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        plan_withdrawal_of_amount(
            balances.clone(),
            &BTreeMap::new(),
            amount,
            CORE_FEE_PER_BYTE,
            PlatformVersion::latest(),
        )
    }

    /// What the chain requires of any plan: the inputs add up to the amount,
    /// each is at least the per-input minimum and at most the address holds,
    /// there are no more than the protocol allows, and the address the fee
    /// strategy points at keeps the fee.
    fn assert_plan_is_valid(
        plan: &WithdrawalPlan,
        balances: &BTreeMap<PlatformAddress, Credits>,
        amount: Credits,
    ) {
        let platform_version = PlatformVersion::latest();
        assert_eq!(plan.net_withdrawable, amount);
        assert_eq!(plan.inputs.values().sum::<Credits>(), amount);
        assert!(
            plan.inputs.len() <= platform_version.dpp.state_transitions.max_address_inputs as usize
        );
        assert_eq!(plan.estimated_fee, fee_for(plan.inputs.len()));
        for (address, planned) in &plan.inputs {
            assert!(*planned >= min_input_amount(), "{address} gives {planned}");
            assert!(*planned <= balances[address], "{address} gives {planned}");
        }
        let [AddressFundsFeeStrategyStep::DeductFromInput(index)] = plan.fee_strategy.as_slice()
        else {
            panic!(
                "expected one DeductFromInput step, got {:?}",
                plan.fee_strategy
            );
        };
        let (fee_source, planned) = plan
            .inputs
            .iter()
            .nth(*index as usize)
            .expect("the fee strategy points at a planned input");
        assert!(balances[fee_source] - planned >= plan.estimated_fee);
        assert_eq!(
            balances[fee_source],
            *balances.values().max().expect("balances are not empty"),
            "the fee comes from the largest address"
        );
    }

    #[test]
    fn should_draw_five_from_the_two_largest_of_four_three_and_one() {
        // The largest address sorts last, so the fee strategy has to find it.
        let balances = balances([(1, DASH), (2, 3 * DASH), (9, 4 * DASH)]);

        let plan = plan(&balances, 5 * DASH).expect("4 + 3 covers 5 and the fee");

        assert_eq!(
            plan.inputs,
            BTreeMap::from([(addr(2), 3 * DASH), (addr(9), 2 * DASH)])
        );
        assert_eq!(
            plan.fee_strategy,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(1)]
        );
        assert_plan_is_valid(&plan, &balances, 5 * DASH);
    }

    #[test]
    fn should_use_one_address_when_it_covers_the_amount() {
        let balances = balances([(1, 4 * DASH), (2, 3 * DASH), (3, DASH)]);

        let plan = plan(&balances, DASH).expect("the largest address covers 1");

        assert_eq!(plan.inputs, BTreeMap::from([(addr(1), DASH)]));
        assert_plan_is_valid(&plan, &balances, DASH);
    }

    #[test]
    fn should_plan_the_ceiling_like_a_withdrawal_of_everything() {
        let balances = balances([(1, 4 * DASH), (2, 3 * DASH), (3, DASH)]);
        let everything = reserve_withdrawal_fee_on_largest_input(
            balances.clone(),
            &BTreeMap::new(),
            CORE_FEE_PER_BYTE,
            PlatformVersion::latest(),
        )
        .expect("the account can withdraw everything");

        let plan = plan(&balances, everything.net_withdrawable).expect("the ceiling is reachable");

        assert_eq!(plan.inputs, everything.inputs);
        assert_eq!(plan.fee_strategy, everything.fee_strategy);
        assert_eq!(plan.estimated_fee, everything.estimated_fee);
        assert_eq!(plan.max_withdrawable, everything.net_withdrawable);
        assert_eq!(plan.min_withdrawable, everything.min_withdrawable);
    }

    #[test]
    fn should_refuse_an_amount_outside_the_range_with_both_bounds() {
        let balances = balances([(1, 4 * DASH), (2, 3 * DASH), (3, DASH)]);
        let min = min_withdrawal_amount_for(CORE_FEE_PER_BYTE, PlatformVersion::latest());
        let max = 8 * DASH - fee_for(3);

        for requested in [min - 1, max + 1] {
            let err = plan(&balances, requested).expect_err("the amount is out of range");
            assert!(
                matches!(
                    err,
                    PlatformWalletError::WithdrawalAmountOutOfRange { requested: r, min: lo, max: hi }
                        if r == requested && lo == min && hi == max
                ),
                "unexpected error for {requested}: {err:?}"
            );
        }
        assert_plan_is_valid(&plan(&balances, min).expect("the minimum"), &balances, min);
        assert_plan_is_valid(&plan(&balances, max).expect("the ceiling"), &balances, max);
    }

    #[test]
    fn should_keep_the_largest_input_at_the_minimum_when_the_rest_of_the_amount_is_smaller() {
        // Two equal addresses and an amount just over one of them: the rest of
        // the amount is half the per-input minimum, too small to be an input.
        let balances = balances([(1, DASH), (2, DASH)]);
        let amount = DASH + min_input_amount() / 2;

        let plan = plan(&balances, amount).expect("two addresses cover the amount");

        assert_eq!(
            plan.inputs,
            BTreeMap::from([
                (addr(1), min_input_amount()),
                (addr(2), DASH - min_input_amount() / 2),
            ])
        );
        assert_plan_is_valid(&plan, &balances, amount);
    }

    #[test]
    fn should_use_no_more_addresses_than_one_transition_may_spend() {
        let platform_version = PlatformVersion::latest();
        let max_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
        let balances: BTreeMap<PlatformAddress, Credits> = (0..max_inputs as u8 + 4)
            .map(|byte| (addr(byte), DASH))
            .collect();
        let max = max_inputs as Credits * DASH - fee_for(max_inputs);

        let plan_at_max = plan(&balances, max).expect("the largest addresses cover the ceiling");
        assert_eq!(plan_at_max.inputs.len(), max_inputs);
        assert_plan_is_valid(&plan_at_max, &balances, max);

        let err = plan(&balances, max + 1).expect_err("more would need another input");
        assert!(matches!(
            err,
            PlatformWalletError::WithdrawalAmountOutOfRange { max: hi, .. } if hi == max
        ));
    }

    #[test]
    fn should_leave_out_an_address_that_adds_more_fee_than_it_holds() {
        let small = min_input_amount();
        assert!(
            fee_for(2) - fee_for(1) > small,
            "the test needs an input to cost more than the per-input minimum"
        );
        let balances = balances([(1, 4 * DASH), (2, small)]);
        let max = 4 * DASH - fee_for(1);

        let plan = plan(&balances, max).expect("the large address alone reaches the ceiling");

        assert_eq!(plan.max_withdrawable, max);
        assert_eq!(plan.inputs.len(), 1);
        assert_plan_is_valid(&plan, &balances, max);
    }

    #[test]
    fn should_report_the_same_ceiling_for_the_full_balance_as_for_an_amount() {
        let small = min_input_amount();
        assert!(
            fee_for(2) - fee_for(1) > small,
            "the test needs an input to cost more than the per-input minimum"
        );
        let balances = balances([(1, 4 * DASH), (2, small)]);
        let ceiling = 4 * DASH - fee_for(1);

        let everything = reserve_withdrawal_fee_on_largest_input(
            balances.clone(),
            &BTreeMap::new(),
            CORE_FEE_PER_BYTE,
            PlatformVersion::latest(),
        )
        .expect("the account can withdraw everything");
        let amount = plan(&balances, ceiling).expect("the ceiling can be withdrawn");

        // Withdrawing everything spends both addresses and nets less than
        // the large one alone, but the ceiling it reports is the account's.
        assert_eq!(everything.inputs.len(), 2);
        assert_eq!(everything.net_withdrawable, 4 * DASH + small - fee_for(2));
        assert_eq!(everything.max_withdrawable, ceiling);
        assert_eq!(amount.max_withdrawable, ceiling);
    }

    #[test]
    fn should_say_the_largest_address_cannot_hold_the_fee() {
        // Together the two cover the fee, but neither can hold it back and
        // still give the per-input minimum.
        let each = fee_for(1) + min_input_amount() - 1;
        let balances = balances([(1, each), (2, each)]);

        let err = plan(&balances, min_input_amount()).expect_err("no address can hold the fee");

        assert!(
            matches!(&err, PlatformWalletError::AddressOperation(reason)
                if reason.starts_with("Cannot reserve the withdrawal fee")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn should_report_insufficient_balance_when_no_amount_can_be_withdrawn() {
        // The only address cannot hold the fee back and still give the minimum.
        let balances = balances([(1, min_input_amount() + fee_for(1) - 1)]);

        let err = plan(&balances, DASH).expect_err("nothing can be withdrawn");

        assert!(
            matches!(err, PlatformWalletError::AddressOperation(_)),
            "unexpected error: {err:?}"
        );
    }

    /// The ceiling is the most one withdrawal may reserve, which from protocol
    /// version 16 is the largest output plus the Core fee: the amount that
    /// pays out exactly the largest withdrawal has to be plannable.
    #[test]
    fn should_cap_the_ceiling_at_the_largest_withdrawal_the_protocol_allows() {
        let protocol_max = max_withdrawal_amount_for(CORE_FEE_PER_BYTE, PlatformVersion::latest())
            .expect("expected the maximum");
        assert!(
            protocol_max
                > PlatformVersion::latest()
                    .system_limits
                    .max_withdrawal_amount,
            "from protocol version 16 the Core fee comes on top of the largest output"
        );
        let balances = balances([(1, protocol_max + 10 * DASH)]);

        let plan = plan(&balances, protocol_max).expect("the protocol maximum is allowed");
        assert_eq!(plan.max_withdrawable, protocol_max);
        assert_plan_is_valid(&plan, &balances, protocol_max);

        let err = plan_withdrawal_of_amount(
            balances,
            &BTreeMap::new(),
            protocol_max + 1,
            CORE_FEE_PER_BYTE,
            PlatformVersion::latest(),
        )
        .expect_err("above the protocol maximum");
        assert!(matches!(
            err,
            PlatformWalletError::WithdrawalAmountOutOfRange { max: hi, .. } if hi == protocol_max
        ));
    }

    /// Withdrawing everything and withdrawing an amount report one ceiling
    /// where the account holds more than one withdrawal may reserve, and up
    /// to protocol version 15 that ceiling is `max_withdrawal_amount` itself.
    #[test]
    fn should_report_the_protocol_maximum_as_the_ceiling_on_both_paths() {
        let latest = PlatformVersion::latest();
        let v15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert_eq!(
            max_withdrawal_amount_for(CORE_FEE_PER_BYTE, v15).expect("expected the maximum"),
            v15.system_limits.max_withdrawal_amount
        );

        let protocol_max =
            max_withdrawal_amount_for(CORE_FEE_PER_BYTE, latest).expect("expected the maximum");
        // One address that nets the protocol maximum exactly.
        let fee = AddressCreditWithdrawalTransition::estimate_min_fee(1, false, latest);
        let mut exactly_the_maximum = BTreeMap::new();
        exactly_the_maximum.insert(addr(1), protocol_max + fee);

        let everything = reserve_withdrawal_fee_on_largest_input(
            exactly_the_maximum.clone(),
            &BTreeMap::new(),
            CORE_FEE_PER_BYTE,
            latest,
        )
        .expect("a net at the maximum is withdrawable");
        let amount = plan_withdrawal_of_amount(
            exactly_the_maximum,
            &BTreeMap::new(),
            protocol_max,
            CORE_FEE_PER_BYTE,
            latest,
        )
        .expect("the maximum is withdrawable as an amount");

        assert_eq!(everything.net_withdrawable, protocol_max);
        assert_eq!(everything.max_withdrawable, protocol_max);
        assert_eq!(amount.max_withdrawable, protocol_max);
    }
}

/// Withdrawals from the wallet's `P2pqkh` addresses: which of them a plan may spend from, and
/// how many fit in one withdrawal.
#[cfg(test)]
mod p2pqkh_withdrawal_tests {
    use super::*;
    use crate::test_support::cold_mock_sdk_on_network_at;
    use crate::wallet::platform_addresses::p2pqkh::signer::P2pqkhSeedSigner;
    use crate::wallet::platform_addresses::transfer::p2pqkh_auto_select_tests::{
        wallet_on, SignsP2pqkhOnly,
    };
    use crate::wallet::platform_addresses::{
        P2pqkhAddressBook, P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE,
    };
    use dash_sdk::SdkBuilder;
    use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
    use dpp::version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    use key_wallet::{Mnemonic, Network};

    /// One Dash, in credits.
    const DASH: Credits = 100_000_000_000;

    const CORE_FEE_PER_BYTE: u32 = 1;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn p2pkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    fn p2pqkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pqkh([byte; 32])
    }

    fn ml_dsa_65<'a>(
        addresses: impl IntoIterator<Item = &'a PlatformAddress>,
    ) -> BTreeMap<PlatformAddress, KeyType> {
        addresses
            .into_iter()
            .filter(|address| address.is_p2pqkh())
            .map(|address| (*address, KeyType::ML_DSA_65))
            .collect()
    }

    /// `count` `P2pqkh` addresses, the first holding the most: `count` Dash, down to one.
    fn post_quantum_balances(count: u8) -> BTreeMap<PlatformAddress, Credits> {
        (1..=count)
            .map(|index| (p2pqkh(index), u64::from(count - index + 1) * DASH))
            .collect()
    }

    /// The size worked out before signing is never below the size of the withdrawal the seed
    /// signer then makes, and above it only by the bytes a small nonce saves.
    #[tokio::test]
    async fn should_work_out_a_size_no_smaller_than_the_signed_withdrawal() {
        let seed = Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
        let mut book = P2pqkhAddressBook::default();
        for (slot, hash) in book
            .derive_missing(&seed, Network::Testnet, &[branch])
            .expect("derives")
            .into_iter()
            .take(3)
        {
            book.insert_derived(slot, hash).expect("a new address");
        }
        let signer = P2pqkhSeedSigner::new(&seed, Network::Testnet, &book);
        let key_types: BTreeMap<PlatformAddress, KeyType> = book
            .records()
            .map(|record| (record.address(), record.slot.branch.key_type))
            .collect();
        let inputs: BTreeMap<PlatformAddress, Credits> =
            key_types.keys().map(|address| (*address, DASH)).collect();
        let platform_version = PlatformVersion::latest();

        let estimated = withdrawal_size_with_full_witnesses(
            &inputs,
            &key_types,
            CORE_FEE_PER_BYTE,
            platform_version,
        )
        .expect("a size");
        let signed = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
            inputs
                .iter()
                .map(|(address, credits)| (*address, (1, *credits)))
                .collect(),
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            CORE_FEE_PER_BYTE,
            Pooling::Never,
            CoreScript::new_p2sh([7; 20]),
            &signer,
            0,
            platform_version,
        )
        .await
        .expect("signs")
        .serialize_to_bytes()
        .expect("serializes")
        .len();

        assert!(estimated >= signed, "{estimated} < {signed}");
        // Four bytes of nonce an input, and the two bytes a P2SH script is shorter by.
        assert!(
            estimated <= signed + 4 * inputs.len() + 2,
            "{estimated} > {signed} + 14"
        );
    }

    /// At the latest protocol version a withdrawal holds twelve ML-DSA-65 inputs and not
    /// thirteen, where the input cap would allow sixteen. The limit is dpp's, read from the
    /// version tables, so this pins the count and fails when the limit moves. The most an
    /// amount may be is what the twelve largest hold.
    #[test]
    fn should_plan_an_amount_from_no_more_post_quantum_addresses_than_a_withdrawal_holds() {
        let platform_version = PlatformVersion::latest();
        let balances = post_quantum_balances(16);
        let key_types = ml_dsa_65(balances.keys());

        let reachable = reachable_selections(
            balances.clone(),
            &key_types,
            CORE_FEE_PER_BYTE,
            platform_version,
        )
        .expect("selections");
        let most = reachable
            .iter()
            .max_by_key(|(inputs, _, _)| inputs.len())
            .expect("a selection");
        assert_eq!(
            most.0,
            (1..=12u8)
                .map(|index| (p2pqkh(index), u64::from(17 - index) * DASH))
                .collect::<Vec<_>>()
        );

        let held_by_the_twelve = most.1;
        let fee = AddressCreditWithdrawalTransition::estimate_min_fee(12, false, platform_version);
        let plan = plan_withdrawal_of_amount(
            balances.clone(),
            &key_types,
            held_by_the_twelve - fee,
            CORE_FEE_PER_BYTE,
            platform_version,
        )
        .expect("the most the twelve can give");
        assert_eq!(plan.inputs.len(), 12);
        assert_eq!(plan.max_withdrawable, held_by_the_twelve - fee);

        let error = plan_withdrawal_of_amount(
            balances,
            &key_types,
            held_by_the_twelve,
            CORE_FEE_PER_BYTE,
            platform_version,
        )
        .expect_err("more than one withdrawal holds");
        assert!(
            matches!(
                error,
                PlatformWalletError::WithdrawalAmountOutOfRange { max, .. }
                    if max == held_by_the_twelve - fee
            ),
            "{error}"
        );
    }

    /// A `P2pkh` address is still taken beside as many `P2pqkh` addresses as fit, and sixteen
    /// `P2pkh` addresses, the input cap, are all taken.
    #[test]
    fn should_take_a_p2pkh_address_beside_the_post_quantum_ones_that_fit() {
        let platform_version = PlatformVersion::latest();
        let mut balances = post_quantum_balances(13);
        balances.insert(p2pkh(1), DASH / 2);
        let key_types = ml_dsa_65(balances.keys());

        let reachable =
            reachable_selections(balances, &key_types, CORE_FEE_PER_BYTE, platform_version)
                .expect("selections");
        let (most, _, _) = reachable
            .iter()
            .max_by_key(|(_, covered, _)| *covered)
            .expect("a selection");

        assert_eq!(most.len(), 13);
        assert_eq!(most.iter().filter(|(a, _)| a.is_p2pqkh()).count(), 12);
        assert_eq!(most.last(), Some(&(p2pkh(1), DASH / 2)));
        assert!(!most.contains(&(p2pqkh(13), DASH)));

        let legacy: BTreeMap<PlatformAddress, Credits> =
            (1..=16).map(|index| (p2pkh(index), DASH)).collect();
        let reachable = reachable_selections(
            legacy,
            &BTreeMap::new(),
            CORE_FEE_PER_BYTE,
            platform_version,
        )
        .expect("selections");
        assert_eq!(
            reachable.iter().map(|(inputs, _, _)| inputs.len()).max(),
            Some(16)
        );
    }

    /// An SLH-DSA witness is half as large again as an ML-DSA-65 one, so the largest address
    /// being an SLH-DSA one must not cost the withdrawal a twelfth ML-DSA-65 input: with 1.1
    /// Dash at an SLH-DSA address and one Dash at each of twelve ML-DSA-65 addresses, 11.8
    /// Dash is withdrawn from the twelve, which fit together where eleven and the SLH-DSA one
    /// do not, and the ceiling is what the twelve give.
    #[test]
    fn should_leave_out_a_larger_address_whose_witness_takes_the_room_of_smaller_ones() {
        let platform_version = PlatformVersion::latest();
        let slh_dsa = p2pqkh(100);
        let mut balances: BTreeMap<PlatformAddress, Credits> =
            (1..=12).map(|index| (p2pqkh(index), DASH)).collect();
        let mut key_types = ml_dsa_65(balances.keys());
        balances.insert(slh_dsa, DASH + DASH / 10);
        key_types.insert(slh_dsa, KeyType::SLH_DSA_SHA2_128S);

        let with_the_slh_dsa_one: BTreeMap<PlatformAddress, Credits> = balances
            .iter()
            .filter(|(address, _)| **address != p2pqkh(12))
            .map(|(address, balance)| (*address, *balance))
            .collect();
        let size = withdrawal_size_with_full_witnesses(
            &with_the_slh_dsa_one,
            &key_types,
            CORE_FEE_PER_BYTE,
            platform_version,
        )
        .expect("a size");
        assert!(
            validate_state_transition_size(size as u64, platform_version).is_err(),
            "eleven ML-DSA-65 inputs and an SLH-DSA one fit in {size} bytes"
        );

        let amount = 11 * DASH + 8 * (DASH / 10);
        let plan = plan_withdrawal_of_amount(
            balances,
            &key_types,
            amount,
            CORE_FEE_PER_BYTE,
            platform_version,
        )
        .expect("the twelve ML-DSA-65 addresses cover it");

        let fee = AddressCreditWithdrawalTransition::estimate_min_fee(12, false, platform_version);
        assert_eq!(plan.inputs.len(), 12);
        assert!(!plan.inputs.contains_key(&slh_dsa));
        assert_eq!(plan.inputs.values().sum::<Credits>(), amount);
        assert_eq!(plan.max_withdrawable, 12 * DASH - fee);
    }

    /// A withdrawal of everything takes every funded address or none: twelve ML-DSA-65
    /// addresses are withdrawn from, thirteen are refused with the size and the count, not
    /// trimmed to the twelve that fit.
    #[test]
    fn should_refuse_to_withdraw_everything_from_more_post_quantum_addresses_than_fit() {
        let platform_version = PlatformVersion::latest();
        let everything = |count: u8| {
            let balances = post_quantum_balances(count);
            let key_types = ml_dsa_65(balances.keys());
            reserve_withdrawal_fee_on_largest_input(
                balances,
                &key_types,
                CORE_FEE_PER_BYTE,
                platform_version,
            )
        };

        let plan = everything(12).expect("twelve fit");
        assert_eq!(plan.inputs.len(), 12);
        assert_eq!(plan.max_withdrawable, plan.net_withdrawable);

        let message = everything(13).expect_err("thirteen do not fit").to_string();
        assert!(
            message.contains("13 of its 13 inputs are post-quantum addresses")
                && message.contains(&format!(
                    "above the limit of {}",
                    platform_version.system_limits.max_state_transition_size
                )),
            "{message}"
        );
    }

    /// A selected input whose witness size the address does not show is an internal error,
    /// not a size of zero: a `P2pqkh` address without its key type.
    #[test]
    fn should_not_guess_the_size_of_an_input_without_a_key_type() {
        let error = withdrawal_size_with_full_witnesses(
            &BTreeMap::from([(p2pqkh(1), DASH)]),
            &BTreeMap::new(),
            CORE_FEE_PER_BYTE,
            PlatformVersion::latest(),
        )
        .expect_err("no key type, no size");
        assert!(
            error.to_string().contains("no witness of a known size"),
            "{error}"
        );
    }

    /// A funded `P2pqkh` address on `sdk`'s answer to the lookup of `addresses`: the first
    /// holds five Dash, the others nothing.
    fn answer_funding_the_first(sdk: &mut dash_sdk::Sdk, addresses: &[PlatformAddress]) {
        let mut answer = dash_sdk::query_types::AddressInfos::new();
        for (index, address) in addresses.iter().enumerate() {
            answer.insert(
                *address,
                (index == 0).then_some(AddressInfo {
                    address: *address,
                    nonce: 0,
                    balance: 5 * DASH,
                }),
            );
        }
        futures::executor::block_on(async {
            sdk.mock()
                .expect_fetch_many::<PlatformAddress, AddressInfo, _, dash_sdk::query_types::AddressInfos>(
                    addresses.iter().copied().collect::<BTreeSet<_>>(),
                    Some(answer),
                )
                .await
                .expect("an address lookup expectation");
        });
    }

    /// A wallet on a network at protocol version 16, whose SDK has made no proved read yet,
    /// with its credits at a `P2pqkh` address and a signer that signs for it: the withdrawal
    /// of everything and the withdrawal of an amount are both planned from that address, and
    /// the preflight with the signer gives the plan the spend makes.
    #[tokio::test]
    async fn should_plan_a_withdrawal_from_a_p2pqkh_address_the_signer_can_sign_for() {
        let (platform, addresses) = wallet_on(|addresses| {
            let mut sdk = cold_mock_sdk_on_network_at(16);
            answer_funding_the_first(&mut sdk, addresses);
            sdk
        })
        .await;

        let everything = platform
            .plan_withdrawal(0, None, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly, None)
            .await
            .expect("the funded address is found");
        let fee =
            AddressCreditWithdrawalTransition::estimate_min_fee(1, false, platform.sdk.version());
        assert_eq!(
            everything.inputs,
            BTreeMap::from([(addresses[0], 5 * DASH - fee)])
        );
        assert_eq!(everything.net_withdrawable, 5 * DASH - fee);

        let preflight = platform
            .preflight_withdrawal_with_signer(0, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly)
            .await
            .expect("the same plan");
        assert_eq!(preflight.inputs, everything.inputs);
        assert_eq!(preflight.fee_strategy, everything.fee_strategy);

        let amount = platform
            .preflight_withdrawal_amount_with_signer(
                0,
                2 * DASH,
                CORE_FEE_PER_BYTE,
                &SignsP2pqkhOnly,
            )
            .await
            .expect("an amount of it");
        assert_eq!(amount.inputs, BTreeMap::from([(addresses[0], 2 * DASH)]));
        assert_eq!(amount.max_withdrawable, 5 * DASH - fee);
    }

    /// A signer for `P2pqkh` addresses whose every witness asks Platform to store the
    /// input's public key.
    #[derive(Debug)]
    struct StoresItsPublicKeys;

    #[async_trait::async_trait]
    impl Signer<PlatformAddress> for StoresItsPublicKeys {
        async fn sign(
            &self,
            _: &PlatformAddress,
            _: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            Ok(dpp::platform_value::BinaryData::new(vec![1; 65]))
        }

        async fn sign_create_witness(
            &self,
            _: &PlatformAddress,
            _: &[u8],
        ) -> Result<AddressWitness, dpp::ProtocolError> {
            let AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                ..
            } = AddressWitness::unsigned_placeholder(&p2pqkh(1), Some(KeyType::ML_DSA_65))
                .expect("a witness of the full size")
            else {
                unreachable!("a P2pqkh address has a P2pqkh witness");
            };
            Ok(AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                store_public_key: true,
            })
        }

        fn can_sign_with(&self, address: &PlatformAddress) -> bool {
            address.is_p2pqkh()
        }
    }

    /// The plan of an automatic withdrawal leaves the fee-source input the fee without the
    /// cost of storing a public key, so a signer that asks Platform to store one is refused
    /// when it signs: the withdrawal ends as not sent, with the reason, and not as a fee the
    /// network found too low.
    #[tokio::test]
    async fn should_refuse_an_automatic_withdrawal_whose_signer_stores_a_public_key() {
        let (platform, _) = wallet_on(|addresses| {
            let mut sdk = cold_mock_sdk_on_network_at(16);
            answer_funding_the_first(&mut sdk, addresses);
            answer_funding_the_first(&mut sdk, &addresses[..1]);
            sdk
        })
        .await;

        let error = platform
            .withdraw(
                0,
                InputSelection::Auto,
                CoreScript::new_p2pkh([7; 20]),
                CORE_FEE_PER_BYTE,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                None,
                &StoresItsPublicKeys,
            )
            .await
            .expect_err("a stored key is not paid for");

        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert!(
            error
                .to_string()
                .contains("asked Platform to store an input's public key"),
            "{error}"
        );
    }

    /// On a network shown below the version that brought `P2pqkh` addresses, for a caller
    /// whose own planning version is below it, and on an SDK pinned below it whatever the
    /// network runs, none is looked up: the SDKs here answer no lookup, and the plan ends for
    /// want of candidates, not on a refused query.
    #[tokio::test]
    async fn should_plan_no_p2pqkh_input_where_the_type_does_not_exist() {
        let older =
            PlatformVersion::get(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION - 1)
                .expect("the version before the addresses");
        let pinned_older_on_network_at_16 = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(older)
            .build()
            .expect("mock sdk");
        pinned_older_on_network_at_16
            .mock_verified_protocol_version(
                POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
            )
            .expect("a mock SDK takes a verified version");

        let cases = [
            ("a network at 15", cold_mock_sdk_on_network_at(15), None),
            (
                "a caller planning at 15 on a network at 16",
                cold_mock_sdk_on_network_at(16),
                Some(older),
            ),
            (
                "an SDK pinned at 15 on a network at 16",
                pinned_older_on_network_at_16,
                None,
            ),
        ];
        for (case, sdk, explicit) in cases {
            let (platform, _) = wallet_on(|_| sdk).await;
            let error = platform
                .plan_withdrawal(0, None, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly, explicit)
                .await
                .expect_err("nothing to withdraw from");
            assert!(
                matches!(&error, PlatformWalletError::AddressOperation(message)
                    if message == "No funded addresses available for withdrawal"),
                "{case}: {error}"
            );
        }
    }
}
