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

/// The planner for a withdrawal of a requested amount, on balances chosen by
/// hand. The on-chain balance read that feeds it is covered by
/// `plan_withdrawal_seam_tests`.
#[cfg(test)]
mod amount_plan_tests;

/// Withdrawals from the wallet's `P2pqkh` addresses: which of them a plan may spend from, and
/// how many fit in one withdrawal.
#[cfg(test)]
mod p2pqkh_withdrawal_tests;
