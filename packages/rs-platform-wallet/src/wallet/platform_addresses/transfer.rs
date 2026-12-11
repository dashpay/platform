use std::collections::{BTreeMap, BTreeSet};

use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress,
};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::validate_state_transition_size;
use dpp::version::{PlatformVersion, ProtocolVersion};

use crate::error::promote_address_nonce_error_or_sdk;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::transfer_address_funds::TransferAddressFunds;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;

pub use super::InputSelection;
use super::{
    address_lookup_batches, checked_sum_credits, saturating_sum_credits, P2pqkhAddressBook,
};

/// Address-keyed step in a fee strategy. Resolves to an
/// [`AddressFundsFeeStrategyStep`] by looking up the named address in the
/// final inputs / outputs maps that the signer will see.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FeeStrategyStepByAddress {
    /// Deduct fee from the named input address's remaining balance.
    DeductFromInputAddress(PlatformAddress),
    /// Reduce the named output address's credited amount by the fee.
    ReduceOutputAddress(PlatformAddress),
}

/// Address-keyed analogue of [`AddressFundsFeeStrategy`].
///
/// Used by [`PlatformAddressWallet::transfer_with_change_address`] so
/// callers identify the fee-bearing row by address rather than by index
/// into the post-canonicalisation `BTreeMap`. Lowered to the consensus
/// [`AddressFundsFeeStrategy`] inside the wrapper, AFTER augmentation,
/// when the final outputs map is known.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeeStrategyByAddress(pub Vec<FeeStrategyStepByAddress>);

/// Errors specific to lowering [`FeeStrategyByAddress`] to
/// [`AddressFundsFeeStrategy`]. Folds into
/// [`PlatformWalletError::AddressOperation`].
#[derive(Debug, thiserror::Error)]
pub enum FeeStrategyResolveError {
    #[error("DeductFromInputAddress: address {0:?} not present in inputs map")]
    InputAddressNotFound(PlatformAddress),
    #[error("ReduceOutputAddress: address {0:?} not present in outputs map")]
    OutputAddressNotFound(PlatformAddress),
    #[error("{kind} index {index} exceeds u16::MAX (BTreeMap holds > 65535 entries)")]
    IndexOverflow { kind: &'static str, index: usize },
}

// INTENTIONAL(CMT-004): FeeStrategyResolveError variants flatten into
// PlatformWalletError::AddressOperation(String) rather than being promoted
// to typed PlatformWalletError variants. Rationale: fee-strategy resolution
// errors are caller-input errors (caller named an address not in the
// inputs/outputs map they themselves supplied) distinct from wallet-state
// errors like ChangeBelowMinimumOutput / InputSumOverflow /
// OnlyOutputAddressesFunded. Keeping the wallet error enum lean by
// flattening caller-input mistakes into a string is the deliberate trade-off.
impl From<FeeStrategyResolveError> for PlatformWalletError {
    fn from(e: FeeStrategyResolveError) -> Self {
        PlatformWalletError::AddressOperation(e.to_string())
    }
}

impl FeeStrategyByAddress {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Convenience: target an input address for fee deduction.
    pub fn deduct_from_input(addr: PlatformAddress) -> Self {
        Self(vec![FeeStrategyStepByAddress::DeductFromInputAddress(addr)])
    }

    /// Convenience: target an output address (typically the change output)
    /// for fee reduction.
    pub fn reduce_output(addr: PlatformAddress) -> Self {
        Self(vec![FeeStrategyStepByAddress::ReduceOutputAddress(addr)])
    }

    /// Lower to consensus-indexed [`AddressFundsFeeStrategy`].
    ///
    /// `inputs` and `outputs` MUST be the FINAL maps the signer will use —
    /// i.e. for outputs, the post-`augment_outputs_with_change` map
    /// containing the change row when applicable. Calling this before
    /// augmentation will produce incorrect indexes.
    pub fn to_indexed<V>(
        &self,
        inputs: &BTreeMap<PlatformAddress, V>,
        outputs: &BTreeMap<PlatformAddress, Credits>,
    ) -> Result<AddressFundsFeeStrategy, FeeStrategyResolveError> {
        self.0
            .iter()
            .map(|step| step.to_indexed(inputs, outputs))
            .collect()
    }
}

impl FeeStrategyStepByAddress {
    pub fn to_indexed<V>(
        &self,
        inputs: &BTreeMap<PlatformAddress, V>,
        outputs: &BTreeMap<PlatformAddress, Credits>,
    ) -> Result<AddressFundsFeeStrategyStep, FeeStrategyResolveError> {
        match self {
            FeeStrategyStepByAddress::DeductFromInputAddress(addr) => {
                let pos = inputs
                    .keys()
                    .position(|k| k == addr)
                    .ok_or(FeeStrategyResolveError::InputAddressNotFound(*addr))?;
                let idx =
                    u16::try_from(pos).map_err(|_| FeeStrategyResolveError::IndexOverflow {
                        kind: "input",
                        index: pos,
                    })?;
                Ok(AddressFundsFeeStrategyStep::DeductFromInput(idx))
            }
            FeeStrategyStepByAddress::ReduceOutputAddress(addr) => {
                let pos = outputs
                    .keys()
                    .position(|k| k == addr)
                    .ok_or(FeeStrategyResolveError::OutputAddressNotFound(*addr))?;
                let idx =
                    u16::try_from(pos).map_err(|_| FeeStrategyResolveError::IndexOverflow {
                        kind: "output",
                        index: pos,
                    })?;
                Ok(AddressFundsFeeStrategyStep::ReduceOutput(idx))
            }
        }
    }
}

impl PlatformAddressWallet {
    /// Transfer credits between platform addresses.
    ///
    /// Input addresses can be specified explicitly or selected automatically
    /// from the account via [`InputSelection::Auto`]. When `platform_version`
    /// is `None`, the wallet's SDK version (`self.sdk.version()`) drives fee
    /// estimation and every version-keyed limit (`min_input_amount`,
    /// `max_address_inputs`) during auto-selection — the same source the UI
    /// preflight reads, so the submit gate and the spend path never diverge on
    /// a non-latest-pinned SDK. An explicit `Some(v)` is honored as given.
    ///
    /// `address_signer` produces ECDSA signatures for the input
    /// [`PlatformAddress`]es; the wallet itself holds no key material —
    /// callers supply a seed-backed, hardware, or FFI-trampoline signer.
    ///
    /// # When to use this vs `transfer_with_change_address`
    ///
    /// - `transfer()` — simple entry point with an **indexed**
    ///   [`AddressFundsFeeStrategy`]. Supports all three [`InputSelection`]
    ///   variants. Use when you can supply fee-strategy indices directly
    ///   against the canonical lex-sorted outputs map, or when you want
    ///   auto-selection.
    /// - [`Self::transfer_with_change_address`] — wrapper that takes an
    ///   **address-keyed** [`FeeStrategyByAddress`] and optionally routes
    ///   surplus from explicit inputs to a change output. Use when you want
    ///   to identify the fee-bearing row by address (the wrapper resolves to
    ///   indices after change-augmentation) and/or want the wallet to compute
    ///   the change amount from over-funded explicit inputs. Rejects
    ///   [`InputSelection::Auto`].
    ///
    /// # Invariant: `Σ inputs == Σ outputs`
    ///
    /// The protocol enforces strict equality. Responsibility for satisfying
    /// it depends on `input_selection`:
    ///
    /// - [`InputSelection::Auto`]: the wallet trims selected inputs to match
    ///   the output sum. No work for the caller. Supported fee strategies
    ///   under Auto: `[DeductFromInput(0)]` and `[ReduceOutput(0)]` only.
    /// - [`InputSelection::Explicit`] / [`InputSelection::ExplicitWithNonces`]:
    ///   **caller** must construct the inputs map such that the sum equals
    ///   `Σ outputs`. For automatic surplus routing to a change output, use
    ///   [`Self::transfer_with_change_address`] with
    ///   `output_change_address: Some(_)`.
    ///
    /// # Output order semantics
    ///
    /// Outputs are stored on-chain in `AddressFundsTransferTransitionV0` as a
    /// `BTreeMap<PlatformAddress, Credits>` — keyed by address, iterated in
    /// lexicographic order. This is also the index space resolved by the
    /// fee-strategy `ReduceOutput(i)`: index 0 is the lex-smallest output
    /// address, not the first one supplied by the caller. The parameter type
    /// `BTreeMap` is chosen to make this canonical ordering explicit at the
    /// type signature; duplicate destination addresses are structurally
    /// impossible.
    pub async fn transfer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        if outputs.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "Transfer requires at least one output address".to_string(),
            ));
        }

        // A transfer that names a `P2pqkh` address, as an input the caller
        // chose or as an output, is one a network without the address type
        // refuses, and its node refuses the nonce lookup of such an input
        // before that. Refused here, before anything is asked or built.
        // (The inputs automatic selection picks are held to the same answer
        // where it picks them.)
        if names_a_p2pqkh_address(&input_selection, &outputs) {
            self.require_p2pqkh_addresses_active(
                "the transfer names a P2PQKH address and was not built",
            )
            .await?;
        }

        // `proof_height` is the broadcast proof's committed block — the
        // height pin for the reconciled absolutes below. Transfer outputs
        // are recorded on-chain as `AddBalanceToAddress` DELTAS at that
        // height (a same-wallet output — e.g. a change address — is the
        // ADDR-09 double-count shape); the pin is what stops the sync from
        // re-applying them. See `reconcile_address_infos`.
        let (address_infos, proof_height) = match input_selection {
            InputSelection::Explicit(inputs) => {
                if inputs.is_empty() {
                    return Err(PlatformWalletError::AddressOperation(
                        "Transfer requires at least one input address".to_string(),
                    ));
                }
                self.sdk
                    .transfer_address_funds(inputs, outputs, fee_strategy, address_signer, None)
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::ExplicitWithNonces(inputs) => {
                if inputs.is_empty() {
                    return Err(PlatformWalletError::AddressOperation(
                        "Transfer requires at least one input address".to_string(),
                    ));
                }
                self.sdk
                    .transfer_address_funds_with_nonce(
                        inputs,
                        outputs,
                        fee_strategy,
                        address_signer,
                        None,
                    )
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::AutoForAmount(_) => {
                return Err(amount_selection_is_withdrawal_only());
            }
            InputSelection::Auto => {
                // Auto-select supports `[DeductFromInput(0)]` and `[ReduceOutput(0)]`;
                // any other shape must use `Explicit`.
                if !matches!(
                    fee_strategy.as_slice(),
                    [AddressFundsFeeStrategyStep::DeductFromInput(0)]
                        | [AddressFundsFeeStrategyStep::ReduceOutput(0)]
                ) {
                    return Err(PlatformWalletError::AddressOperation(
                        "InputSelection::Auto supports fee_strategy = [DeductFromInput(0)] \
                         or [ReduceOutput(0)]; for other strategies use InputSelection::Explicit"
                            .to_string(),
                    ));
                }
                // The caller's own version, when it gave one: automatic
                // selection asks the network before it takes the default.
                let inputs = self
                    .auto_select_inputs(
                        account_index,
                        &outputs,
                        &fee_strategy,
                        address_signer,
                        platform_version,
                    )
                    .await?;
                self.sdk
                    .transfer_address_funds(inputs, outputs, fee_strategy, address_signer, None)
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
        };

        // `transfer_address_funds` returns address info for the full
        // `inputs ∪ outputs` set, including external recipients the wallet
        // does not own — the shared seam filters those out, applies the
        // proof-attested balances pinned at `proof_height`, updates the
        // sync seed, and persists. The pin lets the next BLAST pass drop
        // the on-chain credit delta instead of re-applying it on top of
        // the absolute seed (ADDR-09).
        Ok(self
            .reconcile_address_infos(&address_infos, proof_height, "address transfer")
            .await)
    }

    /// Transfer credits with an address-keyed fee strategy and an optional
    /// "change address" override.
    ///
    /// # When to use
    ///
    /// Use this wrapper when you want to identify the fee-bearing row by
    /// [`PlatformAddress`] and/or want the wallet to compute a change output
    /// from over-funded explicit inputs. For [`InputSelection::Auto`] or
    /// index-based fee strategies, use [`Self::transfer`] directly — this
    /// wrapper rejects `Auto` because the auto-selector leaves no surplus
    /// to route as change.
    ///
    /// The fee-bearing row is identified by [`PlatformAddress`] rather than
    /// by index — the wrapper lowers [`FeeStrategyByAddress`] to the
    /// consensus [`AddressFundsFeeStrategy`] AFTER `user_outputs` has been
    /// augmented with the change row, so indexes always resolve against the
    /// final lex-ordered outputs map the signer will see. This eliminates a
    /// class of misrouting bugs where inserting a change address shifts the
    /// post-canonicalisation index of one or more user outputs.
    ///
    /// When `output_change_address` is `Some(change_addr)`, the wrapper adds
    /// a change output absorbing `Σ consumed − Σ user_outputs` so the
    /// `Σ inputs == Σ outputs` invariant holds. When `None`, the user
    /// outputs are forwarded as-is.
    ///
    /// Requires [`InputSelection::Explicit`] or
    /// [`InputSelection::ExplicitWithNonces`] — auto-selection trims inputs
    /// to a covering prefix (no residual to route as change) and
    /// address-keyed lowering needs the inputs map known up front. Callers
    /// who want auto-selection should use [`Self::transfer`] directly.
    ///
    /// Under `DeductFromInputAddress(_)` the caller MUST reserve fee
    /// headroom on the targeted input (i.e. its map value must be strictly
    /// below its on-chain balance by at least the estimated fee); otherwise
    /// the chain rejects the transition with `fee_fully_covered = false`.
    /// Under `ReduceOutputAddress(_)` callers may pass the full balances;
    /// the named output absorbs the fee.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::AddressOperation`] when:
    /// - `fee_strategy` is empty,
    /// - [`InputSelection::Auto`] is supplied,
    /// - `change_addr` collides with `user_outputs` or inputs,
    /// - `Σ inputs ≤ Σ user_outputs` (no surplus for change),
    /// - a fee-strategy step names an address not present in the resolved
    ///   inputs / outputs maps.
    #[allow(clippy::too_many_arguments)] // mirrors `transfer` plus the change-address override.
    pub async fn transfer_with_change_address<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        user_outputs: BTreeMap<PlatformAddress, Credits>,
        output_change_address: Option<PlatformAddress>,
        fee_strategy: FeeStrategyByAddress,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        if fee_strategy.0.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "fee_strategy must contain at least one step".to_string(),
            ));
        }

        // Auto is incompatible with this wrapper: the auto-selector trims
        // inputs to satisfy `Σ inputs == Σ outputs`, leaving no residual to
        // route to a change address; address-keyed fee resolution also
        // needs the inputs map known up-front.
        let inputs_for_resolve: BTreeMap<PlatformAddress, Credits> = match &input_selection {
            InputSelection::Explicit(inputs) => inputs.clone(),
            InputSelection::ExplicitWithNonces(inputs) => inputs
                .iter()
                .map(|(addr, (_nonce, credits))| (*addr, *credits))
                .collect(),
            InputSelection::AutoForAmount(_) => {
                return Err(amount_selection_is_withdrawal_only());
            }
            InputSelection::Auto => {
                return Err(PlatformWalletError::AddressOperation(
                    "transfer_with_change_address requires InputSelection::Explicit or \
                     ExplicitWithNonces — the auto-selector trims inputs to a covering \
                     prefix and has no concept of a residual to route to a change address; \
                     address-keyed fee strategy also needs the inputs map known up-front. \
                     Use `transfer` for Auto selection."
                        .to_string(),
                ));
            }
        };

        // Default to the wallet's SDK version (`self.sdk.version()`) — the
        // same network-floored, protocol-version-tracking accessor that
        // `transfer()` uses — rather than `LATEST_PLATFORM_VERSION`. This
        // wrapper rejects `InputSelection::Auto`, so the production Auto UI
        // never reaches it, but defaulting to LATEST here would still let the
        // change-augmentation / fee-headroom math size version-keyed values
        // (`min_output_amount`, `estimate_min_fee`) against a different
        // version than the submit gate on a non-latest-pinned SDK. Defending
        // in depth keeps both `transfer` entry points sizing every
        // version-keyed value against the SAME version. An explicit `Some(v)`
        // is honored as given.
        let version = platform_version.unwrap_or_else(|| self.sdk.version());

        let final_outputs = match output_change_address {
            Some(change_addr) => {
                validate_change_address(&change_addr, &user_outputs, inputs_for_resolve.keys())?;
                let input_sum = checked_sum_credits(inputs_for_resolve.values().copied())?;
                augment_outputs_with_change(user_outputs, change_addr, input_sum, version)?
            }
            None => user_outputs,
        };

        // Lower fee_strategy AFTER augmentation so indexes resolve against
        // the FINAL outputs map. Lowering before would cause the
        // misrouting this wrapper exists to prevent.
        let indexed_fee_strategy = fee_strategy.to_indexed(&inputs_for_resolve, &final_outputs)?;

        // Replicate the Auto path's ReduceOutput fee-headroom guard so callers
        // get a typed wallet-side rejection (and 3x safety-band warning)
        // instead of a generic chain-time `fee_fully_covered = false`. Covers
        // ALL `ReduceOutput(i)` steps since `to_indexed` can produce non-zero
        // indices; mirrors the Auto path's choice to guard outputs only.
        for step in indexed_fee_strategy.iter() {
            if let AddressFundsFeeStrategyStep::ReduceOutput(idx) = step {
                let target = final_outputs
                    .values()
                    .nth(*idx as usize)
                    .copied()
                    .unwrap_or(0);
                let estimated_fee = AddressFundsTransferTransition::estimate_min_fee(
                    inputs_for_resolve.len(),
                    final_outputs.len(),
                    version,
                );
                if target < estimated_fee {
                    return Err(PlatformWalletError::AddressOperation(format!(
                        "ReduceOutput target at index {} ({} credits) cannot absorb \
                         estimated fee ({} credits); raise that output or switch to \
                         DeductFromInput-based fee strategy",
                        idx, target, estimated_fee,
                    )));
                }
                const REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE: Credits = 3;
                let safe_threshold =
                    estimated_fee.saturating_mul(REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE);
                if target < safe_threshold {
                    tracing::warn!(
                        target_index = *idx,
                        target_amount = target,
                        estimated_fee,
                        safety_multiple = REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
                        tracking_issue = "platform#3040",
                        "[ReduceOutputAddress] target ({} credits) is within {}x of the \
                         static estimated fee ({} credits); chain-time fee may exceed the \
                         static estimate (platform#3040), risking on-chain rejection. \
                         Consider raising the target output or switching to \
                         DeductFromInputAddress.",
                        target,
                        REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
                        estimated_fee,
                    );
                }
            }
        }

        self.transfer(
            account_index,
            input_selection,
            final_outputs,
            indexed_fee_strategy,
            platform_version,
            address_signer,
        )
        .await
    }

    /// Dispatch to the strategy-specific selector. Returned map values are the
    /// **consumed amount per address**; protocol enforces `Σ inputs == Σ outputs`.
    /// Supported strategies: `[DeductFromInput(0)]`, `[ReduceOutput(0)]`.
    ///
    /// The candidates are the account's `P2pkh` addresses and those of its
    /// `P2pqkh` addresses that `address_signer` says it can sign for
    /// (`can_sign_with`); see [`auto_select_candidate_addresses`]. A `P2pqkh`
    /// address is spent with a key derived from the wallet's seed, which only
    /// a signer built for it holds
    /// ([`P2pqkhSeedSigner`](super::P2pqkhSeedSigner), by itself or inside a
    /// [`WithP2pqkhSigner`](super::WithP2pqkhSigner)): with any other signer
    /// none is a candidate and the selection is the one it was before these
    /// addresses existed.
    async fn auto_select_inputs<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        let total_output: Credits = saturating_sum_credits(outputs.values().copied());
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, outputs, address_signer, explicit_version)
            .await?;
        select_auto_inputs_within_limits(
            candidates,
            outputs,
            total_output,
            fee_strategy,
            &p2pqkh_key_types,
            platform_version,
        )
    }

    /// Inputs among the platform addresses of `account_index` that fund an address-funded
    /// identity create giving the new identity `amount` credits, under `[DeductFromInput(0)]`:
    /// they consume exactly `amount`, the first of them (the lowest address) keeps at least
    /// `fee_for_inputs(n)` of its balance for a selection of `n` inputs, the fee Drive takes from
    /// it, and the signed create is within the size a state transition may have, by
    /// `create_size(inputs, p2pqkh_key_types)` (each input with its full witness, the key type
    /// of each `P2pqkh` input given). `excluded` holds addresses that may not be inputs (the
    /// create's output).
    ///
    /// The candidates and their balances are those a transfer's automatic selection reads
    /// ([`Self::auto_select_inputs`]): the account's addresses `address_signer` can sign for,
    /// with their balances read from Platform. The selection is
    /// [`select_identity_funding_inputs_within_limits`]'s.
    pub(crate) async fn auto_select_identity_funding_inputs<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        amount: Credits,
        excluded: &BTreeMap<PlatformAddress, Credits>,
        fee_for_inputs: impl Fn(usize) -> Credits,
        create_size: impl Fn(
            &BTreeMap<PlatformAddress, Credits>,
            &BTreeMap<PlatformAddress, KeyType>,
        ) -> Result<usize, PlatformWalletError>,
        address_signer: &S,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, excluded, address_signer, None)
            .await?;
        select_identity_funding_inputs_within_limits(
            candidates,
            amount,
            fee_for_inputs,
            |selected| create_size(selected, &p2pqkh_key_types),
            &p2pqkh_key_types,
            platform_version,
        )
    }

    /// The addresses of `account_index` automatic selection may spend from with
    /// `address_signer`, and the key type of each `P2pqkh` one among them: the account's
    /// `P2pkh` addresses and those of its `P2pqkh` addresses the signer can sign for
    /// ([`auto_select_candidate_addresses`]), the `P2pqkh` ones only where their type can be
    /// used. Balances are not read here.
    ///
    /// `explicit_version` is the planning version the caller gave, if it gave one. The SDK may
    /// be asked for the network's protocol version, which brings an SDK that tracks the
    /// network up to it: a caller that plans at the SDK's version reads it after this.
    pub(super) async fn spendable_candidate_addresses<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<
        (
            BTreeSet<PlatformAddress>,
            BTreeMap<PlatformAddress, KeyType>,
        ),
        PlatformWalletError,
    > {
        let p2pkh_addresses = self.candidate_address_set(account_index).await?;
        // The account's `P2pqkh` addresses, each with its key type, which
        // decides the size of its witness. Copied out so the book's guard is
        // released before the caller's signer is asked anything (a signer
        // may read the wallet itself) and before the proof round-trip below.
        let p2pqkh_addresses = p2pqkh_addresses_of_account(&self.p2pqkh_book(), account_index);
        let (mut candidate_addresses, mut p2pqkh_key_types) =
            auto_select_candidate_addresses(p2pkh_addresses, p2pqkh_addresses, address_signer);

        // A `P2pqkh` address holds credits only from the protocol version that
        // brought the type. Below it there is nothing to find at one, and a
        // node that old refuses a lookup that names one, which would fail the
        // lookup of the `P2pkh` candidates with it. And a transition that
        // spends one can only be built by a client that has the type. So
        // they are candidates only when the caller's own version, if it
        // gave one, has the type, and the wallet uses its `P2pqkh` addresses
        // on this network (`p2pqkh_addresses_active`, which asks
        // `Sdk::can_use_protocol_version`): the SDK is not pinned below the
        // version, and no verified answer shows the network below it.
        //
        // That is the SDK's one answer, not a reading of its own version:
        // an unpinned SDK that has made no proved read yet is still at its
        // starting version, below the network's, and a wallet whose credits
        // are all at `P2pqkh` addresses would be told it holds none. A
        // failed probe fails the selection; it is not taken as "the network
        // has no such addresses".
        if let Some(since) = p2pqkh_candidates_since(&p2pqkh_key_types) {
            if explicit_version_is_below(explicit_version, since)
                || !self.p2pqkh_addresses_active().await?
            {
                candidate_addresses.retain(|address| !address.is_p2pqkh());
                p2pqkh_key_types.clear();
            }
        }

        Ok((candidate_addresses, p2pqkh_key_types))
    }

    /// The candidates of automatic selection, largest balance first, each an address of
    /// `account_index` `address_signer` can sign for and its balance as Platform proves it, with
    /// the key type of each `P2pqkh` one among them and the protocol version the selection is
    /// planned at. An address in `outputs` is no candidate. Refused with a typed diagnostic when
    /// none is left for a reason the caller can act on ([`detect_no_selectable_inputs`]).
    async fn auto_select_candidates<'v, S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        address_signer: &S,
        explicit_version: Option<&'v PlatformVersion>,
    ) -> Result<
        (
            AutoSelectCandidates,
            BTreeMap<PlatformAddress, KeyType>,
            &'v PlatformVersion,
        ),
        PlatformWalletError,
    > {
        // Candidate SET only — every candidate's BALANCE is read fresh from the
        // chain below, NOT from the account cache. Sizing auto-selection from
        // the cache was a past transfer bug: a freshly-loaded wallet whose
        // in-memory account was never hydrated with per-address credit balances
        // reports 0 for every address, so auto-selection found no candidates and
        // failed with "available 0 credits" — even though the same addresses
        // were on-chain funded (and withdrew fine, because `plan_withdrawal`
        // already sources balances from the chain). Reading the authoritative
        // on-chain balance here — the SAME `AddressInfo::fetch_many` proof query
        // the transfer spend path re-fetches and hard-checks — keeps the submit
        // gate and the spend path in lockstep and immune to a stale/zero cache.
        let (candidate_addresses, p2pqkh_key_types) = self
            .spendable_candidate_addresses(account_index, address_signer, explicit_version)
            .await?;

        // Single source of truth for the planning version: when the caller
        // pins an explicit `Some(v)` we honor it, but the default is the
        // wallet's SDK version (`self.sdk.version()`) — NOT
        // `LATEST_PLATFORM_VERSION`. This is the same network-floored,
        // protocol-version-tracking accessor that the UI preflight and the
        // `min_input_amount` / `min_output_amount` getters read, so the submit
        // gate and this spend path size every version-keyed value
        // (`min_input_amount`, `max_address_inputs`, and `estimate_min_fee`)
        // against the SAME version. Defaulting to LATEST here would let the
        // gate and the spend path diverge on a non-latest-pinned SDK.
        //
        // It is taken after the network was asked above: the answer brings
        // an SDK that tracks the network up to its version, so the limits
        // below (the size of a transition among them) are the network's and
        // not those of the SDK's starting version. A pinned SDK stays at
        // its version, and has no `P2pqkh` candidate left when that version
        // is below the type's.
        let platform_version = explicit_version.unwrap_or_else(|| self.sdk.version());
        let min_input_amount = platform_version
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount;

        // Read the authoritative on-chain balance for each candidate. An
        // address the proof reports as absent / missing (`None`) has no on-chain
        // balance and maps to 0, which the dust filter then drops. An account
        // with no derived addresses makes no batch, so an empty query never
        // hits the network — the empty balances fall through to the same
        // generic insufficient-balance error as before.
        //
        // A node answers for a limited number of addresses in one query, so
        // the candidates are asked for in batches of that many.
        let lookup_limit = platform_version.drive_abci.query.max_returned_elements as usize;
        let mut address_balances: Vec<(PlatformAddress, Credits)> = Vec::new();
        for batch in address_lookup_batches(candidate_addresses, lookup_limit) {
            let on_chain: dash_sdk::query_types::AddressInfos =
                AddressInfo::fetch_many(self.sdk.as_ref(), batch).await?;
            address_balances.extend(
                on_chain
                    .into_iter()
                    .map(|(address, info)| (address, info.map(|i| i.balance).unwrap_or(0))),
            );
        }
        let candidates = build_auto_select_candidates(
            address_balances.iter().copied(),
            outputs,
            min_input_amount,
        );

        // Classify empty-candidates failure into a typed diagnostic.
        if candidates.is_empty() {
            if let Some(err) = detect_no_selectable_inputs(
                address_balances.iter().copied(),
                outputs,
                min_input_amount,
            ) {
                return Err(err);
            }
        }

        Ok((candidates, p2pqkh_key_types, platform_version))
    }

    /// Simulate the fee strategy to determine how much additional balance
    /// the inputs need beyond the output amounts. Walks the strategy steps
    /// in order and returns the residual fee inputs must cover.
    fn estimate_fee_for_inputs(
        input_count: usize,
        output_count: usize,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        outputs: &BTreeMap<PlatformAddress, Credits>,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let total_fee = AddressFundsTransferTransition::estimate_min_fee(
            input_count,
            output_count,
            platform_version,
        );

        let mut remaining_fee = total_fee;
        let output_amounts: Vec<Credits> = outputs.values().copied().collect();

        for step in fee_strategy {
            if remaining_fee == 0 {
                break;
            }
            match step {
                AddressFundsFeeStrategyStep::ReduceOutput(index) => {
                    if let Some(&amount) = output_amounts.get(*index as usize) {
                        let reduction = remaining_fee.min(amount);
                        remaining_fee -= reduction;
                    }
                }
                AddressFundsFeeStrategyStep::DeductFromInput(_) => {
                    break;
                }
            }
        }

        remaining_fee
    }
}

/// A transfer's amount is the sum of its outputs, so the withdrawal-only
/// [`InputSelection::AutoForAmount`] has nothing to say here.
fn amount_selection_is_withdrawal_only() -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(
        "InputSelection::AutoForAmount is for withdrawals; a transfer takes its amount \
         from the outputs, so use InputSelection::Auto"
            .to_string(),
    )
}

/// Build the auto-selection candidate list: keep only addresses whose balance
/// reaches `min_input_amount`, drop any address that is also a destination
/// output (the protocol forbids the same address being both input and output),
/// then sort balance-descending so the selector picks the smallest covering
/// prefix.
fn build_auto_select_candidates<I>(
    address_balances: I,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    min_input_amount: Credits,
) -> Vec<(PlatformAddress, Credits)>
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let mut candidates: Vec<(PlatformAddress, Credits)> = address_balances
        .into_iter()
        .filter(|(addr, balance)| *balance >= min_input_amount && !outputs.contains_key(addr))
        .collect();
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    candidates
}

/// Enforce DPP's per-transition input cap on the FINAL Auto-selected input set.
///
/// DPP's `AddressFundsTransferTransition` v0 validator rejects the whole
/// transition when `inputs.len() > max_address_inputs` (16 on v2/v3) with
/// `TransitionOverMaxInputsError` — see `validate_structure` in
/// `address_funds/address_funds_transfer_transition/v0/state_transition_validation.rs`.
/// The Auto path produces exactly one input per selected address (the same map
/// `transfer` then signs), so an account whose covering prefix exceeds
/// `max_address_inputs` funded (≥ min_input) addresses would otherwise pass the
/// submit gate, sign, then deterministically fail structure validation.
///
/// We ERROR rather than auto-cap: capping would change the "cover the requested
/// output" contract (it would silently fund less than the caller asked for) and
/// is a product decision out of scope. The typed `AddressOperation` carries
/// consolidate/smaller-amount guidance, mirroring the withdrawal planner's
/// `reserve_withdrawal_fee_on_largest_input` input-count cap.
fn enforce_max_address_inputs(
    selected: &BTreeMap<PlatformAddress, Credits>,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    if selected.len() > max_address_inputs {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Too many funded addresses to cover this transfer at once: {} addresses are \
             needed but the protocol allows at most {} inputs per transfer. Consolidate \
             funds onto fewer addresses, or send a smaller amount.",
            selected.len(),
            max_address_inputs
        )));
    }
    Ok(())
}

/// The `P2pqkh` addresses of `account_index` in `book`, each with its key type.
///
/// Every one of them, whatever the book holds of its balance: an address the book holds as
/// empty, or holds no proven state for, is the one the wallet hands out to receive at, and
/// may have been paid since. The selection reads each candidate's balance from Platform and
/// drops the empty ones itself.
fn p2pqkh_addresses_of_account(
    book: &P2pqkhAddressBook,
    account_index: u32,
) -> Vec<(PlatformAddress, KeyType)> {
    book.records()
        .filter(|record| record.slot.branch.account_index == account_index)
        .map(|record| (record.address(), record.slot.branch.key_type))
        .collect()
}

/// The addresses automatic selection may spend from, given the account's `P2pkh` addresses,
/// its `P2pqkh` addresses and the transfer's signer, and the key type of each `P2pqkh` one
/// among them.
///
/// A `P2pqkh` address is a candidate when `signer` says it can sign for it.
///
/// The `P2pkh` addresses are all candidates, unasked, when the signer can sign for no
/// `P2pqkh` address: that is every signer from before these addresses existed, and their
/// selection stays what it was. A signer that does sign for `P2pqkh` addresses is asked about
/// each `P2pkh` address too, since it may hold no key of that kind (a
/// [`P2pqkhSeedSigner`](super::P2pqkhSeedSigner) by itself), and an input it cannot sign for
/// would fail the transfer after the selection was made.
fn auto_select_candidate_addresses<S: Signer<PlatformAddress>>(
    p2pkh_addresses: BTreeSet<PlatformAddress>,
    p2pqkh_addresses: Vec<(PlatformAddress, KeyType)>,
    signer: &S,
) -> (
    BTreeSet<PlatformAddress>,
    BTreeMap<PlatformAddress, KeyType>,
) {
    let p2pqkh_key_types: BTreeMap<PlatformAddress, KeyType> = p2pqkh_addresses
        .into_iter()
        .filter(|(address, _)| signer.can_sign_with(address))
        .collect();
    let mut candidates = if p2pqkh_key_types.is_empty() {
        p2pkh_addresses
    } else {
        p2pkh_addresses
            .into_iter()
            .filter(|address| signer.can_sign_with(address))
            .collect()
    };
    candidates.extend(p2pqkh_key_types.keys().copied());
    (candidates, p2pqkh_key_types)
}

/// Whether a transfer names a `P2pqkh` address before any input is selected for it: among the
/// inputs the caller chose, or among `outputs`.
fn names_a_p2pqkh_address(
    input_selection: &InputSelection,
    outputs: &BTreeMap<PlatformAddress, Credits>,
) -> bool {
    let among_inputs = match input_selection {
        InputSelection::Explicit(inputs) => inputs.keys().any(PlatformAddress::is_p2pqkh),
        InputSelection::ExplicitWithNonces(inputs) => inputs.keys().any(PlatformAddress::is_p2pqkh),
        InputSelection::Auto | InputSelection::AutoForAmount(_) => false,
    };
    among_inputs || outputs.keys().any(PlatformAddress::is_p2pqkh)
}

/// Whether the caller gave a planning version of its own that is below `since`, the protocol
/// version an address type exists from. Its own limit rules the type out whatever the
/// network runs; without one the network decides.
fn explicit_version_is_below(
    explicit_version: Option<&PlatformVersion>,
    since: ProtocolVersion,
) -> bool {
    explicit_version.is_some_and(|version| version.protocol_version < since)
}

/// The protocol version from which the `P2pqkh` candidates in `p2pqkh_key_types` can hold
/// credits (`PlatformAddress::initial_protocol_version`). `None` when there is none.
fn p2pqkh_candidates_since(
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Option<ProtocolVersion> {
    p2pqkh_key_types
        .keys()
        .map(PlatformAddress::initial_protocol_version)
        .max()
}

/// Selects the inputs of a transfer among `candidates` (address and balance, largest balance
/// first) by the selector of `fee_strategy`, within the two limits a transition has: the input
/// cap ([`enforce_max_address_inputs`]) and the size ([`enforce_max_transfer_size`]).
///
/// The selectors take the largest balances first, which is the fewest inputs but not always
/// the fewest bytes: a `P2pqkh` input is some fifty times the size of a `P2pkh` one, and an
/// SLH-DSA one half as large again as an ML-DSA-65 one. A selection that fits is returned as
/// the selector made it.
///
/// When it is too large, the selection that fits with the fewest inputs is returned
/// ([`smallest_selection_that_fits`]). Only when none of them covers the transfer and fits is
/// the transfer refused, with the refusal of the first selection, the one the wallet would have
/// preferred.
fn select_auto_inputs_within_limits(
    candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let select = |candidates: Vec<(PlatformAddress, Credits)>| {
        let selection = match fee_strategy {
            [AddressFundsFeeStrategyStep::DeductFromInput(0)] => select_inputs_deduct_from_input(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                platform_version,
            ),
            [AddressFundsFeeStrategyStep::ReduceOutput(0)] => select_inputs_reduce_output(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                platform_version,
            ),
            _ => Err(PlatformWalletError::AddressOperation(
                "auto_select_inputs supports fee_strategy = [DeductFromInput(0)] \
                 or [ReduceOutput(0)]; other shapes must use InputSelection::Explicit"
                    .to_string(),
            )),
        };
        // Gate the FINAL selected set against the DPP per-transition input cap.
        // This is the single chokepoint reached after BOTH the
        // `[DeductFromInput(0)]` and `[ReduceOutput(0)]` selectors, where
        // `selected.len()` equals the input count `transfer` will sign — so the
        // cap is enforced for every Auto fee-strategy shape.
        selection.and_then(|selected| {
            enforce_max_address_inputs(&selected, platform_version).map(|()| selected)
        })
    };
    let size_of = |selected: &BTreeMap<PlatformAddress, Credits>| {
        selected_transfer_size(
            selected,
            outputs,
            fee_strategy,
            p2pqkh_key_types,
            platform_version,
        )
    };

    // The selection the wallet prefers, and the only one made when it fits: a post-quantum
    // witness of several kilobytes reaches the size limit long before the input cap.
    let preferred = select(candidates.clone())?;
    let too_large = match transfer_size_refusal(&preferred, size_of(&preferred)?, platform_version)
    {
        None => return Ok(preferred),
        Some(refusal) => refusal,
    };
    let first_input_pays_the_fee = matches!(
        fee_strategy,
        [AddressFundsFeeStrategyStep::DeductFromInput(0)]
    );
    smallest_selection_that_fits(
        &candidates,
        total_output,
        first_input_pays_the_fee,
        p2pqkh_key_types,
        select,
        size_of,
        platform_version,
    )?
    .ok_or(too_large)
}

/// The selection, among those `select` makes from subsets of `candidates` (address and
/// balance, largest balance first), with the fewest inputs (the smallest of them, when several
/// have as few) whose signed size `size_of` gives is within the version's limit for a state
/// transition (`validate_state_transition_size`, `max_state_transition_size`). `None` when no
/// subset that covers `total_output` gives a selection that fits.
///
/// For a caller whose preferred selection, the largest balances first, is too large: the fewest
/// inputs are not always the fewest bytes, as a `P2pqkh` input is some fifty times the size of a
/// `P2pkh` one, and an SLH-DSA one half as large again as an ML-DSA-65 one.
///
/// Every selection that could fit is looked at. They are few enough: inputs of one kind (a
/// `P2pkh` address, or a `P2pqkh` address of one key type, `p2pqkh_key_types`) take the same
/// room, so of each kind only the largest balances are worth taking, and a selection is
/// described by how many of each kind it takes. When `first_input_pays_the_fee` (the fee
/// strategy `[DeductFromInput(0)]`, under which the fee comes out of the first input, the one
/// with the lowest address, which has to keep enough for it), that holds for the inputs after
/// the first, so each candidate is tried as the first, with only the addresses after it beside
/// it.
fn smallest_selection_that_fits(
    candidates: &[(PlatformAddress, Credits)],
    total_output: Credits,
    first_input_pays_the_fee: bool,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    select: impl Fn(
        AutoSelectCandidates,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError>,
    size_of: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> Result<usize, PlatformWalletError>,
    platform_version: &PlatformVersion,
) -> Result<Option<BTreeMap<PlatformAddress, Credits>>, PlatformWalletError> {
    // Under `[DeductFromInput(0)]` a larger balance is not always the better one to take: it
    // can be the address that sorts first and cannot pay. So each candidate in turn is taken as
    // the first input, with only the addresses after it beside it; among those, the larger
    // balance is again always the better one.
    let first_inputs: Vec<Option<(PlatformAddress, Credits)>> = if first_input_pays_the_fee {
        candidates.iter().copied().map(Some).collect()
    } else {
        vec![None]
    };
    let max_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    let mut looked_at: BTreeSet<Vec<PlatformAddress>> = BTreeSet::new();
    let mut best: Option<(usize, usize, BTreeMap<PlatformAddress, Credits>)> = None;
    for first in first_inputs {
        let beside: AutoSelectCandidates = match first {
            Some((first_address, _)) => candidates
                .iter()
                .filter(|(address, _)| *address > first_address)
                .copied()
                .collect(),
            None => candidates.to_vec(),
        };
        let kinds = candidates_by_witness_kind(beside, p2pqkh_key_types);
        let kind_sizes: Vec<usize> = kinds.iter().map(Vec::len).collect();
        let room = max_inputs.saturating_sub(usize::from(first.is_some()));
        for taken in counts_per_kind(&kind_sizes, room) {
            let mut subset: AutoSelectCandidates = first
                .into_iter()
                .chain(
                    kinds
                        .iter()
                        .zip(&taken)
                        .flat_map(|(kind, count)| kind[..*count].iter().copied()),
                )
                .collect();
            if saturating_sum_credits(subset.iter().map(|(_, balance)| *balance)) < total_output {
                continue;
            }
            // The order the selectors are handed their candidates in.
            subset.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
            // These candidates may not cover the transfer and its fee; others will.
            let Ok(selected) = select(subset) else {
                continue;
            };
            if !looked_at.insert(selected.keys().copied().collect()) {
                continue;
            }
            let size = size_of(&selected)?;
            if validate_state_transition_size(size as u64, platform_version).is_err() {
                continue;
            }
            let fewer_or_smaller = best
                .as_ref()
                .is_none_or(|(inputs, bytes, _)| (selected.len(), size) < (*inputs, *bytes));
            if fewer_or_smaller {
                best = Some((selected.len(), size, selected));
            }
        }
    }
    Ok(best.map(|(_, _, selected)| selected))
}

/// Candidates of automatic selection: each an address and its balance.
pub(super) type AutoSelectCandidates = Vec<(PlatformAddress, Credits)>;

/// `candidates` in groups of inputs that take the same room in a transition: the `P2pkh`
/// addresses, and the `P2pqkh` addresses of each key type. Each group keeps the order of
/// `candidates`, the largest balance first.
pub(super) fn candidates_by_witness_kind(
    candidates: AutoSelectCandidates,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Vec<AutoSelectCandidates> {
    let mut kinds: Vec<(Option<KeyType>, AutoSelectCandidates)> = Vec::new();
    for candidate in candidates {
        let key_type = p2pqkh_key_types.get(&candidate.0).copied();
        match kinds.iter_mut().find(|(kind, _)| *kind == key_type) {
            Some((_, group)) => group.push(candidate),
            None => kinds.push((key_type, vec![candidate])),
        }
    }
    kinds.into_iter().map(|(_, group)| group).collect()
}

/// Every way of taking some inputs of each kind, `kind_sizes` being how many each kind has,
/// with at most `max_inputs` in all: for each, how many of each kind.
pub(super) fn counts_per_kind(kind_sizes: &[usize], max_inputs: usize) -> Vec<Vec<usize>> {
    let mut all: Vec<Vec<usize>> = vec![Vec::new()];
    for kind_size in kind_sizes {
        all = all
            .into_iter()
            .flat_map(|taken| {
                let left = max_inputs.saturating_sub(taken.iter().sum());
                (0..=(*kind_size).min(left)).map(move |count| {
                    let mut taken = taken.clone();
                    taken.push(count);
                    taken
                })
            })
            .collect();
    }
    all
}

/// The size, in bytes, the signed transfer of `inputs` to `outputs` will have, when each
/// input is spent with its full witness: computed by serializing the transition with a
/// witness of the right size in place of each signature
/// (`AddressWitness::unsigned_placeholder`) in the format the signing path builds at
/// `platform_version` (`AddressFundsTransferTransition::from_inputs_with_witnesses`), so it is
/// the size dpp gives the transition and follows any change to its encoding. `p2pqkh_key_types` names the key type of each `P2pqkh`
/// input, which decides its witness.
///
/// The nonce of every input is taken at its largest, so the result is never below the
/// signed transition's size, and above it by at most four bytes per input.
///
/// `None` when an input has no witness whose size is known from the address: a `P2pqkh`
/// input missing from `p2pqkh_key_types`, or a `P2sh` or `P2pqsh` one.
fn transfer_size_with_full_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<Option<usize>, PlatformWalletError> {
    let Some(input_witnesses) = inputs
        .keys()
        .map(|address| {
            AddressWitness::unsigned_placeholder(address, p2pqkh_key_types.get(address).copied())
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    AddressFundsTransferTransition::from_inputs_with_witnesses(
        inputs
            .iter()
            .map(|(address, credits)| (*address, (AddressNonce::MAX, *credits)))
            .collect(),
        outputs.clone(),
        fee_strategy.to_vec(),
        input_witnesses,
        0,
        platform_version,
    )
    .and_then(|transition| transition.serialize_to_bytes())
    .map(|bytes| Some(bytes.len()))
    .map_err(|e| {
        PlatformWalletError::AddressOperation(format!(
            "could not work out the size of the transfer: {e}"
        ))
    })
}

/// Enforce the size a state transition may have on the FINAL Auto-selected input set.
///
/// The witness of a `P2pqkh` input carries a post-quantum public key and signature (5,261
/// bytes for ML-DSA-65), so a transfer reaches `max_state_transition_size` at about a dozen
/// such inputs, below the input cap ([`enforce_max_address_inputs`]). The SDK refuses a
/// signed transition above the limit before it sends it, so this check saves the signatures
/// and gives the caller a reason it can act on.
///
/// The size is that of the full witness, the one a
/// [`P2pqkhSeedSigner`](super::P2pqkhSeedSigner) makes. A signer of the caller's own that
/// leaves stored public keys out makes smaller witnesses, which this cannot know; such a
/// caller names its inputs ([`InputSelection::Explicit`]), which are not checked here.
///
/// As with the input cap, this errors and does not trim: fewer inputs would fund less than
/// the caller asked for.
#[cfg(test)]
fn enforce_max_transfer_size(
    selected: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let size = selected_transfer_size(
        selected,
        outputs,
        fee_strategy,
        p2pqkh_key_types,
        platform_version,
    )?;
    transfer_size_refusal(selected, size, platform_version).map_or(Ok(()), Err)
}

/// The size of the signed transfer of the selection `selected`
/// ([`transfer_size_with_full_witnesses`]).
fn selected_transfer_size(
    selected: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    transfer_size_with_full_witnesses(
        selected,
        outputs,
        fee_strategy,
        p2pqkh_key_types,
        platform_version,
    )?
    // Every candidate is a `P2pkh` address or a `P2pqkh` one whose key type was read with
    // it, so the selection holds no input of unknown size.
    .ok_or_else(|| {
        PlatformWalletError::AddressOperation(
            "Internal selection error: a selected input has no witness of a known size".to_string(),
        )
    })
}

/// The refusal of a transfer of `selected` whose signed size is `size` bytes, when that is
/// more than a transition may have. Decided by dpp's own rule for the size of a transition,
/// the one the SDK checks the signed bytes by before it sends them.
fn transfer_size_refusal(
    selected: &BTreeMap<PlatformAddress, Credits>,
    size: usize,
    platform_version: &PlatformVersion,
) -> Option<PlatformWalletError> {
    let too_large = validate_state_transition_size(size as u64, platform_version).err()?;
    let post_quantum = selected.keys().filter(|a| a.is_p2pqkh()).count();
    Some(PlatformWalletError::AddressOperation(format!(
        "The addresses needed to cover this transfer make a transition of {} bytes, \
         above the limit of {}: {post_quantum} of its {} inputs are post-quantum \
         addresses, whose witnesses are several kilobytes each. Consolidate funds onto \
         fewer addresses, or send a smaller amount.",
        too_large.actual_size_bytes(),
        too_large.max_size_bytes(),
        selected.len(),
    )))
}

/// Classify why no candidate survived the filter. Returns `None` when no
/// funded address exists at all (caller falls through to generic
/// insufficient-balance); otherwise returns the dominant failure shape.
/// When both apply, `OnlyOutputAddressesFunded` wins — rotating the receive
/// address is the typically more actionable fix.
fn detect_no_selectable_inputs<I>(
    address_balances: I,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    min_input_amount: Credits,
) -> Option<PlatformWalletError>
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let mut funded_outputs: Vec<PlatformAddress> = Vec::new();
    let mut sub_min_count: usize = 0;
    let mut sub_min_aggregate: Credits = 0;
    for (addr, balance) in address_balances {
        if balance >= min_input_amount {
            if outputs.contains_key(&addr) {
                funded_outputs.push(addr);
            }
        } else if balance > 0 {
            sub_min_count = sub_min_count.saturating_add(1);
            sub_min_aggregate = sub_min_aggregate.saturating_add(balance);
        }
    }
    if !funded_outputs.is_empty() {
        return Some(PlatformWalletError::OnlyOutputAddressesFunded {
            funded_outputs,
            sub_min_count,
            sub_min_aggregate,
            min_input_amount,
        });
    }
    if sub_min_count > 0 {
        return Some(PlatformWalletError::OnlyDustInputs {
            sub_min_count,
            sub_min_aggregate,
            min_input_amount,
        });
    }
    None
}

/// `[DeductFromInput(0)]` selector. Defensively re-sorts `candidates`
/// balance-descending before growing the covering prefix, so test and
/// future direct callers can pass any order without silently picking a
/// larger-than-needed prefix.
///
/// Produces an inputs map satisfying:
/// 1. `Σ selected.values() == total_output`.
/// 2. The `DeductFromInput(0)` fee target — the lex-smallest entry, which is
///    the `BTreeMap` index-0 — must keep `balance − consumed ≥ estimated_fee`
///    so drive can deduct the fee from its remaining balance (otherwise
///    `fee_fully_covered = false` and the transition is rejected).
///
/// Algorithm:
/// 1. Grow the prefix until `Σ balances ≥ total_output + estimated_fee`.
/// 2. Within that prefix, the lex-smallest entry is the fee target.
/// 3. Solve for `fee_target_consumed` in
///    `[max(min_input_amount, total_output − other_total),
///       fee_target_balance − estimated_fee]`. If the range is empty, extend
///    the prefix and retry; error out only when candidates are exhausted.
/// 4. Insert the fee target at its minimum consumption, then distribute the
///    remainder of `total_output` across the other prefix entries. Tail
///    consumptions below `min_input_amount` get folded back into the fee
///    target rather than producing a sub-minimum input.
/// 5. Defensive invariant checks.
fn select_inputs_deduct_from_input(
    candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    if !matches!(
        fee_strategy,
        [AddressFundsFeeStrategyStep::DeductFromInput(0)]
    ) {
        return Err(PlatformWalletError::AddressOperation(
            "select_inputs_deduct_from_input only supports fee_strategy = \
             [DeductFromInput(0)]; this is an internal helper — use \
             InputSelection::Explicit with PlatformAddressWallet::transfer for \
             other fee-strategy shapes"
                .to_string(),
        ));
    }
    let output_count = outputs.len();
    select_inputs_paying_the_fee_from_the_first_input(
        candidates,
        total_output,
        |input_count| {
            PlatformAddressWallet::estimate_fee_for_inputs(
                input_count,
                output_count,
                fee_strategy,
                outputs,
                platform_version,
            )
        },
        platform_version,
    )
}

/// The selector of [`select_inputs_deduct_from_input`] for any transition whose fee comes out of
/// its first input (the lowest address, the `BTreeMap` index 0) under `[DeductFromInput(0)]`:
/// inputs among `candidates` that consume exactly `total_output` credits, the first keeping at
/// least `fee_for_inputs(n)` of its balance for a selection of `n` inputs. A transfer prices the
/// fee with the transfer's estimate; an address-funded identity create with the identity
/// create's ([`select_identity_funding_inputs`]).
pub(crate) fn select_inputs_paying_the_fee_from_the_first_input(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    total_output: Credits,
    fee_for_inputs: impl Fn(usize) -> Credits,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    // Defensive sort: the prefix-grow loop assumes balance-descending order so
    // we pick the smallest covering prefix. Production callers pre-sort via
    // `build_auto_select_candidates`; this keeps direct test / future callers
    // from silently picking a worse prefix.
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));

    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    // Unsatisfiable: every input must be ≥ min_input_amount.
    if total_output < min_input_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Transfer amount {} is below the protocol minimum input amount {}; \
             a transfer cannot be split across inputs in a way that satisfies \
             the per-input minimum",
            total_output, min_input_amount,
        )));
    }

    let mut prefix: Vec<(PlatformAddress, Credits)> = Vec::new();
    let mut accumulated: Credits = 0;
    let mut last_estimated_fee: Credits = 0;
    let mut feasible: Option<(PlatformAddress, Credits, Credits, Credits)> = None;

    for (address, balance) in candidates {
        prefix.push((address, balance));
        accumulated = accumulated.saturating_add(balance);

        let estimated_fee = fee_for_inputs(prefix.len());
        last_estimated_fee = estimated_fee;
        let required = total_output.saturating_add(estimated_fee);

        if accumulated < required {
            continue;
        }

        let (fee_target_addr, fee_target_balance) = prefix
            .iter()
            .min_by_key(|(addr, _)| *addr)
            .copied()
            .expect("prefix is non-empty: we just pushed");

        let fee_target_max = fee_target_balance.saturating_sub(estimated_fee);
        // `accumulated` is the prefix Σ; subtracting the fee target gives Σ of peers.
        let other_total: Credits = accumulated.saturating_sub(fee_target_balance);
        let fee_target_min =
            std::cmp::max(min_input_amount, total_output.saturating_sub(other_total));

        if fee_target_min <= fee_target_max {
            feasible = Some((
                fee_target_addr,
                fee_target_balance,
                fee_target_min,
                estimated_fee,
            ));
            break;
        }
    }

    let Some((fee_target_addr, fee_target_balance, fee_target_min, estimated_fee)) = feasible
    else {
        let required_total = total_output.saturating_add(last_estimated_fee);
        if accumulated < required_total {
            return Err(PlatformWalletError::AddressOperation(format!(
                "Insufficient balance: available {} credits, required {} \
                 (outputs {} + estimated fee {}; [DeductFromInput(0)])",
                accumulated, required_total, total_output, last_estimated_fee,
            )));
        }
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot satisfy fee headroom: no covering prefix of the available inputs \
             leaves the lex-smallest entry with ≥ estimated fee {} of remaining balance \
             after consumption. Consider providing more inputs or using a different \
             fee strategy.",
            last_estimated_fee,
        )));
    };

    // Sub-minimum tail consumptions fold back into the fee target; the
    // post-Phase-4 recompute below resolves the final fee target consumption
    // against the *actual* selected input count (QA-004). The Phase-1
    // `estimated_fee` is intentionally shadowed below.
    let _ = estimated_fee;
    let mut selected: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let mut remaining = total_output.saturating_sub(fee_target_min);
    for (addr, bal) in prefix.iter() {
        if *addr == fee_target_addr {
            continue;
        }
        if remaining == 0 {
            break;
        }
        let tentative = (*bal).min(remaining);
        if tentative == 0 {
            continue;
        }
        if tentative < min_input_amount {
            // Sub-min residue folds into the fee target via the
            // post-Phase-4 recompute below; do not insert here.
            remaining = remaining.saturating_sub(tentative);
            continue;
        }
        selected.insert(*addr, tentative);
        remaining = remaining.saturating_sub(tentative);
    }

    // QA-004: Phase 1 estimates the fee against `prefix.len()`, but the
    // residue-fold above can leave `selected.len() < prefix.len()`. The
    // headroom recheck below uses the actual selected count's estimated
    // fee — over-estimating would reject feasible selections. If the
    // recomputed fee_target_min still fits within the recomputed
    // fee_target_max, keep going; otherwise we genuinely lack headroom.
    let selected_input_count = selected.len() + 1; // + fee target
    let estimated_fee = fee_for_inputs(selected_input_count);
    let other_total: Credits = selected.values().copied().sum();
    let fee_target_consumed =
        std::cmp::max(min_input_amount, total_output.saturating_sub(other_total));
    let fee_target_max = fee_target_balance.saturating_sub(estimated_fee);
    if fee_target_consumed > fee_target_max {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot satisfy fee headroom after Phase-4 fee recompute: fee-target \
             {fee_target_addr} would consume {fee_target_consumed} (balance \
             {fee_target_balance}, max {fee_target_max} after fee {estimated_fee})",
        )));
    }

    selected.insert(fee_target_addr, fee_target_consumed);

    // Defensive post-checks: a malformed Σ or misaligned fee target ships
    // a guaranteed-rejected transition. These invariants must hold in
    // release builds too, so they're real runtime checks rather than
    // debug_assert! (which compiles out in release).
    let inputs_sum: Credits = selected.values().copied().sum();
    if inputs_sum != total_output {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: Σ inputs ({inputs_sum}) != Σ outputs ({total_output})"
        )));
    }
    if selected.keys().next().copied() != Some(fee_target_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: fee target {fee_target_addr} is not the BTreeMap \
             index-0 (lex-smallest) entry; first entry is {:?}",
            selected.keys().next().map(|a| a.to_string()),
        )));
    }
    if fee_target_balance.saturating_sub(fee_target_consumed) < estimated_fee {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: fee target {fee_target_addr} retains {} after \
             consumption, below estimated fee {estimated_fee}",
            fee_target_balance.saturating_sub(fee_target_consumed),
        )));
    }

    Ok(selected)
}

/// Inputs among `candidates` (address and balance) that fund an address-funded identity create
/// with `amount` credits, the fee coming out of the first input (the lowest address) under
/// `[DeductFromInput(0)]`: it must keep at least `fee_for_inputs(n)` of its balance for a
/// selection of `n` inputs, as Drive checks the fee against what the first input has left.
///
/// The selection is the one a transfer's selector makes
/// ([`select_inputs_paying_the_fee_from_the_first_input`]): the largest balances, the lowest of
/// their addresses paying. When that address cannot keep the fee, each candidate in turn is
/// tried as the paying input, with only the addresses above it beside it, and the selection with
/// the fewest inputs is taken: an address that sorts first and cannot pay is then left out. A
/// selection holds at most `max_address_inputs` inputs. Refused with the first selection's
/// refusal when none covers the amount and the fee.
pub(crate) fn select_identity_funding_inputs(
    candidates: AutoSelectCandidates,
    amount: Credits,
    fee_for_inputs: impl Fn(usize) -> Credits,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let select = |candidates: AutoSelectCandidates| {
        select_inputs_paying_the_fee_from_the_first_input(
            candidates,
            amount,
            &fee_for_inputs,
            platform_version,
        )
        .and_then(|selected| {
            enforce_max_address_inputs(&selected, platform_version).map(|()| selected)
        })
    };
    let refusal = match select(candidates.clone()) {
        Ok(selected) => return Ok(selected),
        Err(refusal) => refusal,
    };
    let mut best: Option<BTreeMap<PlatformAddress, Credits>> = None;
    for (first, _) in &candidates {
        let beside: AutoSelectCandidates = candidates
            .iter()
            .filter(|(address, _)| address >= first)
            .copied()
            .collect();
        let Ok(selected) = select(beside) else {
            continue;
        };
        if best.as_ref().is_none_or(|best| selected.len() < best.len()) {
            best = Some(selected);
        }
    }
    best.ok_or(refusal)
}

/// [`select_identity_funding_inputs`], held to the size a state transition may have at
/// `platform_version` (`max_state_transition_size`) as well: `create_size` gives the size of the
/// signed identity create spending a selection (the identity's keys and their proofs of
/// possession, each input with its full witness, the output). The selection
/// [`select_identity_funding_inputs`] makes is returned when it fits. When it is too large, the
/// selection that fits with the fewest inputs is ([`smallest_selection_that_fits`], each
/// candidate tried as the paying input, the inputs grouped by the kind of their witness by
/// `p2pqkh_key_types`): a `P2pkh` input can take the place of a post-quantum one whose witness
/// is some fifty times larger. When none fits, it is refused as
/// [`PlatformWalletError::AddressOperation`], before anything is signed.
pub(crate) fn select_identity_funding_inputs_within_limits(
    candidates: AutoSelectCandidates,
    amount: Credits,
    fee_for_inputs: impl Fn(usize) -> Credits,
    create_size: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> Result<usize, PlatformWalletError>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let preferred = select_identity_funding_inputs(
        candidates.clone(),
        amount,
        &fee_for_inputs,
        platform_version,
    )?;
    let size = create_size(&preferred)?;
    let Err(too_large) = validate_state_transition_size(size as u64, platform_version) else {
        return Ok(preferred);
    };
    let post_quantum = preferred.keys().filter(|a| a.is_p2pqkh()).count();
    let refusal = PlatformWalletError::AddressOperation(format!(
        "The addresses needed to fund this identity make a registration of {} bytes, above \
         the limit of {}: {post_quantum} of its {} inputs are post-quantum addresses, whose \
         witnesses are several kilobytes each, beside the identity's keys and their proofs of \
         possession, and no other choice of addresses covers the amount and fits. The size is \
         an estimate with each input's full witness: naming the inputs yourself (explicit \
         inputs) takes addresses whose witnesses are smaller, for example ones whose public key \
         Platform already stores. Consolidate funds onto fewer addresses, or fund the identity \
         with a smaller amount.",
        too_large.actual_size_bytes(),
        too_large.max_size_bytes(),
        preferred.len(),
    ));
    let select = |candidates: AutoSelectCandidates| {
        select_inputs_paying_the_fee_from_the_first_input(
            candidates,
            amount,
            &fee_for_inputs,
            platform_version,
        )
        .and_then(|selected| {
            enforce_max_address_inputs(&selected, platform_version).map(|()| selected)
        })
    };
    smallest_selection_that_fits(
        &candidates,
        amount,
        true,
        p2pqkh_key_types,
        select,
        create_size,
        platform_version,
    )?
    .ok_or(refusal)
}

/// `[ReduceOutput(0)]` selector. Output 0 absorbs the fee at chain time, so
/// inputs only need to sum to `total_output` — no fee headroom on inputs.
///
/// Production callers feed candidates from `build_auto_select_candidates`,
/// which already drops sub-`min_input_amount` balances; the helper also
/// guards against direct test/future-caller invocations that skip the
/// pre-filter and would otherwise produce a sub-minimum prefix entry.
///
/// **Order invariant**: the trim logic assumes balance-descending order
/// so the smallest balance lands at the end of the prefix. The selector
/// defensively re-sorts the input — test and future direct callers can
/// pass candidates in any order without silently miscomputing the
/// donor-lift in Phase 3.
///
/// Algorithm:
/// 1. Grow the prefix until `Σ balances ≥ total_output`.
/// 2. Trim the last prefix entry by `surplus = Σ − total_output` so
///    `Σ inputs == Σ outputs`. Earlier entries stay at full balance.
/// 3. If the trim drops the last entry below `min_input_amount`, shift
///    consumption from a peer in **balance-descending donor order** (largest
///    peer first) to lift it back up while keeping the donor ≥
///    `min_input_amount`. Error out if no peer has the headroom.
/// 4. Estimate the fee for the chosen input count and verify
///    `output[0] ≥ estimated_fee`; otherwise the chain-time deduction would
///    leave the fee uncovered.
/// 5. Defensive invariant checks.
fn select_inputs_reduce_output(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    // Defensive sort: the Phase-2 trim and Phase-3 donor-lift both rely on
    // balance-descending order so the smallest balance lands last. Production
    // callers already pre-sort via `build_auto_select_candidates`, but direct
    // test / future callers would otherwise silently misbehave.
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    if !matches!(fee_strategy, [AddressFundsFeeStrategyStep::ReduceOutput(0)]) {
        return Err(PlatformWalletError::AddressOperation(
            "select_inputs_reduce_output only supports fee_strategy = \
             [ReduceOutput(0)]; this is an internal helper — use \
             InputSelection::Explicit with PlatformAddressWallet::transfer for \
             other fee-strategy shapes"
                .to_string(),
        ));
    }

    let output_count = outputs.len();
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    if total_output < min_input_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Transfer amount {} is below the protocol minimum input amount {}; \
             a transfer cannot be split across inputs in a way that satisfies \
             the per-input minimum",
            total_output, min_input_amount,
        )));
    }

    let mut prefix: Vec<(PlatformAddress, Credits)> = Vec::new();
    let mut accumulated: Credits = 0;
    for (address, balance) in candidates {
        prefix.push((address, balance));
        accumulated = accumulated.saturating_add(balance);
        if accumulated >= total_output {
            break;
        }
    }

    if accumulated < total_output {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Insufficient balance: available {} credits, required {} \
             (outputs sum; [ReduceOutput(0)] absorbs the fee from output 0)",
            accumulated, total_output,
        )));
    }

    // Module-internal guard for direct test/future-caller invocations;
    // production callers pre-filter via `build_auto_select_candidates`.
    if let Some((bad_addr, bad_balance)) = prefix
        .iter()
        .find(|(_, balance)| *balance < min_input_amount)
    {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Candidate {bad_addr} has balance {bad_balance} below \
             min_input_amount {min_input_amount}; callers must pre-filter via \
             build_auto_select_candidates before invoking the selector",
        )));
    }

    // Phase 2: every prefix entry consumes its full balance except the last,
    // which absorbs the surplus.
    let mut selected: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let surplus = accumulated - total_output;
    let last_index = prefix.len() - 1;
    for (i, (addr, balance)) in prefix.iter().enumerate() {
        let consumed = if i == last_index {
            balance.saturating_sub(surplus)
        } else {
            *balance
        };
        selected.insert(*addr, consumed);
    }

    // Donor must keep ≥ `min_input_amount` itself, so its balance must reach
    // `min_input_amount + shift`. Pick the largest peer first — that is the
    // peer most likely to retain enough headroom after donating. We re-sort
    // here rather than rely on caller order to keep the donor invariant
    // local to this block.
    let last_addr = prefix[last_index].0;
    let last_consumed = selected[&last_addr];
    if last_consumed < min_input_amount && prefix.len() > 1 {
        let shift = min_input_amount - last_consumed;
        let donor_threshold = min_input_amount.saturating_add(shift);
        let mut donor_candidates: Vec<&(PlatformAddress, Credits)> = prefix
            .iter()
            .filter(|(addr, _)| *addr != last_addr)
            .collect();
        donor_candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
        let donor_addr = donor_candidates
            .into_iter()
            .find(|(_, balance)| *balance >= donor_threshold)
            .map(|(addr, _)| *addr);
        let Some(donor_addr) = donor_addr else {
            return Err(PlatformWalletError::AddressOperation(format!(
                "Cannot satisfy per-input minimum: trimming the last input to \
                 {} (below {}) and no peer has ≥ {} of headroom to redistribute",
                last_consumed, min_input_amount, donor_threshold,
            )));
        };
        let donor_consumed = selected[&donor_addr];
        selected.insert(donor_addr, donor_consumed.saturating_sub(shift));
        selected.insert(last_addr, last_consumed.saturating_add(shift));
    }

    // TODO(platform#3040): replace with chain-time fee API. Static estimate
    // can be ~2.3x below chain-time, leaving small `output[0]` at risk.
    let estimated_fee = PlatformAddressWallet::estimate_fee_for_inputs(
        selected.len(),
        output_count,
        fee_strategy,
        outputs,
        platform_version,
    );
    let output_0 = outputs.values().next().copied().unwrap_or(0);
    if output_0 < estimated_fee {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Output 0 ({} credits) cannot absorb estimated fee ({} credits) \
             under [ReduceOutput(0)]; raise output 0 or use a different fee strategy",
            output_0, estimated_fee,
        )));
    }

    // TODO(platform#3040): drop the heuristic 3x safety band once chain-time
    // fee API lands; current ~2.3x observed gap is not a proven boundary.
    const REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE: Credits = 3;
    let safe_threshold = estimated_fee.saturating_mul(REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE);
    if output_0 < safe_threshold {
        tracing::warn!(
            output_0,
            estimated_fee,
            safety_multiple = REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
            tracking_issue = "platform#3040",
            "[ReduceOutput(0)] output 0 ({} credits) is within {}x of the static estimated \
             fee ({} credits); chain-time fee may exceed the static estimate (platform#3040), \
             risking on-chain rejection. Consider raising output 0 or switching to \
             [DeductFromInput(0)].",
            output_0,
            REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
            estimated_fee,
        );
    }

    let inputs_sum: Credits = selected.values().copied().sum();
    if inputs_sum != total_output {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: Σ inputs ({inputs_sum}) != Σ outputs ({total_output})"
        )));
    }

    Ok(selected)
}

/// Reject `change_addr` collisions before the chain does: the protocol
/// errors deterministically when a transition has the same address as
/// both input and output, and silently merging into a caller-declared
/// output would mask a destination amount. Called at every
/// `transfer_with_change_address` entry that has the inputs map in scope.
fn validate_change_address<'a, I>(
    change_addr: &PlatformAddress,
    user_outputs: &BTreeMap<PlatformAddress, Credits>,
    inputs: I,
) -> Result<(), PlatformWalletError>
where
    I: IntoIterator<Item = &'a PlatformAddress>,
{
    if user_outputs.contains_key(change_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address {change_addr:?} already appears in user_outputs; \
             refusing to silently merge a change-output amount into a caller-declared \
             output. Pick a fresh change_addr.",
        )));
    }
    if inputs.into_iter().any(|addr| addr == change_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address {change_addr:?} also appears in the input map; \
             the protocol rejects transitions where the same address is both input \
             and output. Pick a fresh change_addr.",
        )));
    }
    Ok(())
}

/// Augment `user_outputs` with an explicit change output absorbing the
/// surplus `Σ inputs − Σ user_outputs`. Caller MUST invoke
/// [`validate_change_address`] first to rule out collisions; this fn
/// re-checks the user_outputs side defensively, rejects the no-surplus
/// case, and rejects residuals below the protocol per-output minimum
/// (`OutputBelowMinimumError`, code 10810).
fn augment_outputs_with_change(
    mut user_outputs: BTreeMap<PlatformAddress, Credits>,
    change_addr: PlatformAddress,
    input_sum: Credits,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    if user_outputs.contains_key(&change_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address {change_addr:?} already appears in user_outputs; \
             refusing to silently merge a change-output amount into a caller-declared \
             output. Pick a fresh change_addr.",
        )));
    }
    let user_output_sum: Credits = saturating_sum_credits(user_outputs.values().copied());
    if input_sum <= user_output_sum {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address: Some(_) requires Σ inputs ({input_sum}) > \
             Σ user_outputs ({user_output_sum}); no surplus to route as change. \
             Drop output_change_address or grow the input map.",
        )));
    }
    let change_amount = input_sum.saturating_sub(user_output_sum);
    let min_output_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_output_amount;
    if change_amount < min_output_amount {
        return Err(PlatformWalletError::ChangeBelowMinimumOutput {
            change_amount,
            min_output_amount,
        });
    }
    user_outputs.insert(change_addr, change_amount);
    Ok(user_outputs)
}

#[cfg(test)]
mod auto_select_tests {
    use super::*;
    use dpp::address_funds::AddressWitness;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::StateTransitionStructureValidation;
    use dpp::version::LATEST_PLATFORM_VERSION;
    fn p2pkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    /// A transfer target the latest protocol version may credit: from protocol version 16 a
    /// P2PKH or a P2SH address may not be paid to.
    fn p2pqkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pqkh([byte; 32])
    }

    fn outputs_for(target: PlatformAddress, amount: Credits) -> BTreeMap<PlatformAddress, Credits> {
        std::iter::once((target, amount)).collect()
    }

    /// Feed a selector result into dpp's `validate_structure` to confirm the
    /// transition is shape-valid. Uses zero nonces and dummy P2PKH witnesses.
    fn assert_selection_validates(
        selected: &BTreeMap<PlatformAddress, Credits>,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: Vec<AddressFundsFeeStrategyStep>,
        platform_version: &PlatformVersion,
    ) {
        let inputs = selected
            .iter()
            .map(|(addr, amount)| (*addr, (0u32, *amount)))
            .collect();
        let input_witnesses = (0..selected.len())
            .map(|_| AddressWitness::P2pkh {
                signature: vec![0u8; 65].into(),
            })
            .collect();
        let transition = AddressFundsTransferTransitionV0 {
            inputs,
            outputs: outputs.clone(),
            fee_strategy,
            user_fee_increase: 0,
            input_witnesses,
        };
        let result = transition.validate_structure(platform_version);
        assert!(
            result.is_valid(),
            "validate_structure rejected the selection: {:?}",
            result.errors,
        );
    }

    /// One address with a large balance, output amount well below it →
    /// `selected[addr] == total_output` (NOT full balance, NOT `total_output + fee`).
    /// Fee comes from the address's remaining balance via `DeductFromInput(0)`.
    #[test]
    fn single_input_oversized_balance_trims_to_output_amount() {
        let addr = p2pkh(0x11);
        let target = p2pqkh(0x22);
        let outputs = outputs_for(target, 10_000_000);
        let total_output = 10_000_000u64;
        let candidates = vec![(addr, 100_000_000u64)];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let pv = LATEST_PLATFORM_VERSION;

        let selected =
            select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect("selection");

        assert_eq!(selected.get(&addr), Some(&10_000_000));
        let input_sum: Credits = selected.values().sum();
        assert_eq!(input_sum, outputs.values().copied().sum::<Credits>());

        assert_selection_validates(&selected, &outputs, fee_strategy, pv);
    }

    /// Balance-descending input — the order `auto_select_inputs` supplies —
    /// with a single largest balance covering `total_output + fee` produces a
    /// 1-input map.
    #[test]
    fn descending_order_picks_single_largest_when_sufficient() {
        let addr_small = p2pkh(0x01);
        let addr_large = p2pkh(0xFE);
        let target = p2pqkh(0xCC);
        let total_output = 30_000_000u64;
        let outputs = outputs_for(target, total_output);
        let candidates = vec![(addr_large, 100_000_000), (addr_small, 5_000_000)];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let pv = LATEST_PLATFORM_VERSION;

        let selected =
            select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect("selection");

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[&addr_large], total_output);

        assert_selection_validates(&selected, &outputs, fee_strategy, pv);
    }

    /// Protocol-level proof: the inputs map a naive selector would produce
    /// for `(20M, 50M)` / `total_output = 30M` / `[DeductFromInput(0)]`
    /// (`{addr_a: 20M, addr_b: 10M}`), when fed to
    /// `deduct_fee_from_outputs_or_remaining_balance_of_inputs`, returns
    /// `fee_fully_covered = false` — drive's `validate_fees_of_event` would
    /// reject the transition. The fixed selector retains `min_input_amount`
    /// at addr_a so the fee deduction has headroom.
    #[test]
    fn pre_fix_buggy_selector_output_is_rejected_by_protocol_fee_deduction() {
        use dpp::address_funds::fee_strategy::deduct_fee_from_inputs_and_outputs::deduct_fee_from_outputs_or_remaining_balance_of_inputs;
        use dpp::prelude::AddressNonce;

        let addr_a = p2pkh(0x01);
        let addr_b = p2pkh(0x02);
        let target = p2pqkh(0xFF);
        let total_output = 30_000_000u64;
        let addr_a_balance = 20_000_000u64;
        let addr_b_balance = 50_000_000u64;
        let outputs = outputs_for(target, total_output);
        let fee_strategy: AddressFundsFeeStrategy =
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let pv = LATEST_PLATFORM_VERSION;

        let mut buggy_inputs_consumed: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        buggy_inputs_consumed.insert(addr_a, 20_000_000);
        buggy_inputs_consumed.insert(addr_b, 10_000_000);

        let mut input_current_balances: BTreeMap<PlatformAddress, (AddressNonce, Credits)> =
            BTreeMap::new();
        input_current_balances.insert(addr_a, (0, addr_a_balance - 20_000_000));
        input_current_balances.insert(addr_b, (0, addr_b_balance - 10_000_000));

        let fee: Credits = 1_000_000;
        let added_to_outputs: BTreeMap<PlatformAddress, Credits> = outputs.clone();

        let result = deduct_fee_from_outputs_or_remaining_balance_of_inputs(
            input_current_balances.clone(),
            added_to_outputs,
            &fee_strategy,
            fee,
            pv,
        )
        .expect("deduction call must succeed (rejection is via fee_fully_covered)");

        assert!(
            !result.fee_fully_covered,
            "Pre-fix selector's output must be rejected by the protocol's fee deduction"
        );
        assert!(addr_b_balance - 10_000_000 >= fee);

        // Cross-check: the fixed selector at the same fixture produces a
        // map drive's fee deduction accepts. The defensive
        // balance-descending sort (QA-003) puts addr_b first; addr_b alone
        // covers `total_output + fee`, so the single-input prefix
        // `{addr_b: 30_000_000}` is what the fixed selector ships, and
        // addr_b retains 20M of headroom for the fee.
        let fixed = select_inputs_deduct_from_input(
            vec![(addr_a, addr_a_balance), (addr_b, addr_b_balance)],
            &outputs,
            total_output,
            &fee_strategy,
            pv,
        )
        .expect("fixed selector");
        assert_eq!(fixed.get(&addr_b), Some(&total_output));
        assert!(!fixed.contains_key(&addr_a));
        assert_selection_validates(&fixed, &outputs, fee_strategy, pv);
    }

    /// Phase 1 covers `total_output + fee` but the lex-smallest entry has no
    /// headroom for the fee. Selection must error out rather than ship a
    /// transition the validator will reject.
    ///
    /// Fixture: the lex-smallest address has a balance below `min_input + fee`
    /// (so its `fee_target_min` saturates to `min_input` while
    /// `fee_target_max = balance − fee` is below that), and the larger peer
    /// undershoots covering alone — together they cover, but the
    /// lex-smallest entry cannot retain `estimated_fee` after consumption.
    #[test]
    fn fee_headroom_violation_errors() {
        let addr_tiny = p2pkh(0x01); // lex-smallest → fee target after the prefix grows
        let addr_b = p2pkh(0xA0);
        let target = p2pkh(0x99);
        let pv = LATEST_PLATFORM_VERSION;

        let total_output = 30_000_000u64;
        // addr_b alone undershoots `total_output + fee_1in ≈ 36.5M`, so the
        // prefix must include addr_tiny.
        let addr_b_balance = 35_000_000u64;
        // addr_tiny < fee_1in + min_input ≈ 6.6M → no fee headroom after the
        // sub-min-floor consumption.
        let addr_tiny_balance = 6_000_000u64;
        let outputs = outputs_for(target, total_output);
        let candidates = vec![(addr_tiny, addr_tiny_balance), (addr_b, addr_b_balance)];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

        let err =
            select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect_err("expected fee-headroom error");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(msg.contains("Cannot satisfy fee headroom"), "got {msg:?}");
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }

    /// Tail entry's tentative consumption falls below `min_input_amount`. The
    /// selector folds the residue back into the fee target so every shipped
    /// input ≥ `min_input_amount`.
    #[test]
    fn non_fee_target_below_min_input_redistributes() {
        let addr_x = p2pkh(0x01); // lex-smallest → fee target
        let addr_y = p2pkh(0x02); // sub-min peer; folds into fee target
        let addr_z = p2pkh(0x03); // large peer; absorbs the bulk
        let target = p2pqkh(0x99);
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        // Fixture (numbers chosen against fee schedule `500_000*N + 6_000_000`):
        // - prefix [x] (acc 10M) doesn't cover 10.5M (=4M+fee_1in).
        // - prefix [x,y] (acc 10.08M) doesn't cover 11M (=4M+fee_2in).
        // - prefix [x,y,z] (acc 12.08M) covers 11.5M.
        // - Phase 4: y's tentative=80k folds into fee target; z absorbs 2M.
        let total_output = 4_000_000u64;
        let addr_x_balance = 10_000_000u64;
        let addr_y_balance = 80_000u64; // below min_input_amount (100_000)
        let addr_z_balance = 2_000_000u64;
        let outputs = outputs_for(target, total_output);
        let candidates = vec![
            (addr_x, addr_x_balance),
            (addr_y, addr_y_balance),
            (addr_z, addr_z_balance),
        ];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

        let selected =
            select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect("redistribute path must reach Ok");

        for (addr, amount) in selected.iter() {
            assert!(*amount >= min_input, "{addr} consumes {amount}");
        }
        assert!(
            !selected.contains_key(&addr_y),
            "sub-min y must be folded out"
        );
        let input_sum: Credits = selected.values().sum();
        assert_eq!(input_sum, total_output);

        assert_selection_validates(&selected, &outputs, fee_strategy, pv);
    }

    /// QA-004: Phase 1 sizes `estimated_fee` against `prefix.len()`, but the
    /// residue-fold can leave `selected.len() < prefix.len()`. The post-Phase-4
    /// recompute against the *actual* selected count must use the smaller fee
    /// — otherwise feasible selections get falsely rejected as
    /// "Cannot satisfy fee headroom".
    ///
    /// Fixture: 3-entry prefix; the middle sub-min entry folds into the fee
    /// target, so `selected = {fee_target, addr_z}` has len 2. The Phase-1
    /// fee_3in would over-bound the fee target's headroom; the post-Phase-4
    /// recompute with fee_2in must succeed.
    #[test]
    fn fee_recompute_after_residue_fold_succeeds() {
        let addr_x = p2pkh(0x01); // lex-smallest → fee target
        let addr_y = p2pkh(0x02); // sub-min residue, folds away
        let addr_z = p2pkh(0x03); // peer
        let target = p2pqkh(0x99);
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        // Numbers: same shape as `non_fee_target_below_min_input_redistributes`
        // — prefix [x,y,z] is needed by Phase-1 fee_3in, but final selected
        // is {x,z} so fee_2in applies. Both paths converge here because the
        // headroom is large; this asserts no false rejection.
        let total_output = 4_000_000u64;
        let candidates = vec![
            (addr_x, 10_000_000u64),
            (addr_y, 80_000u64), // < min_input → folds into fee target
            (addr_z, 2_000_000u64),
        ];
        let outputs = outputs_for(target, total_output);
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

        let selected =
            select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect("post-Phase-4 fee recompute must accept the selection");

        assert_eq!(selected.len(), 2, "y folded into fee target");
        assert!(!selected.contains_key(&addr_y));
        for (addr, amount) in &selected {
            assert!(*amount >= min_input, "{addr} consumes {amount}");
        }
        assert_eq!(selected.values().copied().sum::<Credits>(), total_output);
        assert_selection_validates(&selected, &outputs, fee_strategy, pv);
    }

    /// QA-001: an address that is also a destination output must be excluded
    /// from auto-selection candidates, even when it is the only address with
    /// sufficient balance. Otherwise the protocol would reject the transition
    /// with `Output address cannot also be an input address`.
    #[test]
    fn auto_select_inputs_excludes_output_addresses() {
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        let addr_a = p2pkh(0xA1);
        let addr_b = p2pkh(0xB2);
        let outputs = outputs_for(addr_a, min_input);

        let address_balances = vec![(addr_a, min_input * 3), (addr_b, min_input / 2)];
        let candidates =
            build_auto_select_candidates(address_balances.clone(), &outputs, min_input);
        assert!(candidates.is_empty(), "got {candidates:?}");

        let no_outputs = BTreeMap::new();
        let with_self_spend =
            build_auto_select_candidates(address_balances, &no_outputs, min_input);
        assert_eq!(with_self_spend, vec![(addr_a, min_input * 3)]);
    }

    /// Empty candidate list → error rather than panic / silent zero-input transition.
    #[test]
    fn no_candidates_errors() {
        let target = p2pkh(0x55);
        let outputs = outputs_for(target, 1_000_000);
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let pv = LATEST_PLATFORM_VERSION;

        let err =
            select_inputs_deduct_from_input(Vec::new(), &outputs, 1_000_000, &fee_strategy, pv)
                .expect_err("expected error for empty candidates");
        assert!(matches!(err, PlatformWalletError::AddressOperation(_)));
    }

    /// A covering input set larger than `max_address_inputs` must NOT be
    /// shippable: DPP's v0 validator rejects the whole transition with
    /// `TransitionOverMaxInputsError` once `inputs.len()` exceeds the cap. The
    /// Auto path uses one input per selected address, so the
    /// `enforce_max_address_inputs` gate (called in `auto_select_inputs` after
    /// the selector returns) must surface this as a typed "too many inputs"
    /// error rather than letting `transfer` sign a guaranteed-rejected
    /// transition. Mirrors withdrawal's `plan_more_than_max_inputs_cant_fund`.
    /// We build the final selected map directly (one input per address, one
    /// more than the cap) since the gate operates on the post-selection set.
    #[test]
    fn auto_select_more_than_max_inputs_cant_fund() {
        let pv = LATEST_PLATFORM_VERSION;
        let max_inputs = pv.dpp.state_transitions.max_address_inputs as usize;

        // One input per address, one more than the cap. The amounts are
        // irrelevant to the count cap — only `selected.len()` matters.
        let mut selected: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        for i in 0..=max_inputs {
            selected.insert(p2pkh(i as u8), 1_000_000u64);
        }
        assert_eq!(
            selected.len(),
            max_inputs + 1,
            "test setup: must hold one more input than the cap"
        );

        let err = enforce_max_address_inputs(&selected, pv)
            .expect_err("more than max_address_inputs selected inputs must not be fundable");
        match err {
            PlatformWalletError::AddressOperation(msg) => assert!(
                msg.contains("at most") && msg.contains("inputs"),
                "expected a too-many-inputs message, got: {msg}"
            ),
            other => panic!("expected AddressOperation too-many-inputs, got {other:?}"),
        }

        // Exactly at the cap must pass the gate (boundary check).
        let mut at_cap: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        for i in 0..max_inputs {
            at_cap.insert(p2pkh(i as u8), 1_000_000u64);
        }
        assert_eq!(at_cap.len(), max_inputs);
        enforce_max_address_inputs(&at_cap, pv)
            .expect("an input set exactly at the cap must be allowed");
    }

    /// `total_output < min_input_amount` is unsatisfiable. The selector must
    /// reject upfront with a descriptive error.
    #[test]
    fn total_output_below_min_input_amount_errors() {
        let addr = p2pkh(0x10);
        let target = p2pkh(0x90);
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
        let total_output = min_input - 1;
        let outputs = outputs_for(target, total_output);
        let candidates = vec![(addr, 100_000_000)];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

        let err =
            select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect_err("expected below-min-input error");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(
                    msg.contains("below the protocol minimum input amount"),
                    "{msg:?}"
                );
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }

    /// Single input fully covers `total_output`; the input is trimmed to
    /// `total_output` (no fee headroom on inputs — output 0 absorbs the fee
    /// at chain time).
    #[test]
    fn reduce_output_happy_path_single_input() {
        let addr = p2pkh(0x11);
        let target = p2pqkh(0x22);
        let total_output = 10_000_000u64;
        let outputs = outputs_for(target, total_output);
        let candidates = vec![(addr, 100_000_000u64)];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];
        let pv = LATEST_PLATFORM_VERSION;

        let selected =
            select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect("selection");

        assert_eq!(selected.get(&addr), Some(&total_output));
        let input_sum: Credits = selected.values().sum();
        assert_eq!(input_sum, total_output);

        assert_selection_validates(&selected, &outputs, fee_strategy, pv);
    }

    /// Detector returns `OnlyOutputAddressesFunded` when every funded address
    /// is also a destination, and `OnlyDustInputs` when every funded balance
    /// is below `min_input_amount`. When both shapes apply simultaneously,
    /// the address-collision signal wins (more actionable fix).
    #[test]
    fn detect_no_selectable_inputs_classifies_failure_shape() {
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        let addr_out = p2pkh(0xC3);
        let addr_dust = p2pkh(0xD4);
        let outputs = outputs_for(addr_out, min_input);

        // Output-collision only.
        let collision_only = [(addr_out, min_input * 5)];
        match detect_no_selectable_inputs(collision_only.iter().copied(), &outputs, min_input)
            .expect("collision case")
        {
            PlatformWalletError::OnlyOutputAddressesFunded {
                funded_outputs,
                sub_min_count,
                sub_min_aggregate,
                min_input_amount,
            } => {
                assert_eq!(funded_outputs, vec![addr_out]);
                assert_eq!(sub_min_count, 0);
                assert_eq!(sub_min_aggregate, 0);
                assert_eq!(min_input_amount, min_input);
            }
            other => panic!("expected OnlyOutputAddressesFunded, got {other:?}"),
        }

        // Dust only.
        let no_outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        let dust_only = [(addr_dust, min_input / 3)];
        match detect_no_selectable_inputs(dust_only.iter().copied(), &no_outputs, min_input)
            .expect("dust case")
        {
            PlatformWalletError::OnlyDustInputs {
                sub_min_count,
                sub_min_aggregate,
                min_input_amount,
            } => {
                assert_eq!(sub_min_count, 1);
                assert_eq!(sub_min_aggregate, min_input / 3);
                assert_eq!(min_input_amount, min_input);
            }
            other => panic!("expected OnlyDustInputs, got {other:?}"),
        }

        // Both: collision wins, dust info is preserved as auxiliary fields.
        let both = [(addr_out, min_input * 5), (addr_dust, min_input / 3)];
        match detect_no_selectable_inputs(both.iter().copied(), &outputs, min_input)
            .expect("combined case")
        {
            PlatformWalletError::OnlyOutputAddressesFunded {
                funded_outputs,
                sub_min_count,
                sub_min_aggregate,
                ..
            } => {
                assert_eq!(funded_outputs, vec![addr_out]);
                assert_eq!(sub_min_count, 1);
                assert_eq!(sub_min_aggregate, min_input / 3);
            }
            other => panic!("expected OnlyOutputAddressesFunded, got {other:?}"),
        }

        // No funded address → None (caller falls through to insufficient-balance).
        let no_funds = [(addr_out, 0u64), (addr_dust, 0u64)];
        assert!(
            detect_no_selectable_inputs(no_funds.iter().copied(), &outputs, min_input).is_none()
        );
    }

    /// PA-001b: the change-address override must add exactly one extra output
    /// absorbing `Σ inputs − Σ user_outputs`, leaving `Σ inputs == Σ outputs`
    /// so the protocol's structural invariant still holds.
    #[test]
    fn augment_outputs_with_change_adds_residual_output() {
        let user_target = p2pkh(0x22);
        let change_addr = p2pkh(0x33);
        let user_outputs = outputs_for(user_target, 5_000_000);
        let pv = LATEST_PLATFORM_VERSION;
        let outputs = augment_outputs_with_change(user_outputs, change_addr, 60_000_000, pv)
            .expect("augment");
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs.get(&user_target), Some(&5_000_000));
        assert_eq!(
            outputs.get(&change_addr),
            Some(&55_000_000),
            "change output must absorb exactly the surplus"
        );
        let output_sum: Credits = outputs.values().sum();
        assert_eq!(
            output_sum, 60_000_000,
            "Σ outputs must equal input sum (Σ inputs == Σ outputs invariant)"
        );
    }

    /// PA-001b: the override must reject a `change_addr` that already appears
    /// in the caller's user outputs to prevent a silent merge.
    #[test]
    fn augment_outputs_with_change_rejects_duplicate_address() {
        let target = p2pkh(0x44);
        let user_outputs = outputs_for(target, 5_000_000);
        let pv = LATEST_PLATFORM_VERSION;
        let err = augment_outputs_with_change(user_outputs, target, 60_000_000, pv)
            .expect_err("change_addr equal to user output must be rejected");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(
                    msg.contains("already appears in user_outputs"),
                    "unexpected message: {msg}"
                );
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }

    /// PA-001b: when `Σ user_outputs ≥ Σ inputs` there is no surplus to route.
    /// The wrapper must reject rather than emit a zero-credit (or underflowing)
    /// change output.
    #[test]
    fn augment_outputs_with_change_rejects_no_surplus() {
        let target = p2pkh(0x55);
        let change_addr = p2pkh(0x66);
        let user_outputs = outputs_for(target, 60_000_000);
        let pv = LATEST_PLATFORM_VERSION;
        let err = augment_outputs_with_change(user_outputs, change_addr, 60_000_000, pv)
            .expect_err("equal sums must be rejected: nothing to route as change");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(msg.contains("no surplus"), "unexpected message: {msg}");
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }

    /// QA-001: residual in the `(0, min_output_amount)` band must be rejected
    /// before the chain does (`OutputBelowMinimumError`, code 10810). The
    /// existing tests cover residual=0 (no-surplus) and residual=55M (well
    /// above min); this fills the gap in the middle.
    #[test]
    fn augment_outputs_with_change_rejects_sub_minimum_residual() {
        let target = p2pkh(0x77);
        let change_addr = p2pkh(0x88);
        let pv = LATEST_PLATFORM_VERSION;
        let min_output = pv.dpp.state_transitions.address_funds.min_output_amount;
        // Pick a residual strictly between 0 and min_output_amount.
        let residual = min_output - 1;
        let user_output_amount = 5_000_000u64;
        let user_outputs = outputs_for(target, user_output_amount);
        let input_sum = user_output_amount + residual;

        let err = augment_outputs_with_change(user_outputs, change_addr, input_sum, pv)
            .expect_err("sub-min residual must be rejected pre-broadcast");
        match err {
            PlatformWalletError::ChangeBelowMinimumOutput {
                change_amount,
                min_output_amount,
            } => {
                assert_eq!(change_amount, residual);
                assert_eq!(min_output_amount, min_output);
            }
            other => panic!("expected ChangeBelowMinimumOutput, got {other:?}"),
        }
    }

    /// `validate_change_address` rejects collisions with user_outputs OR
    /// the input map; otherwise it accepts.
    #[test]
    fn validate_change_address_rejects_both_collision_shapes() {
        let target = p2pkh(0xAA);
        let input = p2pkh(0xBB);
        let other = p2pkh(0xCC);
        let user_outputs = outputs_for(target, 5_000_000);
        let input_keys = std::iter::once(&input);

        // Collision with user_outputs.
        let err = validate_change_address(&target, &user_outputs, input_keys.clone())
            .expect_err("user_outputs collision");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(msg.contains("already appears in user_outputs"), "{msg}");
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }

        // Collision with inputs.
        let err = validate_change_address(&input, &user_outputs, input_keys.clone())
            .expect_err("input collision");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(msg.contains("also appears in the input map"), "{msg}");
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }

        // Fresh address — accepted.
        validate_change_address(&other, &user_outputs, input_keys)
            .expect("fresh change_addr must validate");
    }

    /// `[ReduceOutput(0)]` Phase 3 success: two-input prefix where the trim
    /// drops the last entry below `min_input_amount` and the donor has the
    /// headroom to lift it back. Verifies the shift lands both entries
    /// exactly at min_input and the donor's remaining consumption stays
    /// ≥ min_input.
    #[test]
    fn reduce_output_phase3_donor_lift_success() {
        let addr_a = p2pkh(0xA1); // larger balance → donor
        let addr_b = p2pkh(0xB2); // smaller balance → last (gets trimmed)
        let target = p2pqkh(0x99);
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        // candidates are caller-supplied in balance-descending order.
        // total_output leaves only 10_000 on the last entry after trim,
        // forcing Phase 3 donor lift up to `min_input`.
        let addr_a_balance = 109_000_000u64;
        let addr_b_balance = min_input; // exactly min_input
        let total_output = addr_a_balance + min_input - 90_000;
        let outputs = outputs_for(target, total_output);
        let candidates = vec![(addr_a, addr_a_balance), (addr_b, addr_b_balance)];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];

        let selected =
            select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect("Phase 3 donor lift must succeed");

        // Both entries end exactly at expected post-shift values.
        let consumed_a = selected[&addr_a];
        let consumed_b = selected[&addr_b];
        assert_eq!(consumed_b, min_input, "last lifted back to min_input");
        assert_eq!(
            consumed_a,
            addr_a_balance - 90_000,
            "donor consumes its balance minus the shift"
        );
        let input_sum: Credits = selected.values().sum();
        assert_eq!(input_sum, total_output, "Σ inputs == total_output");

        assert_selection_validates(&selected, &outputs, fee_strategy, pv);
    }

    /// `[ReduceOutput(0)]` Phase 3 failure: trim drops the last entry below
    /// `min_input_amount` and no peer has the headroom to donate. The
    /// selector must error out rather than ship a sub-minimum input.
    #[test]
    fn reduce_output_phase3_redistribution_fails_when_no_donor() {
        let addr_a = p2pkh(0x01); // donor candidate (only peer); exactly min_input → no headroom
        let addr_b = p2pkh(0x02); // last entry, gets trimmed below min_input
        let target = p2pkh(0x99);
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        // Both candidates have exactly min_input balance. Prefix covers
        // total_output by including both; the trim drops addr_b below
        // min_input and addr_a (min_input == 100_000) cannot give any
        // positive amount without dropping below min_input itself.
        let addr_a_balance = min_input;
        let addr_b_balance = min_input;
        let total_output = min_input + (min_input / 10); // 110_000: requires both inputs
        let outputs = outputs_for(target, total_output);
        let candidates = vec![(addr_a, addr_a_balance), (addr_b, addr_b_balance)];
        let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];

        let err =
            select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect_err("no donor with headroom — must error");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(
                    msg.contains("Cannot satisfy per-input minimum"),
                    "unexpected message: {msg}"
                );
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }

    /// `[ReduceOutput(0)]` Phase 1 failure: aggregate candidate balance is
    /// below `total_output`. The selector must reject with the
    /// insufficient-balance diagnostic.
    #[test]
    fn reduce_output_phase1_insufficient_aggregate_balance() {
        let addr_a = p2pkh(0x01);
        let addr_b = p2pkh(0x02);
        let target = p2pkh(0x99);
        let pv = LATEST_PLATFORM_VERSION;
        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

        let candidates = vec![(addr_a, min_input), (addr_b, min_input)];
        let total_output = min_input * 3; // > Σ balances (= 2 * min_input)
        let outputs = outputs_for(target, total_output);
        let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];

        let err =
            select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
                .expect_err("aggregate balance below total_output — must error");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(
                    msg.contains("Insufficient balance"),
                    "unexpected message: {msg}"
                );
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }

    /// Build a `PlatformAddressWallet` wired with a stub asset-lock manager
    /// for tests that short-circuit before any I/O. The asset-lock manager
    /// is constructed but never exercised — the rejection arms under test
    /// fire before any of its methods are called.
    fn build_short_circuit_wallet() -> crate::wallet::platform_addresses::PlatformAddressWallet {
        use crate::broadcaster::SpvBroadcaster;
        use crate::events::PlatformEventManager;
        use crate::spv::SpvRuntime;
        use crate::wallet::asset_lock::manager::AssetLockManager;
        use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
        use crate::wallet::platform_addresses::PlatformAddressWallet;
        use std::sync::Arc;
        use tokio::sync::{Notify, RwLock};

        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let wallet_manager = Arc::new(RwLock::new(key_wallet_manager::WalletManager::new(
            sdk.network,
        )));
        let persister = WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence));
        let event_manager = Arc::new(PlatformEventManager::new(Vec::new()));
        let spv = Arc::new(SpvRuntime::new(Arc::clone(&wallet_manager), event_manager));
        let broadcaster = Arc::new(SpvBroadcaster::new(spv));
        let asset_locks = Arc::new(AssetLockManager::new(
            Arc::clone(&sdk),
            Arc::clone(&wallet_manager),
            [0u8; 32],
            Arc::new(Notify::new()),
            broadcaster,
            persister.clone(),
        ));
        PlatformAddressWallet::new_unbound(sdk, wallet_manager, [0u8; 32], asset_locks, persister)
    }

    /// CMT-007: `transfer_with_change_address` must reject
    /// `InputSelection::Auto` before doing any I/O. The rejection happens
    /// in the wrapper's own match arm, well before any wallet-manager or
    /// broadcaster method is touched.
    #[tokio::test]
    async fn transfer_with_change_address_rejects_auto_selection() {
        let wallet = build_short_circuit_wallet();
        let signer = NullSigner;
        let target = p2pkh(0x77);
        let outputs: BTreeMap<PlatformAddress, Credits> = outputs_for(target, 10_000_000);
        let change_addr = p2pkh(0x88);
        let fee_strategy = FeeStrategyByAddress::reduce_output(target);

        let err = wallet
            .transfer_with_change_address(
                0,
                InputSelection::Auto,
                outputs,
                Some(change_addr),
                fee_strategy,
                None,
                &signer,
            )
            .await
            .expect_err("Auto + Some(change_addr) must error");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(
                    msg.contains("InputSelection::Explicit"),
                    "unexpected message: {msg}"
                );
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn should_refuse_the_withdrawal_only_amount_selection_in_a_transfer() {
        let wallet = build_short_circuit_wallet();
        let signer = NullSigner;
        let outputs: BTreeMap<PlatformAddress, Credits> = outputs_for(p2pkh(0x77), 10_000_000);

        let err = wallet
            .transfer(
                0,
                InputSelection::AutoForAmount(10_000_000),
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                None,
                &signer,
            )
            .await
            .expect_err("a transfer takes its amount from the outputs");

        assert!(
            matches!(err, PlatformWalletError::InvalidParameter(_)),
            "expected InvalidParameter, got {err:?}"
        );
    }

    /// Smoke test for the standard `transfer_with_change_address` entry: a
    /// `BTreeMap` of user outputs reaches the "Auto + Some(change_addr)"
    /// rejection arm without any I/O. Pins the public-API parameter type.
    #[tokio::test]
    async fn transfer_with_change_address_accepts_btreemap_outputs() {
        let wallet = build_short_circuit_wallet();
        let signer = NullSigner;
        let target = p2pkh(0x77);
        let outputs: BTreeMap<PlatformAddress, Credits> = outputs_for(target, 10_000_000);
        let change_addr = p2pkh(0x88);
        let fee_strategy = FeeStrategyByAddress::reduce_output(target);

        let err = wallet
            .transfer_with_change_address(
                0,
                InputSelection::Auto,
                outputs,
                Some(change_addr),
                fee_strategy,
                None,
                &signer,
            )
            .await
            .expect_err("Auto + Some(change_addr) must error");
        assert!(matches!(err, PlatformWalletError::AddressOperation(_)));
    }

    // The `inputs ∪ outputs` translation (external-recipient filtering,
    // missing-info-as-zero) now lives in the shared reconciliation seam —
    // see `build_entries_drops_unresolved_and_zeroes_missing_info` in
    // `provider.rs`.

    /// Signer used only by tests that exercise paths which short-circuit
    /// before any signing happens. Never produces a signature.
    #[derive(Debug)]
    pub(super) struct NullSigner;

    #[async_trait::async_trait]
    impl dpp::identity::signer::Signer<PlatformAddress> for NullSigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            unreachable!("NullSigner used by a test path that should short-circuit before signing")
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
            unreachable!("NullSigner used by a test path that should short-circuit before signing")
        }

        fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
            false
        }
    }

    // -- FeeStrategyByAddress::to_indexed -----------------------------------

    /// Build a 3-row outputs map keyed by `addrs[0..3]` (assumed lex-ordered
    /// by the caller). Values are arbitrary, only the keys matter for index
    /// resolution.
    fn three_output_map(addrs: [PlatformAddress; 3]) -> BTreeMap<PlatformAddress, Credits> {
        let mut m = BTreeMap::new();
        m.insert(addrs[0], 100);
        m.insert(addrs[1], 200);
        m.insert(addrs[2], 300);
        m
    }

    fn three_input_map(addrs: [PlatformAddress; 3]) -> BTreeMap<PlatformAddress, Credits> {
        let mut m = BTreeMap::new();
        m.insert(addrs[0], 10);
        m.insert(addrs[1], 20);
        m.insert(addrs[2], 30);
        m
    }

    #[test]
    fn reduce_output_resolves_smallest_to_index_zero() {
        let a = p2pkh(0x01);
        let b = p2pkh(0x02);
        let c = p2pkh(0x03);
        let outputs = three_output_map([a, b, c]);
        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

        let indexed = FeeStrategyByAddress::reduce_output(a)
            .to_indexed(&inputs, &outputs)
            .expect("resolve");
        assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);
    }

    #[test]
    fn reduce_output_resolves_middle_to_correct_index() {
        let a = p2pkh(0x01);
        let b = p2pkh(0x02);
        let c = p2pkh(0x03);
        let outputs = three_output_map([a, b, c]);
        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

        let indexed = FeeStrategyByAddress::reduce_output(b)
            .to_indexed(&inputs, &outputs)
            .expect("resolve");
        assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(1)]);
    }

    #[test]
    fn reduce_output_resolves_largest_to_last_index() {
        let a = p2pkh(0x01);
        let b = p2pkh(0x02);
        let c = p2pkh(0x03);
        let outputs = three_output_map([a, b, c]);
        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

        let indexed = FeeStrategyByAddress::reduce_output(c)
            .to_indexed(&inputs, &outputs)
            .expect("resolve");
        assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(2)]);
    }

    #[test]
    fn deduct_from_input_resolves_at_each_position() {
        let a = p2pkh(0x10);
        let b = p2pkh(0x20);
        let c = p2pkh(0x30);
        let inputs = three_input_map([a, b, c]);
        let outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

        let cases = [(a, 0u16), (b, 1u16), (c, 2u16)];
        for (addr, expected) in cases {
            let indexed = FeeStrategyByAddress::deduct_from_input(addr)
                .to_indexed(&inputs, &outputs)
                .expect("resolve");
            assert_eq!(
                indexed,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(expected)]
            );
        }
    }

    #[test]
    fn multi_step_resolves_each_independently() {
        let in_a = p2pkh(0x10);
        let in_b = p2pkh(0x20);
        let out_a = p2pkh(0x40);
        let out_b = p2pkh(0x50);
        let inputs = {
            let mut m = BTreeMap::new();
            m.insert(in_a, 10u64);
            m.insert(in_b, 20u64);
            m
        };
        let outputs = {
            let mut m = BTreeMap::new();
            m.insert(out_a, 100u64);
            m.insert(out_b, 200u64);
            m
        };

        let strategy = FeeStrategyByAddress(vec![
            FeeStrategyStepByAddress::DeductFromInputAddress(in_b),
            FeeStrategyStepByAddress::ReduceOutputAddress(out_b),
        ]);
        let indexed = strategy.to_indexed(&inputs, &outputs).expect("resolve");
        assert_eq!(
            indexed,
            vec![
                AddressFundsFeeStrategyStep::DeductFromInput(1),
                AddressFundsFeeStrategyStep::ReduceOutput(1),
            ]
        );
    }

    #[test]
    fn unknown_input_address_yields_input_not_found() {
        let known = p2pkh(0x10);
        let unknown = p2pkh(0xFF);
        let mut inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        inputs.insert(known, 10);
        let outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

        let err = FeeStrategyByAddress::deduct_from_input(unknown)
            .to_indexed(&inputs, &outputs)
            .expect_err("must fail");
        assert!(matches!(
            err,
            FeeStrategyResolveError::InputAddressNotFound(addr) if addr == unknown
        ));
    }

    #[test]
    fn unknown_output_address_yields_output_not_found() {
        let known = p2pkh(0x40);
        let unknown = p2pkh(0xFF);
        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        let mut outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        outputs.insert(known, 100);

        let err = FeeStrategyByAddress::reduce_output(unknown)
            .to_indexed(&inputs, &outputs)
            .expect_err("must fail");
        assert!(matches!(
            err,
            FeeStrategyResolveError::OutputAddressNotFound(addr) if addr == unknown
        ));
    }

    /// Regression: with `user_outputs = { 0x02, 0x03 }` and a lex-smaller
    /// change address `0x01` inserted by augmentation, a fee strategy
    /// targeting `0x03` must resolve to index **2**, not 1. The pre-refactor
    /// indexed API silently produced index 1 (caller's pre-augmentation
    /// position), misrouting the fee. The address-keyed API resolves against
    /// the final outputs map and produces index 2.
    #[test]
    fn reduce_output_handles_non_zero_index_shift_after_augmentation() {
        let change = p2pkh(0x01);
        let user_a = p2pkh(0x02);
        let user_b = p2pkh(0x03);

        // Final outputs as seen by the signer (post-augmentation).
        let mut final_outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        final_outputs.insert(change, 50);
        final_outputs.insert(user_a, 100);
        final_outputs.insert(user_b, 200);

        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

        let indexed = FeeStrategyByAddress::reduce_output(user_b)
            .to_indexed(&inputs, &final_outputs)
            .expect("resolve");
        assert_eq!(
            indexed,
            vec![AddressFundsFeeStrategyStep::ReduceOutput(2)],
            "user_b is at index 2 of the post-augmentation lex order, not 1"
        );
    }

    /// The old wrapper rejected `[ReduceOutput(0)]` when the change address
    /// was lex-smaller than every user output, because it assumed the index
    /// referred to the caller's mental model rather than the final map. With
    /// the address-keyed API this is now a legitimate, supported call:
    /// targeting the change row by address resolves to whatever index it
    /// occupies in the final outputs map.
    #[test]
    fn reduce_output_targeting_lex_smallest_change_address_is_allowed() {
        let change = p2pkh(0x01);
        let user_a = p2pkh(0x02);
        let user_b = p2pkh(0x03);

        let mut final_outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        final_outputs.insert(change, 50);
        final_outputs.insert(user_a, 100);
        final_outputs.insert(user_b, 200);

        let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

        let indexed = FeeStrategyByAddress::reduce_output(change)
            .to_indexed(&inputs, &final_outputs)
            .expect("resolve must succeed; old heuristic is gone");
        assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);
    }

    /// CMT-003: when the wrapper resolves `ReduceOutputAddress` to an output
    /// row whose amount is below the static `estimated_fee`, it must reject
    /// pre-broadcast with a typed `AddressOperation` error rather than letting
    /// the chain refuse it with a generic `fee_fully_covered = false`.
    #[tokio::test]
    async fn transfer_with_change_address_rejects_sub_fee_reduce_output_target() {
        let wallet = build_short_circuit_wallet();
        let signer = NullSigner;
        let target = p2pkh(0x77);
        let input_addr = p2pkh(0x11);
        // Target output amount well below `estimate_min_fee(1, 1, _)`
        // (≈6.5M credits): the guard must fire.
        let outputs = outputs_for(target, 100_000);
        let mut inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
        inputs.insert(input_addr, 100_000);
        let fee_strategy = FeeStrategyByAddress::reduce_output(target);

        let err = wallet
            .transfer_with_change_address(
                0,
                InputSelection::Explicit(inputs),
                outputs,
                None,
                fee_strategy,
                None,
                &signer,
            )
            .await
            .expect_err("sub-fee ReduceOutput target must be rejected");
        match err {
            PlatformWalletError::AddressOperation(msg) => {
                assert!(
                    msg.contains("cannot absorb estimated fee"),
                    "unexpected message: {msg}"
                );
                assert!(
                    msg.contains("ReduceOutput target at index"),
                    "unexpected message: {msg}"
                );
            }
            other => panic!("expected AddressOperation, got {other:?}"),
        }
    }
}

/// The selection of an address-funded identity create's inputs: the fee comes out of the first
/// input, which must keep it.
#[cfg(test)]
mod identity_funding_selection_tests {
    use super::*;
    use crate::wallet::identity::network::{
        identity_create_size_for_inputs, identity_funding_fee_for_inputs, new_identity_keys,
    };
    use dpp::identity::IdentityPublicKey;
    use dpp::version::LATEST_PLATFORM_VERSION;
    use key_wallet::Network;

    const DASH: Credits = 100_000_000_000;

    fn p2pkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    fn p2pqkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pqkh([byte; 32])
    }

    /// The four `ML_DSA_65` keys a new identity registers at the latest protocol version.
    fn new_identitys_keys() -> Vec<IdentityPublicKey> {
        new_identity_keys(
            &[0x5A; 64],
            Network::Testnet,
            0,
            LATEST_PLATFORM_VERSION.protocol_version,
        )
        .expect("keys")
        .keys
        .into_iter()
        .map(|key| key.key)
        .collect()
    }

    /// Nine ML-DSA-65 addresses of 1,000,000,000 credits and a P2PKH one of 990,000,000, for an
    /// identity of 8,500,000,000 credits registering the four `ML_DSA_65` keys of a new
    /// identity: the nine largest balances cover it, but the keys with their proofs of
    /// possession and nine ML-DSA-65 witnesses make a registration above 65,535 bytes. Eight of
    /// them and the P2PKH address cover it too and fit, the P2PKH address keeping the fee, so
    /// that selection is taken, before anything is signed.
    #[test]
    fn should_take_a_p2pkh_input_for_a_post_quantum_one_when_the_registration_would_not_fit() {
        let latest = LATEST_PLATFORM_VERSION;
        let keys = new_identitys_keys();
        let fee_for_inputs =
            identity_funding_fee_for_inputs(&keys, false, 0, latest.protocol_version)
                .expect("the fees");
        let create_size = identity_create_size_for_inputs(&keys, None, 0);
        let ml_dsa: Vec<PlatformAddress> = (1..=9).map(p2pqkh).collect();
        let key_types: BTreeMap<PlatformAddress, KeyType> = ml_dsa
            .iter()
            .map(|address| (*address, KeyType::ML_DSA_65))
            .collect();
        let mut candidates: AutoSelectCandidates = ml_dsa
            .iter()
            .map(|address| (*address, 1_000_000_000))
            .collect();
        candidates.push((p2pkh(1), 990_000_000));
        let amount = 8_500_000_000;
        let limit = latest.system_limits.max_state_transition_size as usize;

        let preferred =
            select_identity_funding_inputs(candidates.clone(), amount, &fee_for_inputs, latest)
                .expect("the nine largest balances cover it");
        assert_eq!(preferred.len(), 9);
        assert!(preferred.keys().all(PlatformAddress::is_p2pqkh));
        let too_large = create_size(&preferred, &key_types).expect("a size");
        assert!(too_large > limit, "{too_large}");

        let selected = select_identity_funding_inputs_within_limits(
            candidates.clone(),
            amount,
            &fee_for_inputs,
            |selected| create_size(selected, &key_types),
            &key_types,
            latest,
        )
        .expect("a selection that fits");
        assert!(selected.contains_key(&p2pkh(1)), "{selected:?}");
        let size = create_size(&selected, &key_types).expect("a size");
        assert!(size <= limit, "{size}");
        assert_first_input_pays(
            &selected,
            &candidates,
            amount,
            fee_for_inputs(selected.len()),
        );
    }

    /// When no choice of the addresses covers the amount and fits, the registration is refused
    /// before anything is signed, naming its size and the limit.
    #[test]
    fn should_refuse_before_signing_when_no_selection_fits() {
        let latest = LATEST_PLATFORM_VERSION;
        let keys = new_identitys_keys();
        let fee_for_inputs =
            identity_funding_fee_for_inputs(&keys, false, 0, latest.protocol_version)
                .expect("the fees");
        let create_size = identity_create_size_for_inputs(&keys, None, 0);
        let ml_dsa: Vec<PlatformAddress> = (1..=10).map(p2pqkh).collect();
        let key_types: BTreeMap<PlatformAddress, KeyType> = ml_dsa
            .iter()
            .map(|address| (*address, KeyType::ML_DSA_65))
            .collect();
        let candidates: AutoSelectCandidates = ml_dsa
            .iter()
            .map(|address| (*address, 1_000_000_000))
            .collect();

        let error = select_identity_funding_inputs_within_limits(
            candidates,
            9_500_000_000,
            &fee_for_inputs,
            |selected| create_size(selected, &key_types),
            &key_types,
            latest,
        )
        .expect_err("ten ML-DSA-65 inputs are needed, and they do not fit");
        assert!(
            matches!(&error, PlatformWalletError::AddressOperation(message)
                if message.contains("registration of") && message.contains("65535")),
            "{error:?}"
        );
    }

    /// The fee the first input keeps is the one at the fee increase the create is submitted
    /// with, which Drive applies to the processing before it checks the input can pay: an
    /// address that keeps the default fee is refused at 2,000 percent, and one that keeps the
    /// raised fee is taken.
    #[test]
    fn should_keep_the_fee_the_increase_raises_on_the_first_input() {
        let latest = LATEST_PLATFORM_VERSION;
        let keys = new_identitys_keys();
        let fee_at = |user_fee_increase| {
            identity_funding_fee_for_inputs(
                &keys,
                false,
                user_fee_increase,
                latest.protocol_version,
            )
            .expect("the fees")
        };
        let default_fee = fee_at(0)(1);
        let raised_fee = fee_at(2_000)(1);
        assert!(raised_fee > default_fee);
        let amount = DASH;

        let keeps_the_default = vec![(p2pkh(1), amount + default_fee)];
        assert!(select_identity_funding_inputs(
            keeps_the_default.clone(),
            amount,
            fee_at(0),
            latest
        )
        .is_ok());
        let error =
            select_identity_funding_inputs(keeps_the_default, amount, fee_at(2_000), latest)
                .expect_err("short of the raised fee");
        assert!(
            matches!(error, PlatformWalletError::AddressOperation(_)),
            "{error:?}"
        );

        let keeps_the_raised = vec![(p2pkh(1), amount + raised_fee)];
        let selected =
            select_identity_funding_inputs(keeps_the_raised.clone(), amount, fee_at(2_000), latest)
                .expect("keeps the raised fee");
        assert_first_input_pays(&selected, &keeps_the_raised, amount, raised_fee);
    }

    /// Asserts `selected` consumes `amount` and that its first input keeps `fee` of its
    /// `balances` entry.
    fn assert_first_input_pays(
        selected: &BTreeMap<PlatformAddress, Credits>,
        balances: &[(PlatformAddress, Credits)],
        amount: Credits,
        fee: Credits,
    ) {
        assert_eq!(selected.values().sum::<Credits>(), amount);
        let (first, consumed) = selected.iter().next().expect("an input");
        let balance = balances
            .iter()
            .find(|(address, _)| address == first)
            .expect("a candidate")
            .1;
        assert!(
            balance - consumed >= fee,
            "the first input {first} keeps {} below the fee {fee}",
            balance - consumed
        );
    }

    /// The first input, the lowest address, which pays the fee, keeps at least the fee the
    /// identity create's estimate gives for the number of inputs taken.
    #[test]
    fn should_keep_the_fee_on_the_first_input() {
        let balances = vec![(p2pkh(1), DASH), (p2pkh(2), DASH)];
        let fee_for_inputs = |inputs: usize| 30_000_000 + inputs as Credits * 500_000;
        let amount = 3 * DASH / 2;
        let selected = select_identity_funding_inputs(
            balances.clone(),
            amount,
            fee_for_inputs,
            LATEST_PLATFORM_VERSION,
        )
        .expect("a selection");
        assert_eq!(selected.len(), 2);
        assert_first_input_pays(&selected, &balances, amount, fee_for_inputs(2));
    }

    /// The address that sorts first cannot pay the fee; the selection leaves it out and the
    /// address that can pays, rather than taking the addresses in their order.
    #[test]
    fn should_pick_an_input_that_can_pay_when_the_first_address_cannot() {
        let fee = 30_000_000;
        let balances = vec![(p2pkh(1), fee / 2), (p2pkh(2), 2 * DASH)];
        let amount = DASH;
        let selected = select_identity_funding_inputs(
            balances.clone(),
            amount,
            |_| fee,
            LATEST_PLATFORM_VERSION,
        )
        .expect("a selection");
        assert!(!selected.contains_key(&p2pkh(1)), "{selected:?}");
        assert_first_input_pays(&selected, &balances, amount, fee);
    }

    /// The largest balances, taken first, need an address that sorts first and cannot keep the
    /// fee, so that selection fails; the selection with each candidate as the paying input is
    /// then tried, and the one paid by an address that can keep the fee is taken.
    #[test]
    fn should_try_each_candidate_as_the_paying_input() {
        let fee = 7 * DASH / 10;
        let balances = vec![
            (p2pkh(1), 3 * DASH / 5),
            (p2pkh(2), 2 * DASH),
            (p2pkh(3), 11 * DASH / 20),
        ];
        let amount = 3 * DASH / 2;
        assert!(
            select_inputs_paying_the_fee_from_the_first_input(
                balances.clone(),
                amount,
                |_| fee,
                LATEST_PLATFORM_VERSION,
            )
            .is_err(),
            "the largest balances first leave the first input short"
        );
        let selected = select_identity_funding_inputs(
            balances.clone(),
            amount,
            |_| fee,
            LATEST_PLATFORM_VERSION,
        )
        .expect("a selection");
        assert_eq!(selected.keys().next(), Some(&p2pkh(2)), "{selected:?}");
        assert_first_input_pays(&selected, &balances, amount, fee);
    }

    /// When no address can keep the fee after the amount, the selection is refused before
    /// anything is signed.
    #[test]
    fn should_refuse_when_no_input_can_keep_the_fee() {
        let balances = vec![(p2pkh(1), DASH), (p2pkh(2), DASH)];
        let error = select_identity_funding_inputs(
            balances,
            2 * DASH,
            |_| 30_000_000,
            LATEST_PLATFORM_VERSION,
        )
        .expect_err("nothing is left for the fee");
        assert!(
            matches!(error, PlatformWalletError::AddressOperation(_)),
            "{error:?}"
        );
    }
}

/// Automatic selection over `P2pqkh` addresses: which addresses are candidates, and the size
/// limit a selection of them meets.
#[cfg(test)]
pub(super) mod p2pqkh_auto_select_tests {
    use super::*;
    use crate::test_support::{
        cold_mock_sdk_on_network_at, platform_address_wallet_in, test_platform_wallet_manager_with,
        P2pqkhStoringTestPersister,
    };
    use crate::wallet::identity::network::{identity_create_size_for_inputs, new_identity_keys};
    use crate::wallet::platform_addresses::p2pqkh::signer::P2pqkhSeedSigner;
    use crate::wallet::platform_addresses::{
        P2pqkhAddressBranch, WithP2pqkhSigner, DEFAULT_P2PQKH_KEY_TYPE,
    };
    use dash_sdk::platform::address_sync::AddressFunds;
    use dash_sdk::SdkBuilder;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
    use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
    use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use dpp::version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    use key_wallet::{Mnemonic, Network};
    use simple_signer::signer::SimpleSigner;
    use std::sync::Arc;

    /// One Dash, in credits.
    const DASH: Credits = 100_000_000_000;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn seed() -> zeroize::Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    /// A book of the first `count` ML-DSA-65 addresses of account 0 of the test mnemonic.
    fn book(count: usize) -> P2pqkhAddressBook {
        let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
        let mut book = P2pqkhAddressBook::default();
        for (slot, hash) in book
            .derive_missing(&seed(), Network::Testnet, &[branch])
            .expect("derives")
            .into_iter()
            .take(count)
        {
            book.insert_derived(slot, hash).expect("a new address");
        }
        book
    }

    fn p2pkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    fn p2pqkh(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pqkh([byte; 32])
    }

    fn ml_dsa_65(addresses: &[PlatformAddress]) -> BTreeMap<PlatformAddress, KeyType> {
        addresses
            .iter()
            .filter(|address| address.is_p2pqkh())
            .map(|address| (*address, KeyType::ML_DSA_65))
            .collect()
    }

    /// `count` inputs of one Dash each, to one output of their sum.
    #[allow(clippy::type_complexity)]
    fn transfer_of(
        addresses: impl Iterator<Item = PlatformAddress>,
        count: usize,
    ) -> (
        BTreeMap<PlatformAddress, Credits>,
        BTreeMap<PlatformAddress, Credits>,
        Vec<AddressFundsFeeStrategyStep>,
    ) {
        let inputs: BTreeMap<_, _> = addresses.take(count).map(|a| (a, DASH)).collect();
        let total = DASH * inputs.len() as u64;
        (
            inputs,
            [(p2pqkh(0xEE), total)].into(),
            vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
        )
    }

    /// The size of an address-funded identity create worked out before signing is the size of
    /// the create its signers then make, with the four `ML_DSA_65` keys of a new identity and
    /// their proofs of possession, three ML-DSA-65 inputs, an output and a fee increase: never
    /// below it, and above it only by the bytes a small nonce saves.
    #[tokio::test]
    async fn should_work_out_the_size_of_the_identity_registration_its_signers_will_make() {
        let book = book(3);
        let address_signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
        let key_types: BTreeMap<_, _> = p2pqkh_addresses_of_account(&book, 0).into_iter().collect();
        let inputs: BTreeMap<PlatformAddress, Credits> =
            key_types.keys().map(|address| (*address, DASH)).collect();
        let platform_version = PlatformVersion::latest();
        let keys = new_identity_keys(
            &seed(),
            Network::Testnet,
            0,
            platform_version.protocol_version,
        )
        .expect("keys")
        .keys;
        let mut identity_signer = SimpleSigner::default();
        for key in &keys {
            identity_signer.add_identity_public_key(
                key.key.clone(),
                <[u8; 32]>::try_from(key.private_key.as_slice()).expect("a 32 byte seed"),
            );
        }
        let identity = Identity::V0(IdentityV0 {
            id: Default::default(),
            public_keys: keys
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            balance: 0,
            revision: 0,
        });
        let output = Some((p2pqkh(0xEE), DASH / 10));

        let estimated =
            identity_create_size_for_inputs(identity.public_keys().values(), output, 7)(
                &inputs, &key_types,
            )
            .expect("a size");
        let signed = IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
            &identity,
            inputs
                .iter()
                .map(|(address, credits)| (*address, (1, *credits)))
                .collect(),
            output,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            &identity_signer,
            &address_signer,
            7,
            platform_version,
        )
        .await
        .expect("signs")
        .serialize_to_bytes()
        .expect("serializes")
        .len();

        assert!(estimated >= signed, "{estimated} < {signed}");
        assert!(
            estimated <= signed + 4 * inputs.len(),
            "{estimated} > {signed} + 12"
        );
        // Four keys and their proofs of possession, three witnesses: each some 5,261 bytes.
        assert!(signed > 7 * 5_261 && signed < 7 * 5_400, "{signed}");
    }

    /// The size worked out before signing is the size of the transition the signer then
    /// makes: never below it, and above it only by the bytes a small nonce saves.
    #[tokio::test]
    async fn should_work_out_the_size_of_the_transfer_its_signer_will_make() {
        let book = book(3);
        let signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
        let key_types: BTreeMap<_, _> = p2pqkh_addresses_of_account(&book, 0).into_iter().collect();
        let (inputs, outputs, fee_strategy) = transfer_of(key_types.keys().copied(), 3);
        let platform_version = PlatformVersion::latest();

        let estimated = transfer_size_with_full_witnesses(
            &inputs,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("serializes")
        .expect("every input has a witness of a known size");

        let signed = AddressFundsTransferTransition::try_from_inputs_with_signer(
            inputs
                .iter()
                .map(|(address, credits)| (*address, (1, *credits)))
                .collect(),
            outputs,
            fee_strategy,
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
        assert!(
            estimated <= signed + 4 * inputs.len(),
            "{estimated} > {signed} + 12"
        );
        // An ML-DSA-65 input is its 1,952 byte key and its 3,309 byte signature, and little
        // else.
        assert!(signed > 3 * 5_261 && signed < 3 * 5_400, "{signed}");
    }

    /// At the latest protocol version the size limit holds twelve ML-DSA-65 inputs and not
    /// thirteen, where the input cap would allow sixteen. The limit is dpp's, read from the
    /// version tables, so this pins the count and fails when the limit moves.
    #[test]
    fn should_refuse_a_selection_of_more_post_quantum_inputs_than_a_transition_holds() {
        let platform_version = PlatformVersion::latest();
        let addresses: Vec<PlatformAddress> = (1..=16).map(p2pqkh).collect();
        let key_types = ml_dsa_65(&addresses);
        let check = |count: usize| {
            let (inputs, outputs, fee_strategy) = transfer_of(addresses.iter().copied(), count);
            enforce_max_address_inputs(&inputs, platform_version).expect("within the input cap");
            enforce_max_transfer_size(
                &inputs,
                &outputs,
                &fee_strategy,
                &key_types,
                platform_version,
            )
        };

        check(1).expect("one input fits");
        check(12).expect("twelve inputs fit");
        let error = check(13).expect_err("thirteen inputs do not fit");
        let message = error.to_string();
        assert!(
            message.contains("13 of its 13 inputs are post-quantum addresses")
                && message.contains(&format!(
                    "above the limit of {}",
                    platform_version.system_limits.max_state_transition_size
                )),
            "{message}"
        );

        // Sixteen P2PKH inputs, the input cap, are nowhere near the limit, alone or beside
        // post-quantum ones.
        let legacy: Vec<PlatformAddress> = (1..=16).map(p2pkh).collect();
        let (inputs, outputs, fee_strategy) = transfer_of(legacy.iter().copied(), 16);
        enforce_max_transfer_size(
            &inputs,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("sixteen P2PKH inputs fit");
        let (inputs, outputs, fee_strategy) = transfer_of(
            legacy
                .iter()
                .take(4)
                .chain(addresses.iter().take(12))
                .copied(),
            16,
        );
        enforce_max_transfer_size(
            &inputs,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("twelve post-quantum inputs and four P2PKH ones fit");
    }

    /// An SLH-DSA witness is larger than an ML-DSA-65 one (a 7,856 byte signature), so fewer
    /// of them fit: the limit is met by size, not by a count of inputs.
    #[test]
    fn should_count_the_size_of_each_inputs_own_witness() {
        let platform_version = PlatformVersion::latest();
        let addresses: Vec<PlatformAddress> = (1..=12).map(p2pqkh).collect();
        let size_with = |key_type: KeyType, count: usize| {
            let key_types: BTreeMap<_, _> = addresses
                .iter()
                .map(|address| (*address, key_type))
                .collect();
            let (inputs, outputs, fee_strategy) = transfer_of(addresses.iter().copied(), count);
            (
                transfer_size_with_full_witnesses(
                    &inputs,
                    &outputs,
                    &fee_strategy,
                    &key_types,
                    platform_version,
                )
                .expect("serializes")
                .expect("known sizes"),
                enforce_max_transfer_size(
                    &inputs,
                    &outputs,
                    &fee_strategy,
                    &key_types,
                    platform_version,
                ),
            )
        };
        let (ml_dsa, _) = size_with(KeyType::ML_DSA_65, 1);
        let (slh_dsa, _) = size_with(KeyType::SLH_DSA_SHA2_128S, 1);
        assert!(slh_dsa > ml_dsa + 2_000, "{slh_dsa} {ml_dsa}");
        assert!(size_with(KeyType::SLH_DSA_SHA2_128S, 8).1.is_ok());
        assert!(size_with(KeyType::SLH_DSA_SHA2_128S, 9).1.is_err());
    }

    /// An input whose witness the address does not show the size of has no known size, and a
    /// selection that held one would be refused: automatic selection never offers one.
    #[test]
    fn should_know_no_size_for_an_input_without_a_witness_of_a_known_size() {
        let platform_version = PlatformVersion::latest();
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), 5)].into();
        for input in [
            p2pqkh(1),
            PlatformAddress::P2sh([1; 20]),
            PlatformAddress::P2pqsh([1; 32]),
        ] {
            let inputs: BTreeMap<_, _> = [(input, 5)].into();
            assert_eq!(
                transfer_size_with_full_witnesses(
                    &inputs,
                    &outputs,
                    &[],
                    &BTreeMap::new(),
                    platform_version
                )
                .expect("no error"),
                None,
                "{input}"
            );
            assert!(enforce_max_transfer_size(
                &inputs,
                &outputs,
                &[],
                &BTreeMap::new(),
                platform_version
            )
            .is_err());
        }
    }

    /// Every `P2pqkh` address of the account is offered to the selection, also one the book
    /// holds as proven empty: that is the address the wallet hands out to receive at, and a
    /// payment to it since then is read from Platform, not from what the book last saw.
    #[test]
    fn should_offer_an_address_the_book_holds_as_empty() {
        let mut book = book(3);
        let records: Vec<_> = book.records().collect();
        let funds = |balance| AddressFunds {
            balance,
            nonce: 0,
            as_of_height: 9,
        };
        book.apply_proven(&records[0].hash, funds(700));
        book.apply_proven(&records[1].hash, funds(0));
        // records[2] has no proven state.
        let other_account = P2pqkhAddressBranch::new(1, DEFAULT_P2PQKH_KEY_TYPE).slot(0);
        book.insert_derived(other_account, [0x77; 32])
            .expect("a new address");

        assert_eq!(
            p2pqkh_addresses_of_account(&book, 0),
            records
                .iter()
                .map(|record| (record.address(), DEFAULT_P2PQKH_KEY_TYPE))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            p2pqkh_addresses_of_account(&book, 1),
            vec![(p2pqkh(0x77), DEFAULT_P2PQKH_KEY_TYPE)]
        );
    }

    /// A signer of another kind of address: it signs for every `P2pkh` address it is given
    /// in `holds`, and for no other.
    #[derive(Debug)]
    struct LegacySigner {
        holds: Vec<PlatformAddress>,
    }

    #[async_trait::async_trait]
    impl Signer<PlatformAddress> for LegacySigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            unreachable!("a candidate rule asks what a signer can sign, and signs nothing")
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<AddressWitness, dpp::ProtocolError> {
            unreachable!("a candidate rule asks what a signer can sign, and signs nothing")
        }

        fn can_sign_with(&self, key: &PlatformAddress) -> bool {
            self.holds.contains(key)
        }
    }

    /// The selection never holds an input the transfer's signer cannot sign for, and a
    /// signer from before `P2pqkh` addresses existed gets the candidates it always got.
    #[test]
    fn should_offer_only_what_the_signer_can_sign_for() {
        let book = book(3);
        let post_quantum = p2pqkh_addresses_of_account(&book, 0);
        let legacy: BTreeSet<PlatformAddress> = [p2pkh(1), p2pkh(2)].into();
        let seed_signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
        let candidates_of =
            |signer: &dyn Fn() -> (BTreeSet<PlatformAddress>, BTreeMap<_, _>)| signer();

        // A signer that signs for no `P2pqkh` address: every `P2pkh` address, unasked (this
        // one would say no to each), and nothing else.
        let none = auto_select_tests::NullSigner;
        let (candidates, key_types) = candidates_of(&|| {
            auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &none)
        });
        assert_eq!(candidates, legacy);
        assert!(key_types.is_empty());

        // The seed signer by itself holds no `P2pkh` key: only the `P2pqkh` addresses, so a
        // larger `P2pkh` balance is never chosen for it to fail on.
        let (candidates, key_types) = candidates_of(&|| {
            auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &seed_signer)
        });
        assert_eq!(
            candidates,
            post_quantum.iter().map(|(address, _)| *address).collect()
        );
        assert_eq!(key_types.len(), 3);

        // In front of a signer that holds one of the two `P2pkh` keys: that one and the
        // `P2pqkh` addresses.
        let other = LegacySigner {
            holds: vec![p2pkh(2)],
        };
        let both = WithP2pqkhSigner {
            p2pqkh: &seed_signer,
            other: &other,
        };
        let (candidates, _) = candidates_of(&|| {
            auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &both)
        });
        assert_eq!(candidates.len(), 4);
        assert!(candidates.contains(&p2pkh(2)) && !candidates.contains(&p2pkh(1)));

        // A seed signer built before the last address was derived is not offered that one.
        let earlier = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &self::book(2));
        let (_, key_types) = candidates_of(&|| {
            auto_select_candidate_addresses(BTreeSet::new(), post_quantum.clone(), &earlier)
        });
        assert_eq!(key_types.len(), 2);
    }

    /// The largest balances first is the fewest inputs, not the fewest bytes. Thirteen
    /// post-quantum addresses of one Dash each rank ahead of a `P2pkh` address of 0.9 Dash, and
    /// thirteen of them do not fit in a transition. Twelve and the `P2pkh` address cover the
    /// same 12.8 Dash and do, so that is what is selected.
    #[test]
    fn should_select_a_smaller_input_when_the_largest_ones_do_not_fit() {
        let platform_version = PlatformVersion::latest();
        let post_quantum: Vec<PlatformAddress> = (1..=13).map(p2pqkh).collect();
        let legacy = p2pkh(1);
        let mut candidates: Vec<(PlatformAddress, Credits)> = post_quantum
            .iter()
            .map(|address| (*address, DASH))
            .collect();
        candidates.push((legacy, DASH / 10 * 9));
        let amount = DASH / 10 * 128;
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
        let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
        let key_types = ml_dsa_65(&post_quantum);

        let selected = select_auto_inputs_within_limits(
            candidates.clone(),
            &outputs,
            amount,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("twelve post-quantum inputs and the P2PKH one cover it and fit");

        assert_eq!(selected.len(), 13);
        assert_eq!(selected.keys().filter(|a| a.is_p2pqkh()).count(), 12);
        assert!(selected.contains_key(&legacy));
        assert_eq!(selected.values().sum::<Credits>(), amount);
        enforce_max_transfer_size(
            &selected,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("the selection fits");

        // Without the `P2pkh` address nothing smaller covers the amount: the refusal is the
        // one for the selection the wallet would have made, and says why.
        candidates.pop();
        let error = select_auto_inputs_within_limits(
            candidates,
            &outputs,
            amount,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect_err("thirteen post-quantum inputs do not fit and twelve do not cover it");
        assert!(
            error
                .to_string()
                .contains("13 of its 13 inputs are post-quantum addresses"),
            "{error}"
        );
    }

    /// The input to leave out is not always the one with the smallest balance. One SLH-DSA
    /// address of 1.1 Dash ranks ahead of twelve ML-DSA-65 addresses of one Dash each, and
    /// with eleven of them it covers 11.8 Dash in a transition that is too large, an SLH-DSA
    /// witness being half as large again. The twelve ML-DSA-65 addresses cover it and fit.
    #[test]
    fn should_leave_out_the_larger_kind_of_input_when_the_other_kind_fits() {
        let platform_version = PlatformVersion::latest();
        let slh_dsa = p2pqkh(100);
        let ml_dsa: Vec<PlatformAddress> = (1..=12).map(p2pqkh).collect();
        let mut candidates = vec![(slh_dsa, DASH / 10 * 11)];
        candidates.extend(ml_dsa.iter().map(|address| (*address, DASH)));
        let amount = DASH / 10 * 118;
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
        let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
        let mut key_types = ml_dsa_65(&ml_dsa);
        key_types.insert(slh_dsa, KeyType::SLH_DSA_SHA2_128S);

        // What the selector prefers does not fit.
        let preferred = select_inputs_reduce_output(
            candidates.clone(),
            &outputs,
            amount,
            &fee_strategy,
            platform_version,
        )
        .expect("selects");
        assert!(preferred.contains_key(&slh_dsa));
        enforce_max_transfer_size(
            &preferred,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect_err("the SLH-DSA input and eleven ML-DSA-65 ones are too large");

        let selected = select_auto_inputs_within_limits(
            candidates,
            &outputs,
            amount,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("the twelve ML-DSA-65 inputs cover it and fit");
        assert_eq!(
            selected.keys().copied().collect::<Vec<_>>(),
            ml_dsa,
            "the twelve ML-DSA-65 addresses and not the SLH-DSA one"
        );
        assert_eq!(selected.values().sum::<Credits>(), amount);
    }

    /// Under `DeductFromInput(0)` the fee comes out of the input with the lowest address, and
    /// a larger balance is not always the better one to take. Thirteen ML-DSA-65 addresses of
    /// one Dash cover 12 Dash and 85 million credits but do not fit. Twelve fit, and need
    /// `P2pkh` credits beside them: the two largest `P2pkh` balances, 90 and 10 million,
    /// include the lowest address, whose 10 million cannot pay the fee; 90 and 9 million,
    /// with the 90 million address first, can.
    #[test]
    fn should_find_a_selection_whose_first_input_can_pay_the_fee() {
        let platform_version = PlatformVersion::latest();
        const MILLION: Credits = 1_000_000;
        let post_quantum: Vec<PlatformAddress> = (1..=13).map(p2pqkh).collect();
        let (cannot_pay, pays, small) = (p2pkh(0x01), p2pkh(0x50), p2pkh(0xF0));
        let mut candidates: Vec<(PlatformAddress, Credits)> = post_quantum
            .iter()
            .map(|address| (*address, DASH))
            .collect();
        candidates.extend([
            (pays, 90 * MILLION),
            (cannot_pay, 10 * MILLION),
            (small, 9 * MILLION),
        ]);
        let amount = 12 * DASH + 85 * MILLION;
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
        let fee_strategy = [AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let key_types = ml_dsa_65(&post_quantum);

        // What the selector prefers is the thirteen post-quantum inputs, which do not fit.
        let preferred = select_inputs_deduct_from_input(
            candidates.clone(),
            &outputs,
            amount,
            &fee_strategy,
            platform_version,
        )
        .expect("selects");
        assert_eq!(preferred.keys().filter(|a| a.is_p2pqkh()).count(), 13);

        let selected = select_auto_inputs_within_limits(
            candidates,
            &outputs,
            amount,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("twelve post-quantum inputs and the two P2PKH ones that can pay fit");

        assert_eq!(selected.keys().filter(|a| a.is_p2pqkh()).count(), 12);
        assert!(selected.contains_key(&pays) && selected.contains_key(&small));
        assert!(!selected.contains_key(&cannot_pay));
        assert_eq!(
            selected.keys().next(),
            Some(&pays),
            "the input that pays the fee"
        );
        assert_eq!(selected.values().sum::<Credits>(), amount);
        enforce_max_transfer_size(
            &selected,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("the selection fits");
    }

    /// Of the selections that fit, the one with the fewest inputs is taken. Thirteen
    /// ML-DSA-65 addresses of one Dash do not fit; twelve with one `P2pkh` address of one
    /// Dash do, and so would eleven with two `P2pkh` addresses, with as many inputs. A third
    /// `P2pkh` address is not needed and not taken.
    #[test]
    fn should_take_the_fewest_inputs_of_the_selections_that_fit() {
        let platform_version = PlatformVersion::latest();
        let post_quantum: Vec<PlatformAddress> = (1..=13).map(p2pqkh).collect();
        let mut candidates: Vec<(PlatformAddress, Credits)> = post_quantum
            .iter()
            .map(|address| (*address, DASH))
            .collect();
        candidates.extend((1..=3).map(|byte| (p2pkh(byte), DASH)));
        let amount = 13 * DASH;
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
        let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
        let key_types = ml_dsa_65(&post_quantum);

        let selected = select_auto_inputs_within_limits(
            candidates,
            &outputs,
            amount,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("a selection that fits");
        assert_eq!(selected.len(), 13, "no more inputs than cover the amount");
        assert_eq!(selected.values().sum::<Credits>(), amount);
        enforce_max_transfer_size(
            &selected,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
        .expect("the selection fits");
    }

    /// The selections looked at are described by how many inputs of each kind they take, at
    /// most as many as a kind has and as a transition may have in all.
    #[test]
    fn should_list_every_count_of_each_kind_within_the_input_cap() {
        assert_eq!(counts_per_kind(&[], 16), vec![Vec::<usize>::new()]);
        let counts = counts_per_kind(&[2, 20], 3);
        assert_eq!(
            counts,
            vec![
                vec![0, 0],
                vec![0, 1],
                vec![0, 2],
                vec![0, 3],
                vec![1, 0],
                vec![1, 1],
                vec![1, 2],
                vec![2, 0],
                vec![2, 1],
            ]
        );

        let kinds = candidates_by_witness_kind(
            vec![
                (p2pqkh(1), 9),
                (p2pkh(1), 8),
                (p2pqkh(2), 7),
                (p2pqkh(3), 6),
                (p2pkh(2), 5),
            ],
            &[
                (p2pqkh(1), KeyType::ML_DSA_65),
                (p2pqkh(2), KeyType::SLH_DSA_SHA2_128S),
                (p2pqkh(3), KeyType::ML_DSA_65),
            ]
            .into(),
        );
        assert_eq!(
            kinds,
            vec![
                vec![(p2pqkh(1), 9), (p2pqkh(3), 6)],
                vec![(p2pkh(1), 8), (p2pkh(2), 5)],
                vec![(p2pqkh(2), 7)],
            ],
            "one group per kind, each with its largest balance first"
        );
    }

    /// A node answers for a limited number of addresses in one query. An account with more
    /// candidates than that is asked for in several queries and loses none of them.
    #[test]
    fn should_ask_for_the_candidates_in_batches_a_node_answers() {
        let limit = PlatformVersion::latest()
            .drive_abci
            .query
            .max_returned_elements as usize;
        let addresses: BTreeSet<PlatformAddress> = (0..=limit)
            .map(|index| {
                let mut hash = [0u8; 20];
                hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
                PlatformAddress::P2pkh(hash)
            })
            .collect();
        assert_eq!(addresses.len(), limit + 1);

        let batches = address_lookup_batches(addresses.clone(), limit);
        assert_eq!(
            batches.iter().map(BTreeSet::len).collect::<Vec<_>>(),
            vec![limit, 1]
        );
        assert_eq!(
            batches.into_iter().flatten().collect::<BTreeSet<_>>(),
            addresses
        );
        assert!(address_lookup_batches(BTreeSet::new(), limit).is_empty());
    }

    /// A signer that signs for `P2pqkh` addresses only, as the seed signer by itself does.
    #[derive(Debug)]
    pub(in crate::wallet::platform_addresses) struct SignsP2pqkhOnly;

    #[async_trait::async_trait]
    impl Signer<PlatformAddress> for SignsP2pqkhOnly {
        async fn sign(
            &self,
            _: &PlatformAddress,
            _: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            Err(dpp::ProtocolError::Generic(
                "selection signs nothing".into(),
            ))
        }

        async fn sign_create_witness(
            &self,
            _: &PlatformAddress,
            _: &[u8],
        ) -> Result<AddressWitness, dpp::ProtocolError> {
            Err(dpp::ProtocolError::Generic(
                "selection signs nothing".into(),
            ))
        }

        fn can_sign_with(&self, address: &PlatformAddress) -> bool {
            address.is_p2pqkh()
        }
    }

    /// A wallet's platform address handle on `sdk`, holding the `P2pqkh` addresses its
    /// wallet derived at registration, and those addresses.
    pub(in crate::wallet::platform_addresses) async fn wallet_on(
        sdk: impl FnOnce(&[PlatformAddress]) -> dash_sdk::Sdk,
    ) -> (PlatformAddressWallet, Vec<PlatformAddress>) {
        let (manager, wallet_id) =
            test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
        let held = wallet.platform().p2pqkh_book().clone();
        let addresses: Vec<PlatformAddress> =
            held.records().map(|record| record.address()).collect();
        assert!(!addresses.is_empty(), "derived at registration");
        let platform = platform_address_wallet_in(
            Arc::new(sdk(&addresses)),
            Arc::clone(wallet.wallet_manager()),
            wallet_id,
        );
        platform.hold_p2pqkh_addresses(&held);
        (platform, addresses)
    }

    /// A wallet reopened on a network at protocol version 16, whose SDK has made no proved
    /// read yet and is still at its starting version, with its credits at a `P2pqkh` address
    /// and the seed signer alone. Automatic selection asks the network, not the SDK's own
    /// version, and finds the address; it does not report "available 0 credits".
    #[tokio::test]
    async fn should_select_a_p2pqkh_input_on_an_sdk_that_has_not_learned_the_networks_version() {
        let (platform, addresses) = wallet_on(|addresses| {
            let mut sdk = cold_mock_sdk_on_network_at(16);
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
            sdk
        })
        .await;
        assert!(
            platform.sdk.version().protocol_version
                < POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
            "the SDK's own version is still below the one that brought the addresses"
        );
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();

        let selected = platform
            .auto_select_inputs(
                0,
                &outputs,
                &[AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &SignsP2pqkhOnly,
                None,
            )
            .await
            .expect("the funded address is found and selected");

        assert_eq!(selected, BTreeMap::from([(addresses[0], DASH)]));
    }

    /// On a network shown below the version that brought `P2pqkh` addresses, for a caller
    /// whose own planning version is below it, and on an SDK pinned below it whatever the
    /// network runs, none is looked up: the SDKs here answer no lookup, and the selection ends
    /// for want of candidates, not on a refused query.
    #[tokio::test]
    async fn should_look_up_no_p2pqkh_address_where_the_type_does_not_exist() {
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();
        let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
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
                .auto_select_inputs(0, &outputs, &fee_strategy, &SignsP2pqkhOnly, explicit)
                .await
                .expect_err("nothing to select from");
            assert!(
                !matches!(error, PlatformWalletError::Sdk(_)),
                "{case}: {error}"
            );
        }

        assert!(explicit_version_is_below(
            Some(older),
            older.protocol_version + 1
        ));
        assert!(!explicit_version_is_below(
            Some(older),
            older.protocol_version
        ));
        assert!(!explicit_version_is_below(None, u32::MAX));
    }

    /// A transfer that names a `P2pqkh` address, as an input the caller chose or as an
    /// output, is refused on a network that does not have the address type yet, before a
    /// nonce is looked up or anything is built: the refusal is the wallet's own (the SDKs
    /// here answer no lookup). On a network that has the type the same transfers pass that
    /// check, and fail only where the SDK is asked.
    #[tokio::test]
    async fn should_refuse_a_transfer_that_names_a_p2pqkh_address_until_the_network_has_the_type() {
        let since = POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
        let to_p2pkh: BTreeMap<_, _> = [(p2pkh(0xEE), DASH)].into();
        let to_p2pqkh: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();
        let transfers = || {
            [
                (
                    "an explicit P2PQKH input",
                    InputSelection::Explicit([(p2pqkh(1), DASH)].into()),
                    to_p2pkh.clone(),
                ),
                (
                    "an explicit P2PQKH input with its nonce",
                    InputSelection::ExplicitWithNonces([(p2pqkh(1), (1, DASH))].into()),
                    to_p2pkh.clone(),
                ),
                (
                    "a P2PQKH output of explicit inputs",
                    InputSelection::Explicit([(p2pkh(1), DASH)].into()),
                    to_p2pqkh.clone(),
                ),
                (
                    "a P2PQKH output of automatic selection",
                    InputSelection::Auto,
                    to_p2pqkh.clone(),
                ),
            ]
        };
        let dormant = |error: &PlatformWalletError| {
            matches!(error, PlatformWalletError::AddressOperation(message)
                if message.contains(&format!("P2PQKH addresses exist from protocol version {since}")))
        };

        for (network, refused) in [(since - 1, true), (since, false)] {
            let (platform, _) = wallet_on(|_| cold_mock_sdk_on_network_at(network)).await;
            for (case, input_selection, outputs) in transfers() {
                let error = platform
                    .transfer(
                        0,
                        input_selection,
                        outputs,
                        vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                        None,
                        &SignsP2pqkhOnly,
                    )
                    .await
                    .expect_err("the mock SDK completes no transfer");
                assert_eq!(dormant(&error), refused, "{case} at {network}: {error:?}");
            }
        }
    }

    /// The `P2pqkh` candidates count from the protocol version that brought the address
    /// type; an account without any asks nothing of the network's version.
    #[test]
    fn should_know_the_protocol_version_p2pqkh_candidates_count_from() {
        assert_eq!(p2pqkh_candidates_since(&BTreeMap::new()), None);
        assert_eq!(
            p2pqkh_candidates_since(&ml_dsa_65(&[p2pqkh(1), p2pqkh(2)])),
            Some(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION)
        );
    }

    /// A selection that fits is the one the selector makes: the size check takes nothing out
    /// of it.
    #[test]
    fn should_leave_a_selection_that_fits_as_the_selector_made_it() {
        let platform_version = PlatformVersion::latest();
        let candidates = vec![
            (p2pqkh(1), 3 * DASH),
            (p2pkh(1), 2 * DASH),
            (p2pqkh(2), DASH),
        ];
        let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), 4 * DASH)].into();
        let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
        let selected = select_auto_inputs_within_limits(
            candidates.clone(),
            &outputs,
            4 * DASH,
            &fee_strategy,
            &ml_dsa_65(&[p2pqkh(1), p2pqkh(2)]),
            platform_version,
        )
        .expect("selects");
        assert_eq!(
            selected,
            select_inputs_reduce_output(
                candidates,
                &outputs,
                4 * DASH,
                &fee_strategy,
                platform_version
            )
            .expect("selects")
        );
    }
}
