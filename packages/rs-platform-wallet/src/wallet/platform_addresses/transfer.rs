use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};

use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress,
};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::validate_state_transition_size;
use dpp::state_transition::StateTransitionType;
use dpp::version::{PlatformVersion, ProtocolVersion};

use crate::error::promote_address_nonce_error_or_sdk;
use crate::outbox::admission::Admission;
use crate::outbox::kind::AddressFundsTransfer;
use crate::wallet::asset_lock::orchestration::refuse_uncreditable_addresses;
use crate::wallet::identity::network::NoStoredKeyAddressSigner;
use crate::wallet::platform_wallet::BegunAddressSpend;
use crate::wallet::PlatformAddressWallet;
use crate::write_evidence::Written;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;

use super::admission_reserve::{transfer_admission_reserve, transfer_storage_estimate};
use super::archive_reserve::{archive_fee_of_size, ArchiveReserve};
use super::p2pqkh::p2pqkh_addresses_since;
use super::spend::{gates_of, AddressSpend, SignedAddressSpend};
pub use super::InputSelection;
use super::{
    address_lookup_batches, checked_sum_credits, saturating_sum_credits, P2pqkhAddressBook,
};

mod plan;

pub(crate) use plan::refuse_fee_above_limit;
use plan::require_auto_fee_strategy;
pub use plan::{TransferPlan, TransferPreflight};

/// Each input of a spend, with the nonce it is spent with and the credits taken from it.
type InputsWithNonces = BTreeMap<PlatformAddress, (AddressNonce, Credits)>;

/// Address-keyed step in a fee strategy.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FeeStrategyStepByAddress {
    /// Deduct fee from the named input address's remaining balance.
    DeductFromInputAddress(PlatformAddress),
    /// Reduce the named output address's credited amount by the fee.
    ReduceOutputAddress(PlatformAddress),
}

/// Address-keyed analogue of [`AddressFundsFeeStrategy`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeeStrategyByAddress(pub Vec<FeeStrategyStepByAddress>);

/// Errors specific to lowering [`FeeStrategyByAddress`] to [`AddressFundsFeeStrategy`]. Folds into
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
    /// `inputs` and `outputs` MUST be the FINAL maps the signer will use — i.e. for outputs, the
    /// post-`augment_outputs_with_change` map containing the change row when applicable. Calling
    /// this before augmentation will produce incorrect indexes.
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

/// A transfer the wallet was asked for and has not sent yet, from
/// [`PlatformAddressWallet::begin_transfer`], the only place that makes one.
///
/// Every other transfer from the account that is recorded from then on counts as an earlier one,
/// also when it has executed and is closed by the time this one is sent. This one is then refused
/// with [`PlatformWalletError::EarlierOperationExecuted`], so what the host reads in between (the
/// recovery phrase) opens no gap in which the same payment goes out twice.
///
/// It holds up no other call. Dropped, it has sent nothing and leaves nothing behind.
#[must_use = "a transfer that was begun is not sent yet"]
pub struct BegunTransfer {
    pub(super) wallet: PlatformAddressWallet,
    pub(super) spend: BegunAddressSpend,
    pub(super) inputs: InputSelection,
    pub(super) outputs: BTreeMap<PlatformAddress, Credits>,
    fee_strategy: AddressFundsFeeStrategy,
    max_fee_credits: Option<Credits>,
}

impl BegunTransfer {
    /// Send it, signed with `address_signer` ([`PlatformAddressWallet::transfer_within_fee_limit`]).
    pub(super) async fn send<S: Signer<PlatformAddress> + Send + Sync>(
        self,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let Self {
            wallet,
            spend,
            inputs,
            outputs,
            fee_strategy,
            max_fee_credits,
        } = self;
        if max_fee_credits.is_none() {
            return wallet
                .send_transfer(
                    spend,
                    inputs,
                    outputs,
                    fee_strategy,
                    None,
                    platform_version,
                    address_signer,
                )
                .await;
        }
        let address_signer = NoStoredKeyAddressSigner::new(address_signer);
        wallet
            .send_transfer(
                spend,
                inputs,
                outputs,
                fee_strategy,
                max_fee_credits,
                None,
                &address_signer,
            )
            .await
            .map_err(|error| {
                if address_signer.refused_a_stored_key() {
                    stored_input_key_transfer_refusal()
                } else {
                    error
                }
            })
    }

    /// Leave behind what this transfer does when it runs to its end: a record that executed and
    /// is closed. Nothing is signed or sent.
    #[cfg(any(test, feature = "test-utils"))]
    pub async fn execute_for_test(self) {
        self.wallet.execute_begun_for_test(self.spend).await;
    }
}

impl PlatformAddressWallet {
    /// As [`Self::transfer_needs_p2pqkh_seed`], but before asking for the seed refuse
    /// outputs the SDK or the verified network version already rules out. This adds no
    /// network query. [`Self::transfer`] still checks the current version before spending.
    pub(super) async fn transfer_with_outputs_needs_p2pqkh_seed(
        &self,
        account_index: u32,
        inputs: &InputSelection,
        outputs: &BTreeMap<PlatformAddress, Credits>,
    ) -> WalletResult<bool> {
        if !self
            .transfer_needs_p2pqkh_seed(account_index, inputs)
            .await?
        {
            return Ok(false);
        }
        // The input check may have learned that the network has reached the P2PQKH
        // version even if this SDK is still cold. An older observation cannot rule
        // out activation, so in that case check only the SDK's own output rules.
        let verified = self
            .sdk
            .protocol_version_info()
            .verified_version
            .filter(|version| *version >= p2pqkh_addresses_since());
        let version = self.sdk.version();
        let credited: Vec<_> = outputs.keys().collect();
        refuse_uncreditable_addresses(
            &credited,
            StateTransitionType::AddressFundsTransfer,
            version,
            verified.is_some(),
            || std::future::ready(Ok(verified.unwrap_or(version.protocol_version))),
        )
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
        Ok(true)
    }

    /// Transfer credits between platform addresses.
    ///
    /// Input addresses can be specified explicitly or selected automatically from the account via
    /// [`InputSelection::Auto`]. When `platform_version` is `None`, the wallet's SDK version
    /// (`self.sdk.version()`) drives fee estimation and every version-keyed limit
    /// (`min_input_amount`, `max_address_inputs`) during auto-selection — the same source the UI
    /// preflight reads, so the submit gate and the spend path never diverge on a non-latest-pinned
    /// SDK. An explicit `Some(v)` is honored as given.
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
    /// `BTreeMap<PlatformAddress, Credits>` — keyed by address, iterated in lexicographic order.
    /// This is also the index space resolved by the fee-strategy `ReduceOutput(i)`: index 0 is the
    /// lex-smallest output address, not the first one supplied by the caller. The parameter type
    /// `BTreeMap` is chosen to make this canonical ordering explicit at the type signature;
    /// duplicate destination addresses are structurally impossible.
    ///
    /// # The evidence
    ///
    /// A transfer is one state transition, and it succeeds once it is proved executed. What
    /// changed comes with what its wait established
    /// ([`WriteStep::AddressFundsTransfer`](crate::write_evidence::WriteStep)), or with
    /// [`AbsentWait::ProvedByLaterRead`](crate::write_evidence::AbsentWait) and no change when
    /// that wait returned no verified result: only a proved block that holds the transfer's own
    /// transition, with result code 0, shows it executed, so the read pins this call's
    /// transition. The balances are then in the wallet's state, or are written there later, and
    /// the pending operation stays open until they are.
    pub async fn transfer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.transfer_within_fee_limit(
            account_index,
            input_selection,
            outputs,
            fee_strategy,
            None,
            platform_version,
            address_signer,
        )
        .await
    }

    /// [`Self::transfer`], refused when it would keep more for its fee than the caller agreed
    /// to: `max_fee_credits` is the highest [`TransferPlan::fee_reserve`] the transfer may have,
    /// the figure [`Self::preflight_transfer`] showed. `None` sets no limit.
    ///
    /// The limit is checked once the inputs are known and before anything is signed, so a
    /// transfer whose inputs or protocol version changed since the fee was shown (credits
    /// arrived on a `P2pqkh` address, the network began charging the archive fee) is refused
    /// with [`PlatformWalletError::AddressFeeAboveLimit`] and sends nothing.
    ///
    /// With a limit the figure is worked out at the protocol version the SDK holds once the
    /// inputs were looked up, the version it builds the transfer under, and `platform_version`
    /// is not used. A signer that asks Platform to store an input's public key, which the
    /// figure does not cover, is refused too.
    #[allow(clippy::too_many_arguments)] // `transfer` and the limit
    pub async fn transfer_within_fee_limit<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.begin_transfer(
            account_index,
            input_selection,
            outputs,
            fee_strategy,
            max_fee_credits,
        )?
        .send(platform_version, address_signer)
        .await
    }

    /// Begin the transfer [`Self::transfer_within_fee_limit`] sends, without waiting for anything:
    /// the first step of a host that has to read the recovery phrase before it can send one
    /// ([`BegunTransfer`]).
    ///
    /// # Errors
    /// All of them are refusals before anything was sent: a malformed transfer, a wallet that was
    /// removed, and [`PlatformWalletError::PendingOperationStore`] when the wallet's earlier
    /// operations could not be read.
    pub fn begin_transfer(
        &self,
        account_index: u32,
        inputs: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
    ) -> WalletResult<BegunTransfer> {
        require_transfer_well_formed(&inputs, &outputs, &fee_strategy)
            .map_err(PlatformWalletError::before_dispatch)?;
        let spend = self.begin_spend(AddressSpend::Transfer(AddressFundsTransfer {
            account_index,
        }))?;
        Ok(BegunTransfer {
            wallet: self.clone(),
            spend,
            inputs,
            outputs,
            fee_strategy,
            max_fee_credits,
        })
    }

    /// The transfer as a pending operation of the wallet: recorded before it is signed, stored
    /// before it is sent, and open until its outcome is proved.
    ///
    /// Until then a second transfer from the account is refused, and so is any other spend from
    /// the addresses this one takes from. Every error before the send is `NotSent`.
    #[allow(clippy::too_many_arguments)] // `transfer_within_fee_limit`
    async fn send_transfer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        begun: BegunAddressSpend,
        input_selection: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let account_index = begun.account_index();
        let sign = |admission, input_selection| {
            self.sign_transfer(
                admission,
                account_index,
                input_selection,
                outputs,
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

    /// Ask the network whether it takes a transfer to these addresses, choose the inputs, then
    /// build, record and sign it. Nothing is sent.
    ///
    /// This starts once the wallet's earlier operations are settled
    /// ([`PlatformWallet::spend_from_addresses`](crate::PlatformWallet)): the nonces of the
    /// inputs are read here, and an open transfer that closed while the network is asked would
    /// no longer refuse this one.
    #[allow(clippy::too_many_arguments)] // `transfer_within_fee_limit`
    pub(crate) async fn sign_transfer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        admission: Admission,
        account_index: u32,
        input_selection: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        max_fee_credits: Option<Credits>,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<SignedAddressSpend> {
        self.require_network_takes_transfer(&input_selection, &outputs)
            .await?;
        let (inputs, version) = match max_fee_credits {
            Some(max_fee_credits) => {
                self.inputs_held_to(
                    account_index,
                    input_selection,
                    &outputs,
                    &fee_strategy,
                    max_fee_credits,
                    address_signer,
                )
                .await?
            }
            None => {
                self.inputs_with_no_fee_limit(
                    account_index,
                    input_selection,
                    &outputs,
                    &fee_strategy,
                    platform_version,
                    address_signer,
                )
                .await?
            }
        };
        self.sign_address_spend(
            admission,
            AddressSpend::Transfer(AddressFundsTransfer { account_index }),
            gates_of(inputs.keys()),
            version,
            AddressFundsTransferTransition::try_from_inputs_with_signer(
                inputs,
                outputs,
                fee_strategy,
                address_signer,
                0,
                version,
            ),
        )
        .await
    }

    /// The inputs of a transfer with no limit on its fee, each with the nonce it is spent with,
    /// and the protocol version to build the transfer under.
    async fn inputs_with_no_fee_limit<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &AddressFundsFeeStrategy,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> WalletResult<(InputsWithNonces, &'static PlatformVersion)> {
        let inputs = match input_selection {
            InputSelection::Explicit(inputs) => self.with_next_nonces(&inputs).await?,
            InputSelection::ExplicitWithNonces(inputs) => inputs,
            InputSelection::AutoForAmount(_) => {
                return Err(amount_selection_is_withdrawal_only());
            }
            InputSelection::Auto => {
                let (plan, _) = self
                    .plan_transfer(
                        account_index,
                        outputs,
                        fee_strategy,
                        address_signer,
                        platform_version,
                    )
                    .await?;
                self.with_next_nonces(&plan.inputs).await?
            }
        };
        Ok((inputs, self.sdk.version()))
    }

    /// The inputs of a transfer that must not keep more than `max_fee_credits` for its fee, each
    /// with the nonce it is spent with, and the protocol version to build the transfer under.
    ///
    /// The fee is compared at that version. The SDK learns the network's version from the
    /// answers it reads, so the nonces of the inputs are read first and the fee is compared at
    /// the version the SDK holds then.
    async fn inputs_held_to<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &AddressFundsFeeStrategy,
        max_fee_credits: Credits,
        address_signer: &S,
    ) -> WalletResult<(InputsWithNonces, &'static PlatformVersion)> {
        match input_selection {
            InputSelection::Explicit(inputs) => {
                let with_nonces = self.with_next_nonces(&inputs).await?;
                let version = self.sdk.version();
                refuse_fee_above_limit(
                    self.fee_reserve_of_named_inputs(&inputs, outputs, fee_strategy, version)?,
                    Some(max_fee_credits),
                )?;
                Ok((with_nonces, version))
            }
            InputSelection::ExplicitWithNonces(inputs) => {
                let taken: BTreeMap<PlatformAddress, Credits> = inputs
                    .iter()
                    .map(|(address, (_, credits))| (*address, *credits))
                    .collect();
                // Read for the network's version alone: the nonces are the caller's.
                self.with_next_nonces(&taken).await?;
                let version = self.sdk.version();
                refuse_fee_above_limit(
                    self.fee_reserve_of_named_inputs(&taken, outputs, fee_strategy, version)?,
                    Some(max_fee_credits),
                )?;
                Ok((inputs, version))
            }
            InputSelection::AutoForAmount(_) => Err(amount_selection_is_withdrawal_only()),
            InputSelection::Auto => {
                // The version the fee was worked out at, and not one read afterwards.
                let (plan, planned_at) = self
                    .plan_transfer(account_index, outputs, fee_strategy, address_signer, None)
                    .await?;
                refuse_fee_above_limit(plan.fee_reserve, Some(max_fee_credits))?;
                let with_nonces = self.with_next_nonces(&plan.inputs).await?;
                let version = self.sdk.version();
                let built_at = version.protocol_version;
                if built_at != planned_at {
                    return Err(PlatformWalletError::AddressOperation(format!(
                        "the network moved from protocol version {planned_at} to {built_at} \
                         while the transfer was planned, so its fee is not the one that was \
                         compared with the limit; nothing was sent. Send it again."
                    )));
                }
                Ok((with_nonces, version))
            }
        }
    }

    /// Refuse a transfer that names an address the network does not take, before anything is
    /// built.
    async fn require_network_takes_transfer(
        &self,
        input_selection: &InputSelection,
        outputs: &BTreeMap<PlatformAddress, Credits>,
    ) -> WalletResult<()> {
        // Refused before anything is asked or built: a node of a network without the address
        // types refuses even the nonce lookup of such an input, and the transfer that pays to
        // one. Inputs picked automatically are held to the same answer where they are picked.
        if names_a_post_quantum_address(input_selection, outputs) {
            self.require_p2pqkh_addresses_active(
                "the transfer names a post-quantum address and was not built",
                "broadcast_state_transition",
                "a transfer that names a post-quantum Platform address",
            )
            .await?;
        }
        // An output of a type that is no longer credited is refused here, with the consensus
        // error a node gives the transfer, so that the refusal also says that nothing was sent.
        // It is judged at this SDK's version and at the version the network runs now (one
        // proved query, as before an asset lock is funded): an SDK that has not learned the
        // network's version yet, or is pinned below it, would otherwise build and send what
        // the network refuses, or refuse it itself only after it was built.
        let credited: Vec<&PlatformAddress> = outputs.keys().collect();
        refuse_uncreditable_addresses(
            &credited,
            StateTransitionType::AddressFundsTransfer,
            self.sdk.version(),
            true,
            || self.sdk.network_protocol_version_now(),
        )
        .await
    }

    /// `inputs` with the nonce each is spent with next, read from Platform. The proved answer
    /// also brings an SDK that tracks the network up to the network's version. A failure here
    /// is before anything was signed.
    pub(super) async fn with_next_nonces(
        &self,
        inputs: &BTreeMap<PlatformAddress, Credits>,
    ) -> WalletResult<InputsWithNonces> {
        fetch_inputs_with_nonce(self.sdk.as_ref(), inputs)
            .await
            .map_err(|error| promote_address_nonce_error_or_sdk(error).before_dispatch())?
            .into_iter()
            .map(|(address, (nonce, credits))| {
                let next = nonce.checked_add(1).ok_or_else(|| {
                    PlatformWalletError::AddressOperation(format!(
                        "address {address} has no nonce left to spend with"
                    ))
                    .before_dispatch()
                })?;
                Ok((address, (next, credits)))
            })
            .collect()
    }

    /// Transfer credits with an address-keyed fee strategy and an optional
    /// "change address" override.
    ///
    /// # When to use
    ///
    /// Use this wrapper when you want to identify the fee-bearing row by [`PlatformAddress`] and/or
    /// want the wallet to compute a change output from over-funded explicit inputs. For
    /// [`InputSelection::Auto`] or index-based fee strategies, use [`Self::transfer`] directly —
    /// this wrapper rejects `Auto` because the auto-selector leaves no surplus to route as change.
    ///
    /// The fee-bearing row is identified by [`PlatformAddress`] rather than by index — the wrapper
    /// lowers [`FeeStrategyByAddress`] to the consensus [`AddressFundsFeeStrategy`] AFTER
    /// `user_outputs` has been augmented with the change row, so indexes always resolve against the
    /// final lex-ordered outputs map the signer will see. This eliminates a class of misrouting
    /// bugs where inserting a change address shifts the post-canonicalisation index of one or more
    /// user outputs.
    ///
    /// When `output_change_address` is `Some(change_addr)`, the wrapper adds a change output
    /// absorbing `Σ consumed − Σ user_outputs` so the `Σ inputs == Σ outputs` invariant holds. When
    /// `None`, the user outputs are forwarded as-is.
    ///
    /// Requires [`InputSelection::Explicit`] or [`InputSelection::ExplicitWithNonces`] —
    /// auto-selection trims inputs to a covering prefix (no residual to route as change) and
    /// address-keyed lowering needs the inputs map known up front. Callers who want auto-selection
    /// should use [`Self::transfer`] directly.
    ///
    /// Under `DeductFromInputAddress(_)` the caller MUST reserve fee headroom on the targeted input
    /// (i.e. its map value must be strictly below its on-chain balance by at least the estimated
    /// fee); otherwise the chain rejects the transition with `fee_fully_covered = false`. Under
    /// `ReduceOutputAddress(_)` callers may pass the full balances; the named output absorbs the
    /// fee.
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
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        if fee_strategy.0.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "fee_strategy must contain at least one step".to_string(),
            ));
        }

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

        let version = platform_version.unwrap_or_else(|| self.sdk.version());

        let final_outputs = match output_change_address {
            Some(change_addr) => {
                validate_change_address(&change_addr, &user_outputs, inputs_for_resolve.keys())?;
                let input_sum = checked_sum_credits(inputs_for_resolve.values().copied())?;
                augment_outputs_with_change(user_outputs, change_addr, input_sum, version)?
            }
            None => user_outputs,
        };

        let indexed_fee_strategy = fee_strategy.to_indexed(&inputs_for_resolve, &final_outputs)?;

        // With more steps than one, another row may pay what this output cannot.
        let archive_reserve = match indexed_fee_strategy.as_slice() {
            [AddressFundsFeeStrategyStep::ReduceOutput(_)] => {
                let p2pqkh_key_types = self
                    .p2pqkh_book()
                    .records()
                    .map(|record| (record.address(), record.slot.branch.key_type))
                    .collect();
                least_archive_fee(
                    &inputs_for_resolve,
                    &final_outputs,
                    &indexed_fee_strategy,
                    &p2pqkh_key_types,
                    version,
                )?
            }
            _ => 0,
        };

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
                )
                .saturating_add(archive_reserve);
                // Alone, this output pays all of it, and the network asks at least its
                // estimate of the storage (platform#3040).
                let estimated_fee = if indexed_fee_strategy.len() == 1 {
                    estimated_fee.max(
                        transfer_storage_estimate(
                            inputs_for_resolve.keys().chain(final_outputs.keys()),
                            version,
                        )
                        .saturating_add(archive_reserve),
                    )
                } else {
                    estimated_fee
                };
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

    #[cfg(test)]
    async fn auto_select_inputs<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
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

    /// Inputs of `account_index` that fund an identity with `amount` credits. `fees` is asked
    /// once, with the candidates and the key type of each `P2pqkh` one among them, for the fee
    /// the first input keeps for a selection of them: after the candidates were looked up, which
    /// brings an SDK that tracks the network up to the network's version.
    pub(crate) async fn auto_select_identity_funding_inputs<S, F>(
        &self,
        account_index: u32,
        amount: Credits,
        excluded: &BTreeMap<PlatformAddress, Credits>,
        fees: impl FnOnce(
            &AutoSelectCandidates,
            &BTreeMap<PlatformAddress, KeyType>,
        ) -> Result<F, PlatformWalletError>,
        create_size: impl Fn(
            &BTreeMap<PlatformAddress, Credits>,
            &BTreeMap<PlatformAddress, KeyType>,
        ) -> WalletResult<usize>,
        address_signer: &S,
    ) -> WalletResult<BTreeMap<PlatformAddress, Credits>>
    where
        S: Signer<PlatformAddress>,
        F: Fn(&AutoSelectCandidates) -> Credits,
    {
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, excluded, address_signer, None)
            .await?;
        let fee_for_inputs = fees(&candidates, &p2pqkh_key_types)?;
        select_identity_funding_inputs_within_limits(
            candidates,
            amount,
            fee_for_inputs,
            |selected| create_size(selected, &p2pqkh_key_types),
            &p2pqkh_key_types,
            platform_version,
        )
    }

    pub(super) async fn spendable_candidate_addresses<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> WalletResult<(
        BTreeSet<PlatformAddress>,
        BTreeMap<PlatformAddress, KeyType>,
    )> {
        let p2pkh_addresses = self.candidate_address_set(account_index).await?;
        let p2pqkh_addresses = p2pqkh_addresses_of_account(&self.p2pqkh_book(), account_index);
        let (mut candidate_addresses, mut p2pqkh_key_types) =
            auto_select_candidate_addresses(p2pkh_addresses, p2pqkh_addresses, address_signer);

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

    async fn auto_select_candidates<'v, S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        address_signer: &S,
        explicit_version: Option<&'v PlatformVersion>,
    ) -> WalletResult<(
        AutoSelectCandidates,
        BTreeMap<PlatformAddress, KeyType>,
        &'v PlatformVersion,
    )> {
        let (candidate_addresses, p2pqkh_key_types) = self
            .spendable_candidate_addresses(account_index, address_signer, explicit_version)
            .await?;

        let lookup_limit = explicit_version
            .unwrap_or_else(|| self.sdk.version())
            .drive_abci
            .query
            .max_returned_elements as usize;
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
        // Read after the lookup, which brings an SDK that tracks the network up to the network's
        // version: the fee is worked out at the version the transfer is sent under.
        let platform_version = explicit_version.unwrap_or_else(|| self.sdk.version());
        let min_input_amount = platform_version
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount;
        let candidates = build_auto_select_candidates(
            address_balances.iter().copied(),
            outputs,
            min_input_amount,
        );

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
}

/// A signer asked Platform to store an input's public key in a transfer held to a fee limit.
fn stored_input_key_transfer_refusal() -> PlatformWalletError {
    PlatformWalletError::AddressOperation(
        "The address signer asked Platform to store an input's public key, which costs more \
         than the fee the transfer was limited to; nothing was sent. Sign without storing \
         keys, or give no fee limit."
            .to_string(),
    )
    .before_dispatch()
}

pub(super) fn amount_selection_is_withdrawal_only() -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(
        "InputSelection::AutoForAmount is for withdrawals; a transfer takes its amount \
         from the outputs, so use InputSelection::Auto"
            .to_string(),
    )
}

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

fn enforce_max_address_inputs(
    selected: &BTreeMap<PlatformAddress, Credits>,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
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

pub(super) fn p2pqkh_addresses_of_account(
    book: &P2pqkhAddressBook,
    account_index: u32,
) -> Vec<(PlatformAddress, KeyType)> {
    book.records()
        .filter(|record| record.slot.branch.account_index == account_index)
        .map(|record| (record.address(), record.slot.branch.key_type))
        .collect()
}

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

/// Refuse a transfer that is wrong whatever the network runs.
fn require_transfer_well_formed(
    input_selection: &InputSelection,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &AddressFundsFeeStrategy,
) -> WalletResult<()> {
    if outputs.is_empty() {
        return Err(PlatformWalletError::AddressOperation(
            "Transfer requires at least one output address".to_string(),
        ));
    }
    let names_no_input = match input_selection {
        InputSelection::Explicit(inputs) => inputs.is_empty(),
        InputSelection::ExplicitWithNonces(inputs) => inputs.is_empty(),
        InputSelection::Auto => {
            require_auto_fee_strategy(fee_strategy)?;
            false
        }
        InputSelection::AutoForAmount(_) => return Err(amount_selection_is_withdrawal_only()),
    };
    if names_no_input {
        return Err(PlatformWalletError::AddressOperation(
            "Transfer requires at least one input address".to_string(),
        ));
    }
    Ok(())
}

/// Whether a transfer names an address of a type that exists from the version `P2pqkh`
/// addresses do (`P2pqkh` or `P2pqsh`) before any input is selected for it: a `P2pqkh` address
/// among the inputs the caller chose, or either type among `outputs`.
fn names_a_post_quantum_address(
    input_selection: &InputSelection,
    outputs: &BTreeMap<PlatformAddress, Credits>,
) -> bool {
    names_a_post_quantum_input(input_selection)
        || outputs
            .keys()
            .any(|address| address.initial_protocol_version() >= p2pqkh_addresses_since())
}

/// Whether the caller chose an address of a type that exists from the version of the
/// post-quantum addresses (`P2pqkh`, `P2pqsh`) as an input: the same reading of an address as
/// for an output. Inputs the wallet is to choose name none.
pub(super) fn names_a_post_quantum_input(input_selection: &InputSelection) -> bool {
    let post_quantum =
        |address: &PlatformAddress| address.initial_protocol_version() >= p2pqkh_addresses_since();
    match input_selection {
        InputSelection::Explicit(inputs) => inputs.keys().any(post_quantum),
        InputSelection::ExplicitWithNonces(inputs) => inputs.keys().any(post_quantum),
        InputSelection::Auto | InputSelection::AutoForAmount(_) => false,
    }
}

fn explicit_version_is_below(
    explicit_version: Option<&PlatformVersion>,
    since: ProtocolVersion,
) -> bool {
    explicit_version.is_some_and(|version| version.protocol_version < since)
}

fn p2pqkh_candidates_since(
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Option<ProtocolVersion> {
    p2pqkh_key_types
        .keys()
        .map(PlatformAddress::initial_protocol_version)
        .max()
}

fn select_auto_inputs_within_limits(
    candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
    let size_of = |selected: &BTreeMap<PlatformAddress, Credits>| {
        selected_transfer_size(
            selected,
            outputs,
            fee_strategy,
            p2pqkh_key_types,
            platform_version,
        )
    };
    let archive_reserve = ArchiveReserve::new(&candidates, size_of, platform_version)?;
    let select = |candidates: Vec<(PlatformAddress, Credits)>| {
        let selection = match fee_strategy {
            [AddressFundsFeeStrategyStep::DeductFromInput(0)] => select_inputs_deduct_from_input(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                &archive_reserve,
                platform_version,
            ),
            [AddressFundsFeeStrategyStep::ReduceOutput(0)] => select_inputs_reduce_output(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                &archive_reserve,
                platform_version,
            ),
            _ => Err(PlatformWalletError::AddressOperation(
                "auto_select_inputs supports fee_strategy = [DeductFromInput(0)] \
                 or [ReduceOutput(0)]; other shapes must use InputSelection::Explicit"
                    .to_string(),
            )),
        };
        selection.and_then(|selected| {
            enforce_max_address_inputs(&selected, platform_version).map(|()| selected)
        })
    };

    let refusal = match select(candidates.clone()) {
        Ok(preferred) => {
            match transfer_size_refusal(&preferred, size_of(&preferred)?, platform_version) {
                None => return Ok(preferred),
                Some(too_large) => too_large,
            }
        }
        // The largest balances may not cover their own archive fee where inputs with smaller
        // witnesses do.
        Err(refusal) if archive_reserve.is_charged() => refusal,
        Err(refusal) => return Err(refusal),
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
    .ok_or(refusal)
}

fn smallest_selection_that_fits(
    candidates: &[(PlatformAddress, Credits)],
    total_output: Credits,
    first_input_pays_the_fee: bool,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    select: impl Fn(AutoSelectCandidates) -> WalletResult<BTreeMap<PlatformAddress, Credits>>,
    size_of: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> WalletResult<usize>,
    platform_version: &PlatformVersion,
) -> WalletResult<Option<BTreeMap<PlatformAddress, Credits>>> {
    if saturating_sum_credits(candidates.iter().map(|(_, balance)| *balance)) < total_output {
        return Ok(None);
    }
    let mut looked_at: BTreeSet<Vec<PlatformAddress>> = BTreeSet::new();
    let mut best: Option<(usize, usize, BTreeMap<PlatformAddress, Credits>)> = None;
    each_input_set_by_witness_kind(
        candidates,
        first_input_pays_the_fee,
        p2pqkh_key_types,
        platform_version,
        |subset| {
            if saturating_sum_credits(subset.iter().map(|(_, balance)| *balance)) < total_output {
                return Ok(());
            }
            let Ok(selected) = select(subset) else {
                return Ok(());
            };
            if !looked_at.insert(selected.keys().copied().collect()) {
                return Ok(());
            }
            let size = size_of(&selected)?;
            if validate_state_transition_size(size as u64, platform_version).is_err() {
                return Ok(());
            }
            let fewer_or_smaller = best
                .as_ref()
                .is_none_or(|(inputs, bytes, _)| (selected.len(), size) < (*inputs, *bytes));
            if fewer_or_smaller {
                best = Some((selected.len(), size, selected));
            }
            Ok(())
        },
    )?;
    Ok(best.map(|(_, _, selected)| selected))
}

/// Hands `visit` every set of inputs [`smallest_selection_that_fits`] selects from, largest
/// balance first: so many of the largest of each witness kind, within the inputs the version
/// allows. Where the first input pays the fee, each candidate takes that place in turn, beside
/// candidates of higher addresses.
///
/// The preflight's most that can be sent goes through the same sets, so that the most it finds
/// is the most of a set the selection can take.
pub(super) fn each_input_set_by_witness_kind(
    candidates: &[(PlatformAddress, Credits)],
    first_input_pays_the_fee: bool,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
    mut visit: impl FnMut(AutoSelectCandidates) -> WalletResult<()>,
) -> WalletResult<()> {
    let first_inputs: Vec<Option<(PlatformAddress, Credits)>> = if first_input_pays_the_fee {
        candidates.iter().copied().map(Some).collect()
    } else {
        vec![None]
    };
    let max_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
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
            subset.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
            visit(subset)?;
        }
    }
    Ok(())
}

pub(super) type AutoSelectCandidates = Vec<(PlatformAddress, Credits)>;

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

fn transfer_size_with_full_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> WalletResult<Option<usize>> {
    let Some(input_witnesses) = inputs
        .keys()
        .map(|address| {
            AddressWitness::unsigned_placeholder(address, p2pqkh_key_types.get(address).copied())
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    serialized_transfer_size(
        inputs,
        AddressNonce::MAX,
        outputs,
        fee_strategy,
        input_witnesses,
        platform_version,
    )
    .map(Some)
}

fn serialized_transfer_size(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    nonce: AddressNonce,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    input_witnesses: Vec<AddressWitness>,
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    AddressFundsTransferTransition::from_inputs_with_witnesses(
        inputs
            .iter()
            .map(|(address, credits)| (*address, (nonce, *credits)))
            .collect(),
        outputs.clone(),
        fee_strategy.to_vec(),
        input_witnesses,
        0,
        platform_version,
    )
    .and_then(|transition| transition.serialize_to_bytes())
    .map(|bytes| bytes.len())
    .map_err(|e| {
        PlatformWalletError::AddressOperation(format!(
            "could not work out the size of the transfer: {e}"
        ))
    })
}

/// The least archive fee a transfer from inputs the caller named can be charged. How the caller's
/// signer witnesses them is not known here: a `P2pqkh` input is counted without its public key,
/// which Platform may already store, and one whose witness the address does not show with none, so
/// that a transfer is refused over this only when the network would refuse it.
fn least_archive_fee(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(0);
    }
    let input_witnesses = inputs
        .keys()
        .filter_map(|address| {
            AddressWitness::unsigned_placeholder(address, p2pqkh_key_types.get(address).copied())
        })
        .map(|witness| match witness {
            AddressWitness::P2pqkh {
                key_type,
                signature,
                ..
            } => AddressWitness::P2pqkhStoredKey {
                key_type,
                signature,
            },
            witness => witness,
        })
        .collect();
    let size = serialized_transfer_size(
        inputs,
        0,
        outputs,
        fee_strategy,
        input_witnesses,
        platform_version,
    )?;
    Ok(archive_fee_of_size(size as u64, platform_version))
}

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

fn selected_transfer_size(
    selected: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> WalletResult<usize> {
    transfer_size_with_full_witnesses(
        selected,
        outputs,
        fee_strategy,
        p2pqkh_key_types,
        platform_version,
    )?
    .ok_or_else(|| {
        PlatformWalletError::AddressOperation(
            "Internal selection error: a selected input has no witness of a known size".to_string(),
        )
    })
}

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

fn select_inputs_deduct_from_input(
    candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    archive_reserve: &ArchiveReserve,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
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
    select_inputs_paying_the_fee_from_the_first_input(
        candidates,
        total_output,
        |inputs| {
            transfer_admission_reserve(
                inputs.iter().map(|(address, _)| address),
                outputs.keys(),
                platform_version,
            )
            .saturating_add(archive_reserve.for_inputs(inputs))
        },
        platform_version,
    )
}

pub(crate) fn select_inputs_paying_the_fee_from_the_first_input(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    total_output: Credits,
    fee_for_inputs: impl Fn(&AutoSelectCandidates) -> Credits,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));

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
    let mut last_estimated_fee: Credits = 0;
    let mut feasible: Option<(PlatformAddress, Credits, Credits, Credits)> = None;

    for (address, balance) in candidates {
        prefix.push((address, balance));
        accumulated = accumulated.saturating_add(balance);

        let estimated_fee = fee_for_inputs(&prefix);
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
    let selected_inputs: AutoSelectCandidates = selected
        .iter()
        .map(|(address, credits)| (*address, *credits))
        .chain([(fee_target_addr, fee_target_balance)])
        .collect();
    let estimated_fee = fee_for_inputs(&selected_inputs);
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
pub(crate) fn select_identity_funding_inputs(
    candidates: AutoSelectCandidates,
    amount: Credits,
    fee_for_inputs: impl Fn(&AutoSelectCandidates) -> Credits,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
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

pub(crate) fn select_identity_funding_inputs_within_limits(
    candidates: AutoSelectCandidates,
    amount: Credits,
    fee_for_inputs: impl Fn(&AutoSelectCandidates) -> Credits,
    create_size: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> Result<usize, PlatformWalletError>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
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
    let smallest_that_fits = || {
        smallest_selection_that_fits(
            &candidates,
            amount,
            true,
            p2pqkh_key_types,
            select,
            &create_size,
            platform_version,
        )
    };
    let preferred = match select_identity_funding_inputs(
        candidates.clone(),
        amount,
        &fee_for_inputs,
        platform_version,
    ) {
        Ok(preferred) => preferred,
        // The largest balances may not cover their own archive fee where inputs with smaller
        // witnesses do.
        Err(refusal) if platform_version.dpp.methods.archive_fee.is_some() => {
            return smallest_that_fits()?.ok_or(refusal);
        }
        Err(refusal) => return Err(refusal),
    };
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
    smallest_that_fits()?.ok_or(refusal)
}

fn select_inputs_reduce_output(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    archive_reserve: &ArchiveReserve,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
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

    // Output 0 pays the whole fee, so it is held to all the network asks for (platform#3040).
    let inputs = selected.iter().map(|(a, credits)| (*a, *credits)).collect();
    let estimated_fee =
        transfer_admission_reserve(selected.keys(), outputs.keys(), platform_version)
            .saturating_add(archive_reserve.for_inputs(&inputs));
    let output_0 = outputs.values().next().copied().unwrap_or(0);
    if output_0 < estimated_fee {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Output 0 ({} credits) cannot absorb estimated fee ({} credits) \
             under [ReduceOutput(0)]; raise output 0 or use a different fee strategy",
            output_0, estimated_fee,
        )));
    }

    let inputs_sum: Credits = selected.values().copied().sum();
    if inputs_sum != total_output {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: Σ inputs ({inputs_sum}) != Σ outputs ({total_output})"
        )));
    }

    Ok(selected)
}

fn validate_change_address<'a, I>(
    change_addr: &PlatformAddress,
    user_outputs: &BTreeMap<PlatformAddress, Credits>,
    inputs: I,
) -> WalletResult<()>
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

/// Augment `user_outputs` with an explicit change output absorbing the surplus `Σ inputs − Σ
/// user_outputs`. Caller MUST invoke [`validate_change_address`] first to rule out collisions; this
/// fn re-checks the user_outputs side defensively, rejects the no-surplus case, and rejects
/// residuals below the protocol per-output minimum (`OutputBelowMinimumError`, code 10810).
fn augment_outputs_with_change(
    mut user_outputs: BTreeMap<PlatformAddress, Credits>,
    change_addr: PlatformAddress,
    input_sum: Credits,
    platform_version: &PlatformVersion,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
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
mod archive_fee_tests;

#[cfg(test)]
mod auto_select_tests;

#[cfg(test)]
mod identity_funding_selection_tests;

#[cfg(test)]
pub(super) mod p2pqkh_auto_select_tests;
