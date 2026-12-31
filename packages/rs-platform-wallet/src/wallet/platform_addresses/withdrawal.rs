use crate::WalletResult;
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
use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
use dpp::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
use dpp::state_transition::address_credit_withdrawal_transition::{
    AddressCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::state_transition::{validate_state_transition_size, StateTransition};
use dpp::version::PlatformVersion;
use dpp::withdrawal::{
    max_withdrawal_amount_with_core_fee, min_withdrawal_amount_with_core_fee, Pooling,
};

use super::archive_reserve::archive_fee_of_size;
use super::spend::{gates_of, AddressSpend, SignedAddressSpend};
use super::transfer::{
    candidates_by_witness_kind, counts_per_kind, names_a_post_quantum_input,
    refuse_fee_above_limit, AutoSelectCandidates,
};
use super::{address_lookup_batches, checked_sum_credits, saturating_sum_credits, InputSelection};
use crate::outbox::admission::Admission;
use crate::outbox::kind::AddressCreditWithdrawal;
use crate::wallet::identity::network::NoStoredKeyAddressSigner;
use crate::wallet::platform_wallet::BegunAddressSpend;
use crate::wallet::PlatformAddressWallet;
use crate::write_evidence::Written;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;

/// The fully-planned shape of an AUTO withdrawal, computed by
/// [`PlatformAddressWallet::plan_withdrawal`] without any signing, broadcast,
/// or Core-address consumption.
///
/// A `WithdrawalPlan` is the single source of truth for *can this account withdraw, and for how
/// much*: it carries the dust-filtered, fee-reserved input map and matching fee strategy that the
/// real `withdraw(...)` path signs and submits, alongside the two figures a UI preflight needs
/// (`net_withdrawable`, `estimated_fee`). Building the plan and executing it from the **same**
/// function guarantees the preflight gate and the spend path can never drift — there is no second,
/// parallel fee/min computation to fall out of sync with the protocol version.
///
/// Every per-input amount in [`inputs`](Self::inputs) is sized from the address's **authoritative
/// on-chain balance** — the value [`plan_withdrawal`](PlatformAddressWallet::plan_withdrawal)
/// fetches with `AddressInfo::fetch_many`; the AUTO spend path signs from that same read, with the
/// nonces it returned, and reads nothing else before signing. The plan is therefore never built from
/// the wallet's cached `address_credit_balance` (which a stale or racing sync could double or lag
/// behind chain), so a preflight can never approve — nor the AUTO spend select — an input amount
/// that exceeds what the address actually holds, which would otherwise fail with
/// `AddressNotEnoughFundsError`.
#[derive(Debug, Clone)]
pub struct WithdrawalPlan {
    /// The adjusted **withdraw-amount** map: each chosen input address mapped
    /// to the amount to withdraw from it (the fee-source input's amount is
    /// already reduced by `estimated_fee` so the chain has fee headroom).
    pub inputs: BTreeMap<PlatformAddress, Credits>,
    /// The fee strategy targeting the fee-source (largest-balance) input by
    /// its BTreeMap index.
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
    /// output), the bytes of the transition where the version charges for them, and the active
    /// platform version's fee schedule.
    pub estimated_fee: Credits,
    /// The smallest amount a withdrawal may carry at the chosen Core fee
    /// rate (see `min_withdrawal_amount_for`).
    pub min_withdrawable: Credits,
    /// The largest amount this account can withdraw in one transition.
    pub max_withdrawable: Credits,
}

/// A withdrawal the wallet was asked for and has not sent yet, from
/// [`PlatformAddressWallet::begin_withdrawal`], the only place that makes one.
///
/// It is to the withdrawals of the account what a [`BegunTransfer`](super::BegunTransfer) is to
/// its transfers: one recorded from then on counts as earlier, it holds up no other call, and
/// dropped it has sent nothing and leaves nothing behind.
#[must_use = "a withdrawal that was begun is not sent yet"]
pub struct BegunWithdrawal {
    pub(super) wallet: PlatformAddressWallet,
    pub(super) spend: BegunAddressSpend,
    pub(super) inputs: InputSelection,
    output_script: CoreScript,
    core_fee_per_byte: u32,
    fee_strategy: AddressFundsFeeStrategy,
    max_fee_credits: Option<Credits>,
}

impl BegunWithdrawal {
    /// Send it, signed with `address_signer` ([`PlatformAddressWallet::withdraw_within_fee_limit`]).
    pub(super) async fn send<S: Signer<PlatformAddress> + Send + Sync>(
        self,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let Self {
            wallet,
            spend,
            inputs,
            output_script,
            core_fee_per_byte,
            fee_strategy,
            max_fee_credits,
        } = self;
        if matches!(
            inputs,
            InputSelection::Explicit(_) | InputSelection::ExplicitWithNonces(_)
        ) {
            return wallet
                .send_withdrawal(
                    spend,
                    inputs,
                    output_script,
                    core_fee_per_byte,
                    fee_strategy,
                    None,
                    platform_version,
                    address_signer,
                )
                .await;
        }
        let address_signer = NoStoredKeyAddressSigner::new(address_signer);
        wallet
            .send_withdrawal(
                spend,
                inputs,
                output_script,
                core_fee_per_byte,
                fee_strategy,
                max_fee_credits,
                platform_version,
                &address_signer,
            )
            .await
            .map_err(|error| {
                if address_signer.refused_a_stored_key() {
                    stored_input_key_withdrawal_refusal()
                } else {
                    error
                }
            })
    }

    /// As [`BegunTransfer::execute_for_test`](super::BegunTransfer::execute_for_test).
    #[cfg(any(test, feature = "test-utils"))]
    pub async fn execute_for_test(self) {
        self.wallet.execute_begun_for_test(self.spend).await;
    }
}

impl PlatformAddressWallet {
    /// Withdraw platform credits to a Core L1 address.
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
    ///
    /// # The evidence
    ///
    /// A withdrawal is one state transition, and it succeeds once it is proved executed. What
    /// changed comes with what its wait established
    /// ([`WriteStep::AddressCreditWithdrawal`](crate::write_evidence::WriteStep)), or with
    /// [`AbsentWait::ProvedByLaterRead`](crate::write_evidence::AbsentWait) and no change when
    /// that wait returned no verified result: only a proved block that holds the withdrawal's own
    /// transition, with result code 0, shows it executed, so the read pins this call's
    /// transition. The balances are then in the wallet's state, or are written there later, and
    /// the pending operation stays open until they are.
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
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.withdraw_within_fee_limit(
            account_index,
            input_selection,
            output_script,
            core_fee_per_byte,
            fee_strategy,
            None,
            platform_version,
            address_signer,
        )
        .await
    }

    /// [`Self::withdraw`] with inputs the wallet chooses, refused when its plan would keep more
    /// for the transition fee than the caller agreed to: `max_fee_credits` is the highest
    /// [`WithdrawalPlan::estimated_fee`] the withdrawal may have, the figure a preflight showed.
    /// `None` sets no limit.
    ///
    /// The plan is made again from the balances Platform holds when the withdrawal runs, so a
    /// plan that changed since the fee was shown is refused before anything is signed, with
    /// [`PlatformWalletError::AddressFeeAboveLimit`], and sends nothing.
    ///
    /// # Errors
    /// Those of [`Self::withdraw`], and [`PlatformWalletError::InvalidParameter`] for a limit
    /// given with inputs the caller named, whose fee the wallet does not plan.
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw_within_fee_limit<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.begin_withdrawal(
            account_index,
            input_selection,
            output_script,
            core_fee_per_byte,
            fee_strategy,
            max_fee_credits,
        )?
        .send(platform_version, address_signer)
        .await
    }

    /// Begin the withdrawal [`Self::withdraw_within_fee_limit`] sends, without waiting for
    /// anything: the first step of a host that has to read the recovery phrase before it can send
    /// one ([`BegunWithdrawal`]).
    ///
    /// # Errors
    /// All of them are refusals before anything was sent: a malformed withdrawal, a wallet that
    /// was removed, and [`PlatformWalletError::PendingOperationStore`] when the wallet's earlier
    /// operations could not be read.
    pub fn begin_withdrawal(
        &self,
        account_index: u32,
        inputs: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
    ) -> WalletResult<BegunWithdrawal> {
        if max_fee_credits.is_some()
            && !matches!(
                inputs,
                InputSelection::Auto | InputSelection::AutoForAmount(_)
            )
        {
            return Err(PlatformWalletError::InvalidParameter(
                "a fee limit is held for a withdrawal whose inputs the wallet chooses: use \
                 InputSelection::Auto or AutoForAmount, or give no limit"
                    .to_string(),
            ));
        }
        require_withdrawal_well_formed(&inputs, &output_script)
            .map_err(PlatformWalletError::before_dispatch)?;
        let spend = self.begin_spend(AddressSpend::Withdrawal(AddressCreditWithdrawal {
            account_index,
        }))?;
        Ok(BegunWithdrawal {
            wallet: self.clone(),
            spend,
            inputs,
            output_script,
            core_fee_per_byte,
            fee_strategy,
            max_fee_credits,
        })
    }

    /// The withdrawal as a pending operation of the wallet: recorded before it is signed, stored
    /// before it is sent, and open until its outcome is proved.
    ///
    /// Until then a second withdrawal from the account is refused, and so is any other spend from
    /// the addresses this one takes from. Every error before the send is `NotSent`.
    #[allow(clippy::too_many_arguments)] // `withdraw_within_fee_limit`
    async fn send_withdrawal<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        begun: BegunAddressSpend,
        input_selection: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let account_index = begun.account_index();
        let sign = |admission, input_selection| {
            self.sign_withdrawal(
                admission,
                account_index,
                input_selection,
                output_script,
                core_fee_per_byte,
                fee_strategy,
                max_fee_credits,
                platform_version,
                address_signer,
            )
        };
        self.owner()?
            .spend_from_addresses(begun, input_selection, sign)
            .await
    }

    /// Choose the inputs of a withdrawal, then build, record and sign it. Nothing is sent.
    ///
    /// This starts once the wallet's earlier operations are settled
    /// ([`PlatformWallet::spend_from_addresses`](crate::PlatformWallet)): the nonces of the
    /// inputs are read here.
    #[allow(clippy::too_many_arguments)] // `withdraw_within_fee_limit`
    pub(crate) async fn sign_withdrawal<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        admission: Admission,
        account_index: u32,
        input_selection: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<SignedAddressSpend> {
        let core_fee_per_byte = core_fee_per_byte_or_default(core_fee_per_byte);
        // Refused before anything is asked, as in a transfer: a node of a network without the
        // address type refuses even the nonce lookup of such an input.
        if names_a_post_quantum_input(&input_selection) {
            self.require_p2pqkh_addresses_active(
                "the withdrawal names a post-quantum address and was not built",
                "broadcast_state_transition",
                "a withdrawal from a post-quantum Platform address",
            )
            .await?;
        }
        let amount = match &input_selection {
            InputSelection::AutoForAmount(amount) => Some(*amount),
            _ => None,
        };
        let (inputs, fee_strategy) = match input_selection {
            InputSelection::Explicit(inputs) => {
                (self.with_next_nonces(&inputs).await?, fee_strategy)
            }
            InputSelection::ExplicitWithNonces(inputs) => (inputs, fee_strategy),
            InputSelection::Auto | InputSelection::AutoForAmount(_) => {
                // Signed with the nonces of the read the plan was made from: the inputs and
                // their nonces are then of one state of the addresses.
                let (plan, nonces) = self
                    .plan_withdrawal_with_nonces(
                        account_index,
                        amount,
                        core_fee_per_byte,
                        address_signer,
                        platform_version,
                    )
                    .await?;
                refuse_fee_above_limit(plan.estimated_fee, max_fee_credits)?;
                (
                    inputs_with_next_nonce(plan.inputs, &nonces)?,
                    plan.fee_strategy,
                )
            }
        };
        let version = self.sdk.version();
        self.sign_address_spend(
            admission,
            AddressSpend::Withdrawal(AddressCreditWithdrawal { account_index }),
            gates_of(inputs.keys()),
            version,
            AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
                inputs,
                None,
                fee_strategy,
                core_fee_per_byte,
                Pooling::Never,
                output_script,
                address_signer,
                0,
                version,
            ),
        )
        .await
    }

    /// Plan an AUTO withdrawal for `account_index` against the SDK's
    /// **current** platform version, without signing, broadcasting, or
    /// touching the Core receive pool.
    ///
    /// Because the plan it returns is the exact same object `withdraw(...)`'s
    /// AUTO path executes, gating the UI on this can never enable a withdrawal
    /// the spend path would then reject for its amount or fee (or vice versa).
    ///
    /// Nor does it offer a plan that takes from an address a pending operation holds. One held
    /// beside the plan's is left to the withdrawal: it looks at the earlier operation first, and
    /// goes through when that one is settled by then.
    pub async fn preflight_withdrawal(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
    ) -> WalletResult<WithdrawalPlan> {
        self.plan_withdrawal_from_p2pkh(account_index, None, core_fee_per_byte, None)
            .await
            .and_then(|plan| self.not_held_by_a_pending_operation(plan))
    }

    /// Plan the withdrawal of everything `withdraw(...)` would make with [`InputSelection::Auto`]
    /// and `address_signer`, without signing or broadcasting:
    /// [`preflight_withdrawal`](Self::preflight_withdrawal) with the account's `P2pqkh` addresses
    /// the signer can sign for among the candidates.
    pub async fn preflight_withdrawal_with_signer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
        address_signer: &S,
    ) -> WalletResult<WithdrawalPlan> {
        self.plan_withdrawal(account_index, None, core_fee_per_byte, address_signer, None)
            .await
            .and_then(|plan| self.not_held_by_a_pending_operation(plan))
    }

    /// Plan a withdrawal of exactly `amount` credits from `account_index`
    /// ([`InputSelection::AutoForAmount`]), without signing or broadcasting.
    pub async fn preflight_withdrawal_amount(
        &self,
        account_index: u32,
        amount: Credits,
        core_fee_per_byte: u32,
    ) -> WalletResult<WithdrawalPlan> {
        self.plan_withdrawal_from_p2pkh(account_index, Some(amount), core_fee_per_byte, None)
            .await
            .and_then(|plan| self.not_held_by_a_pending_operation(plan))
    }

    /// Plan the withdrawal of exactly `amount` credits `withdraw(...)` would make with
    /// [`InputSelection::AutoForAmount`] and `address_signer`, without signing or broadcasting:
    /// [`preflight_withdrawal_amount`](Self::preflight_withdrawal_amount) with the account's
    /// `P2pqkh` addresses the signer can sign for among the candidates.
    pub async fn preflight_withdrawal_amount_with_signer<
        S: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        account_index: u32,
        amount: Credits,
        core_fee_per_byte: u32,
        address_signer: &S,
    ) -> WalletResult<WithdrawalPlan> {
        self.plan_withdrawal(
            account_index,
            Some(amount),
            core_fee_per_byte,
            address_signer,
            None,
        )
        .await
        .and_then(|plan| self.not_held_by_a_pending_operation(plan))
    }

    /// `plan`, unless a pending operation holds one of its inputs: the withdrawal would be
    /// refused before it is signed, so a preflight does not offer it.
    pub(crate) fn not_held_by_a_pending_operation(
        &self,
        plan: WithdrawalPlan,
    ) -> WalletResult<WithdrawalPlan> {
        self.ensure_no_pending_spend(plan.inputs.keys())?;
        Ok(plan)
    }

    pub(crate) async fn plan_withdrawal<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> WalletResult<WithdrawalPlan> {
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
    ) -> WalletResult<(WithdrawalPlan, BTreeMap<PlatformAddress, AddressNonce>)> {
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

    pub(crate) async fn plan_withdrawal_from_p2pkh(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        explicit_version: Option<&PlatformVersion>,
    ) -> WalletResult<WithdrawalPlan> {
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

    async fn plan_withdrawal_among(
        &self,
        candidate_addresses: BTreeSet<PlatformAddress>,
        p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        explicit_version: Option<&PlatformVersion>,
    ) -> WalletResult<(WithdrawalPlan, BTreeMap<PlatformAddress, AddressNonce>)> {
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

        let platform_version = explicit_version.unwrap_or_else(|| self.sdk.version());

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

/// Refuse a withdrawal that names no input or pays a script no withdrawal takes, before anything
/// is asked.
fn require_withdrawal_well_formed(
    input_selection: &InputSelection,
    output_script: &CoreScript,
) -> WalletResult<()> {
    if !output_script.is_p2pkh() && !output_script.is_p2sh() {
        return Err(PlatformWalletError::AddressOperation(
            "Output script must be P2PKH or P2SH".to_string(),
        ));
    }
    let names_none = match input_selection {
        InputSelection::Explicit(inputs) => inputs.is_empty(),
        InputSelection::ExplicitWithNonces(inputs) => inputs.is_empty(),
        InputSelection::Auto | InputSelection::AutoForAmount(_) => false,
    };
    if names_none {
        return Err(PlatformWalletError::AddressOperation(
            "Withdrawal requires at least one input address".to_string(),
        ));
    }
    Ok(())
}

/// The plan's inputs with the nonce each must be signed with: one past the
/// nonce the planning read returned.
fn inputs_with_next_nonce(
    inputs: BTreeMap<PlatformAddress, Credits>,
    nonces: &BTreeMap<PlatformAddress, AddressNonce>,
) -> WalletResult<BTreeMap<PlatformAddress, (AddressNonce, Credits)>> {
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

fn select_withdrawable_inputs<I>(
    funded: I,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>>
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

fn max_withdrawal_amount_for(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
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
) -> WalletResult<WithdrawalPlan> {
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

    let estimated_fee = withdrawal_fee(selected.len(), size, platform_version);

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
        return Err(PlatformWalletError::AddressOperation(format!(
            "Withdrawal amount {} exceeds the maximum single withdrawal of {} \
             credits. Withdraw to fewer addresses at a time, or split the \
             withdrawal into multiple transactions.",
            withdraw_total, max_withdrawal_amount
        )));
    }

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
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot reserve withdrawal fee on the fee-source input: largest input \
             balance {} minus estimated fee {} leaves {}, below the minimum input \
             amount {}. Consolidate funds onto fewer addresses or fund the largest \
             address more before withdrawing.",
            fee_source_balance, estimated_fee, fee_source_amount, min_input_amount
        )));
    }

    selected.insert(fee_source_addr, fee_source_amount);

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

/// The fee a withdrawal of `input_count` inputs and `size` bytes, without a change output, leaves
/// on its fee source: the version's estimate, which counts the inputs alone, and the archive fee
/// of its bytes.
fn withdrawal_fee(input_count: usize, size: usize, platform_version: &PlatformVersion) -> Credits {
    AddressCreditWithdrawalTransition::estimate_min_fee(input_count, false, platform_version)
        .saturating_add(archive_fee_of_size(size as u64, platform_version))
}

fn withdrawal_size_with_full_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> WalletResult<usize> {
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

type ReachableSelection = (AutoSelectCandidates, Credits, Credits);

fn reachable_selections(
    withdrawable: BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> WalletResult<Vec<ReachableSelection>> {
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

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
        // The archive fee only adds to this, so it can be told without the size.
        let fee_by_count = AddressCreditWithdrawalTransition::estimate_min_fee(
            inputs.len(),
            false,
            platform_version,
        );
        if fee_source_balance.saturating_sub(fee_by_count) < min_input_amount {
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
        let fee = withdrawal_fee(inputs.len(), size, platform_version);
        if fee_source_balance.saturating_sub(fee) < min_input_amount {
            continue;
        }
        let covered = saturating_sum_credits(inputs.iter().map(|(_, balance)| *balance));
        reachable.push((inputs, covered, fee));
    }
    Ok(reachable)
}

/// The most an account can withdraw in one transition: the most any of its [`reachable_selections`]
/// gives after its fee. An address holding less than one input adds to the fee can lower it, so
/// that is not always the selection with the most inputs. Never more than `max_withdrawal_amount`,
/// the most one withdrawal may reserve ([`max_withdrawal_amount_for`]): the bound the structure
/// validation holds the amount to, so the ceiling is an amount the chain accepts and no lower.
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
) -> WalletResult<WithdrawalPlan> {
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    let min_withdrawable = min_withdrawal_amount_for(core_fee_per_byte, platform_version);

    let Some((largest_address, largest_balance)) = withdrawable
        .iter()
        .map(|(address, balance)| (*address, *balance))
        .max_by_key(|(_, balance)| *balance)
    else {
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
        let size = withdrawal_size_with_full_witnesses(
            &BTreeMap::from([(largest_address, largest_balance)]),
            p2pqkh_key_types,
            core_fee_per_byte,
            platform_version,
        )?;
        let fee = withdrawal_fee(1, size, platform_version);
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

#[cfg(test)]
mod plan_withdrawal_seam_tests;

#[cfg(test)]
mod amount_plan_tests;

#[cfg(test)]
mod p2pqkh_withdrawal_tests;
