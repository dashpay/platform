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
        "The addresses needed to fund this identity make a state transition of {} bytes, \
         above the limit of {}: {post_quantum} of its {} inputs are post-quantum addresses, \
         whose witnesses are several kilobytes each, beside what else it carries (for a new \
         identity, its keys and their proofs of possession), and no other choice of addresses \
         covers the amount and fits. The size is \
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
mod auto_select_tests;

/// The selection of an address-funded identity create's inputs: the fee comes out of the first
/// input, which must keep it.
#[cfg(test)]
mod identity_funding_selection_tests;

/// Automatic selection over `P2pqkh` addresses: which addresses are candidates, and the size
/// limit a selection of them meets.
#[cfg(test)]
pub(super) mod p2pqkh_auto_select_tests;
