//! Top-up an identity from platform addresses.

use crate::WalletResult;
use std::collections::BTreeMap;
use std::future::Future;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, KeyType};
use dpp::prelude::{AddressNonce, Identifier, UserFeeIncrease};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::dash_platform_queries::transition::validation::ensure_valid_state_transition_structure;
use dash_sdk::platform::transition::broadcast_request::{checked_broadcast_request, witness_limit};
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;

use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::Credits;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::split_form::{sign::AddressInput, RawStateTransition};
use dpp::state_transition::{StateTransition, StateTransitionEstimatedFeeValidation};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use dash_sdk::query_types::{AddressInfo, AddressInfos};

use crate::broadcast_outcome::{BroadcastDelivery, TrackedBroadcast};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::outbox::admission::Admission;
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::{AddressTopUp, OperationKind};
use crate::outbox::record::{Gate, IntentKey, OperationId};
use crate::outbox::{FurtherAttemptError, Reservation, SendError, Sent, SentDelivery};
use crate::wallet::platform_addresses::ArchiveReserve;
use crate::wallet::PlatformWallet;
use crate::write_evidence::{split_wait, WaitResult};
use crate::BlockTime;
use tokio::sync::RwLockReadGuard;

use super::*;

#[cfg(test)]
mod auto_input_tests;
#[cfg(test)]
mod external_identity_tests;

/// What the first input of an automatic address top-up keeps to pay the fee, for each number
/// of inputs a selection may have: `fee_reserve`, the credits the caller names, and never
/// less than the fee `platform_version` requires the paying input to afford for a top-up with
/// `user_fee_increase` (`calculate_min_required_fee_with_user_fee_increase`, the version's own
/// rule), below which the network refuses the top-up outright. The newest version this build knows
/// counts beside `platform_version`, the SDK's: an SDK pinned to an older one, or not told of the
/// upgrade yet, can meet a network that raises its minimum by the increase, as it does from
/// protocol version 16.
///
/// The caller names the reserve because nothing here can work the fee out: Drive charges the
/// paying input what it meters for the operations it runs, storage included, which the
/// version's rule, counting inputs alone, falls well short of, and no estimate of the metered
/// fee exists for this transition (platform#3040). What is kept and not charged stays on the
/// address.
///
/// The rule counts the inputs, not who they are, so placeholders of the right number stand in
/// for them. A selection of more inputs than a transition takes keeps what one of the most
/// inputs keeps: the selector's cap on the inputs refuses it, with its own reason. A rule that
/// cannot be worked out is `Credits::MAX`, which no input can keep: the selection is refused.
pub(crate) fn top_up_fee_for_inputs(
    fee_reserve: Credits,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> impl Fn(usize) -> Credits {
    let placeholder = |index: usize| {
        let mut hash = [0u8; 20];
        hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
        PlatformAddress::P2pkh(hash)
    };
    let max_inputs = usize::from(platform_version.dpp.state_transitions.max_address_inputs);
    let fees: Vec<Credits> = (0..=max_inputs)
        .map(|input_count| {
            let top_up = IdentityTopUpFromAddressesTransition::from(
                IdentityTopUpFromAddressesTransitionV0 {
                    inputs: (0..input_count)
                        .map(|index| (placeholder(index), (0, 0)))
                        .collect(),
                    user_fee_increase,
                    ..Default::default()
                },
            );
            [platform_version, PlatformVersion::latest()]
                .into_iter()
                .map(|version| {
                    top_up
                        .calculate_min_required_fee_with_user_fee_increase(version)
                        .unwrap_or(Credits::MAX)
                })
                .fold(fee_reserve, Credits::max)
        })
        .collect();
    move |input_count| {
        fees.get(input_count)
            .or(fees.last())
            .copied()
            .unwrap_or(Credits::MAX)
    }
}

// A P2PKH address determines its entire slot before the signer is called.
// Other forms need a script or key declaration the signer API does not expose.
fn split_top_up<'a>(
    mut inputs: impl Iterator<Item = &'a PlatformAddress>,
    platform_version: &PlatformVersion,
) -> bool {
    witness_limit(None, platform_version) > 0
        && inputs.all(|address| matches!(address, PlatformAddress::P2pkh(_)))
}

fn unsigned_split_top_up(
    identity_id: Identifier,
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> WalletResult<StateTransition> {
    match platform_version
        .dpp
        .state_transition_conversion_versions
        .identity_to_identity_top_up_from_addresses_transition
    {
        0 => Ok(StateTransition::from(
            IdentityTopUpFromAddressesTransitionV0 {
                inputs,
                identity_id,
                fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                user_fee_increase,
                ..Default::default()
            },
        )),
        v => Err(top_up_error(
            ProtocolError::UnknownVersionMismatch {
                method: "sign_top_up_from_addresses".to_string(),
                known_versions: vec![0],
                received: v,
            }
            .into(),
        )),
    }
}

fn split_pair(
    top_up: &StateTransition,
    platform_version: &PlatformVersion,
) -> WalletResult<RawStateTransition> {
    let raw = RawStateTransition::split(top_up, None, platform_version)
        .map_err(|e| top_up_error(e.into()))?;
    if raw
        .witness
        .as_ref()
        .is_some_and(|w| w.len() as u64 > witness_limit(None, platform_version))
    {
        return Err(PlatformWalletError::AddressOperation(
            "the top-up exceeds the block witness limit".into(),
        ));
    }
    Ok(raw)
}

/// The size, in bytes, the signed top-up of `identity_id` will have at most, submitted with
/// `user_fee_increase`, for a selection of inputs: a function of the inputs and the key type
/// of each `P2pqkh` one among them, for automatic selection to hold a selection to the size a
/// state transition may have.
///
/// The size is that of the transition serialized in the form the wallet signs
/// (`IdentityTopUpFromAddressesTransitionV0` under `[DeductFromInput(0)]`, no output), with
/// each input's full witness in place of its signature
/// (`AddressWitness::unsigned_placeholder`) and its nonce at its largest, so it is never below
/// the signed top-up's size. An input with no witness whose size the address shows is an
/// internal error: automatic selection offers none.
///
/// A selection whose top-up the rules of `platform_version()` refuse by its structure (an
/// amount below the least an identity may be funded with, for one) is refused here with the
/// rules' own error, so that the signer is not asked to sign what the wallet would then
/// refuse: the check is the one made of the signed top-up
/// (`ensure_valid_state_transition_structure`), and the placeholders stand in for the
/// witnesses it counts. `platform_version` is read when a selection is sized.
pub(crate) fn top_up_size_for_inputs<'v>(
    identity_id: Identifier,
    user_fee_increase: UserFeeIncrease,
    platform_version: impl Fn() -> &'v PlatformVersion,
) -> impl Fn(
    &BTreeMap<PlatformAddress, Credits>,
    &BTreeMap<PlatformAddress, KeyType>,
) -> WalletResult<usize> {
    move |inputs, p2pqkh_key_types| {
        let top_up =
            top_up_with_full_witnesses(identity_id, user_fee_increase, inputs, p2pqkh_key_types)?;
        let version = platform_version();
        ensure_valid_state_transition_structure(&top_up, version)
            .map_err(|e| top_up_error(e.into()))?;
        if split_top_up(inputs.keys(), version) {
            let raw = split_pair(&top_up, version)?;
            return Ok(raw.transaction.len() + raw.witness.as_ref().map_or(0, Vec::len));
        }
        serialized_top_up_size(&top_up)
    }
}

fn top_up_with_full_witnesses(
    identity_id: Identifier,
    user_fee_increase: UserFeeIncrease,
    inputs: &BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
) -> Result<StateTransition, PlatformWalletError> {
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
    Ok(StateTransition::from(
        IdentityTopUpFromAddressesTransition::from(IdentityTopUpFromAddressesTransitionV0 {
            inputs: inputs
                .iter()
                .map(|(address, credits)| (*address, (AddressNonce::MAX, *credits)))
                .collect(),
            output: None,
            identity_id,
            fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            user_fee_increase,
            input_witnesses,
        }),
    ))
}

fn serialized_top_up_size(top_up: &StateTransition) -> Result<usize, PlatformWalletError> {
    top_up
        .serialize_to_bytes()
        .map(|bytes| bytes.len())
        .map_err(|e| {
            PlatformWalletError::AddressOperation(format!(
                "could not work out the size of the identity's top-up: {e}"
            ))
        })
}

/// What the first input of an automatic address top-up keeps for a selection of `candidates`:
/// [`top_up_fee_for_inputs`] for their number, and the archive fee of the top-up's bytes on top.
/// The caller cannot name that part, as it does not know which inputs will be selected.
pub(crate) fn top_up_fee_for_selection<'v>(
    identity_id: Identifier,
    fee_reserve: Credits,
    user_fee_increase: UserFeeIncrease,
    candidates: &[(PlatformAddress, Credits)],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &'v PlatformVersion,
) -> Result<impl Fn(&Vec<(PlatformAddress, Credits)>) -> Credits + use<'v>, PlatformWalletError> {
    let metered = top_up_fee_for_inputs(fee_reserve, user_fee_increase, platform_version);
    let archive = ArchiveReserve::new(
        candidates,
        |inputs| {
            serialized_top_up_size(&top_up_with_full_witnesses(
                identity_id,
                user_fee_increase,
                inputs,
                p2pqkh_key_types,
            )?)
        },
        platform_version,
    )?;
    Ok(move |inputs: &Vec<(PlatformAddress, Credits)>| {
        // Oversized prefixes still need a finite estimate so the selector can report the input cap.
        let fee = if archive.is_charged()
            && inputs.len()
                <= usize::from(platform_version.dpp.state_transitions.max_address_inputs)
            && split_top_up(inputs.iter().map(|(address, _)| address), platform_version)
        {
            // P2PKH slots have fixed-width signatures. Their filled placeholders
            // give exactly the declared witness bytes, priced separately.
            let selected = inputs.iter().copied().collect();
            top_up_with_full_witnesses(identity_id, user_fee_increase, &selected, &BTreeMap::new())
                .and_then(|top_up| split_pair(&top_up, platform_version))
                .and_then(|raw| {
                    archive_fee(
                        ArchiveBytes {
                            tx_bytes: raw.transaction.len() as u64,
                            declared_witness_bytes: raw.witness.as_ref().map_or(0, Vec::len) as u64,
                        },
                        platform_version,
                    )
                    .map_err(|e| top_up_error(e.into()))
                })
                .unwrap_or(Credits::MAX)
        } else {
            archive.for_inputs(inputs)
        };
        metered(inputs.len()).saturating_add(fee)
    })
}

/// Which identities an address top-up accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopUpScope {
    /// Any identity Platform knows, the wallet's own or someone else's.
    AnyIdentity,
    /// Only an identity the identity manager holds, as the deprecated
    /// [`PlatformWallet::top_up_from_addresses`] does.
    ///
    /// [`PlatformWallet::top_up_from_addresses`]:
    /// crate::wallet::PlatformWallet::top_up_from_addresses
    ManagedOnly,
}

impl IdentityWallet {
    /// Build and sign an address-funded top-up. Use the proved identity balance, not a possibly
    /// higher cached value, to detect execution. Signing does not import the identity or write
    /// balances. [`crate::wallet::PlatformWallet::top_up_identity_from_addresses`] signs outside
    /// the lifecycle gate, sends under it, then reconciles spent addresses and any managed
    /// balance.
    ///
    /// # Errors
    ///
    /// Reject empty or overflowing inputs before network I/O. Check the generation before
    /// signing, including after reading the identity and nonces. `ManagedOnly` refuses an unknown
    /// local identity before lookup and reports `IdentityBalanceUnavailable` if Platform has no
    /// row. `AnyIdentity` reports `IdentityNotFound` for that absence. Lookup failures are
    /// `IdentityLookupFailed`.
    ///
    /// # Arguments
    ///
    /// Sum `inputs` in credits per address. `address_signer` signs those inputs for the top-up of
    /// `identity_id`; `scope` selects eligible identities. `admission` is the one given for that
    /// top-up, and recording it uses it up.
    pub(crate) async fn sign_top_up_from_addresses<S, I>(
        &self,
        admission: Admission,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
        scope: TopUpScope,
    ) -> WalletResult<SignedTopUp>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        let inputs = funding_inputs(inputs)?;
        if scope == TopUpScope::ManagedOnly {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(|_| self.removed())?;
            if info.identity_manager.identity(identity_id).is_none() {
                return Err(PlatformWalletError::IdentityNotFound(*identity_id));
            }
        }
        // As `fetch_identity_to_pay` reads it: the identity may be someone else's
        let identity = fetch_large_identity(&self.core.sdk, *identity_id, None)
            .await
            .map(|(identity, _)| identity)
            .map_err(|source| PlatformWalletError::IdentityLookupFailed {
                identity_id: *identity_id,
                source,
            })?
            .ok_or(match scope {
                TopUpScope::AnyIdentity => PlatformWalletError::IdentityNotFound(*identity_id),
                TopUpScope::ManagedOnly => {
                    PlatformWalletError::IdentityBalanceUnavailable(*identity_id)
                }
            })?;

        self.sign_top_up(admission, identity, inputs, address_signer, settings)
            .await
    }

    fn removed(&self) -> PlatformWalletError {
        PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
    }

    /// With the balance to report, whether nothing of it is left to store: the cache write of a
    /// managed identity went through durably, or the manager does not hold the identity.
    pub(crate) async fn record_proved_balance(
        &self,
        identity_id: &Identifier,
        new_balance: Credits,
        metadata: ResponseMetadata,
        _lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> (Credits, bool) {
        let mut state = self.core.ledger().write().await;
        match state
            .as_mut()
            .ok()
            .and_then(|info| info.identity_manager.managed_identity_mut(identity_id))
        {
            Some(managed) => {
                let kept = managed.persist_confirmed_balance(
                    new_balance,
                    BlockTime::from(metadata),
                    &self.persister,
                );
                (kept, !managed.balance_write_is_pending())
            }
            None => (new_balance, true),
        }
    }

    async fn sign_top_up<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        admission: Admission,
        identity: Identity,
        inputs: BTreeMap<PlatformAddress, Credits>,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<SignedTopUp> {
        let inputs = fetch_inputs_with_nonce(&self.core.sdk, &inputs)
            .await
            .map_err(top_up_error)?
            .into_iter()
            .map(|(address, (nonce, credits))| {
                let next = nonce.checked_add(1).ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(format!(
                        "{address:?} has used every nonce and can fund nothing more"
                    ))
                })?;
                Ok((address, (next, credits)))
            })
            .collect::<Result<BTreeMap<_, _>, PlatformWalletError>>()?;
        let intent = AddressTopUp {
            identity_id: identity.id(),
            balance_before: identity.balance(),
            submitted: inputs
                .iter()
                .map(|(address, (nonce, _))| (*address, *nonce))
                .collect(),
        };
        let reservation = self.reserve_top_up(admission, &intent).await?;
        let user_fee_increase = settings
            .as_ref()
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        let version = self.core.sdk.version();
        let legacy = LegacyTopUp {
            identity,
            inputs,
            user_fee_increase,
        };
        let (raw, fallback) = if split_top_up(legacy.inputs.keys(), version) {
            let choices = legacy
                .inputs
                .keys()
                .map(|address| (*address, AddressInput::P2pkh(())))
                .collect();
            let unsigned = unsigned_split_top_up(
                intent.identity_id,
                legacy.inputs.clone(),
                user_fee_increase,
                version,
            )?;
            let signed = unsigned
                .sign_address_inputs_external_split(&choices, address_signer, version)
                .await
                .and_then(|signed| signed.into_transition())
                .map_err(|e| top_up_error(e.into()))?;
            ensure_valid_state_transition_structure(&signed, version)
                .map_err(|e| top_up_error(e.into()))?;
            (split_pair(&signed, version)?, Some(legacy))
        } else {
            (legacy.sign(address_signer, version).await?, None)
        };
        Ok(SignedTopUp {
            intent,
            raw,
            fallback,
            version,
            settings,
            reservation,
        })
    }

    async fn reserve_top_up(
        &self,
        admission: Admission,
        intent: &AddressTopUp,
    ) -> WalletResult<Reservation> {
        // The first reservation covers both signer prompts. The lifecycle gate
        // covers only the liveness check and store changes so removal cannot
        // purge the records and leave a new hold against a re-created wallet.
        let reservation = {
            let _lifecycle = self.core.generation().payment_guard().await;
            {
                self.core
                    .ledger()
                    .read()
                    .await
                    .map_err(|_| self.removed())?;
            }
            self.core.outbox.reserve_admitted(
                admission,
                OperationKind::IdentityTopUpFromAddresses(intent.clone()),
                intent
                    .submitted
                    .keys()
                    .map(|address| Gate::PlatformAddress(*address))
                    .collect(),
            )?
        };
        self.core.outbox.reached(Stage::Reserved);
        Ok(reservation)
    }

    /// Send a signed top-up through the wallet's pending operations
    /// ([`crate::outbox::Outbox::send_recorded`]) and wait for its result.
    ///
    /// The transition's exact bytes are stored, and its record marked dispatched, before the
    /// first dispatch; a store that cannot write either sends nothing, and nothing is sent for a
    /// removed wallet. The send takes the wallet generation's lifecycle gate itself, so the
    /// caller must not hold it. An uncertain outcome leaves the record open,
    /// holding the identity's top-up and the input addresses until the outcome is found
    /// ([`PlatformWallet::settle_operations_before`]).
    ///
    /// A node that refuses the top-up by Platform's rules as it arrives is not waited on when
    /// its refusal is the reason the send ended ([`TrackedBroadcast::refusal`]): the refusal is
    /// returned at once, with the record left open as for any other uncertain outcome.
    pub(crate) async fn send_signed_top_up<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        wallet: &PlatformWallet,
        signed: SignedTopUp,
        address_signer: &S,
    ) -> Result<ConfirmedTopUp, PlatformWalletError> {
        let SignedTopUp {
            intent,
            mut raw,
            fallback,
            version,
            settings,
            reservation,
        } = signed;
        let (operation, mut broadcast) = self
            .dispatch_top_up(wallet, reservation, &raw, settings, version)
            .await?;
        // Only an address-funded split submission carries a fallback. A
        // replay or an ambiguous earlier dispatch rules out replacement.
        if let (Some(legacy), BroadcastDelivery::MaybeDelivered(error)) =
            (fallback, &broadcast.delivery)
        {
            if error.is_witnesses_forbidden() {
                // Keep the dispatched bytes and gates if the signer refuses
                // or the caller cancels while the prompt is open.
                raw = legacy
                    .sign(address_signer, version)
                    .await
                    .map_err(PlatformWalletError::after_dispatch)?;
                let sent = self
                    .core
                    .outbox
                    .send_further_attempt(
                        &self.core.sdk,
                        wallet,
                        operation,
                        &raw,
                        settings,
                        || {},
                        version,
                    )
                    .await
                    .map_err(|error| {
                        let error = match error {
                            FurtherAttemptError::Refused(error)
                            | FurtherAttemptError::NeverDelivered(error) => top_up_error(error),
                            FurtherAttemptError::WalletRemoved => self.removed(),
                            FurtherAttemptError::Store(_)
                            | FurtherAttemptError::OtherWallet
                            | FurtherAttemptError::NotReplayable => {
                                PlatformWalletError::PendingOperationStore(error.to_string())
                            }
                        };
                        error.after_dispatch()
                    })?;
                broadcast = top_up_delivery(sent, operation, &raw)?;
            }
        }
        let AddressTopUp {
            identity_id,
            balance_before,
            submitted,
        } = intent;
        let (address_infos, new_balance, wait) =
            settle_top_up(&submitted, balance_before, broadcast, || async {
                let (result, wait) = split_wait(
                    self.core
                        .sdk
                        .wait_for_raw_outcome_in_version(
                            &raw,
                            StateTransitionProofGuarantee::AffectedState,
                            settings,
                            version,
                        )
                        .await?,
                );
                proved_identity_and_addresses(identity_id, submitted.keys(), &result)
                    .map(|(infos, balance)| (infos, balance, wait))
            })
            .await?;
        Ok(ConfirmedTopUp {
            address_infos,
            new_balance,
            wait,
            operation,
        })
    }

    async fn dispatch_top_up(
        &self,
        wallet: &PlatformWallet,
        reservation: Reservation,
        raw: &RawStateTransition,
        settings: Option<PutSettings>,
        version: &PlatformVersion,
    ) -> WalletResult<(OperationId, TrackedBroadcast)> {
        let operation = reservation.id();
        let sent = self
            .core
            .outbox
            .send_recorded(&self.core.sdk, wallet, reservation, raw, settings, version)
            .await;
        let broadcast = match sent {
            Ok(sent) => top_up_delivery(sent, operation, raw)?,
            Err(SendError::NeverSent(error)) => BroadcastDelivery::NeverDelivered(error).into(),
            Err(SendError::WalletRemoved) => return Err(self.removed()),
            Err(
                error @ (SendError::NotReplayable | SendError::Store(_) | SendError::OtherWallet),
            ) => {
                return Err(PlatformWalletError::PendingOperationStore(
                    error.to_string(),
                ))
            }
            // Nothing was sent, but the record stays and its bytes may be
            // sent later: not a transition that never left the wallet, and
            // no result to wait for now.
            Err(error @ (SendError::NotWithdrawn { .. } | SendError::NotRetracted { .. })) => {
                tracing::warn!(%operation, %error,
                    "an unsent address top-up stays among the pending operations; it may be \
                     sent later");
                return Err(unconfirmed(format!("the top-up stays pending: {error}")));
            }
            Err(SendError::StoreAfterDispatch(error)) => {
                BroadcastDelivery::MaybeDelivered(dash_sdk::Error::Generic(error.to_string()))
                    .into()
            }
        };
        Ok((operation, broadcast))
    }
}

/// The intent key of an address top-up of `identity_id`: one such top-up of an identity is in
/// flight per wallet at a time.
pub(crate) fn top_up_intent_key(identity_id: &Identifier) -> IntentKey {
    IntentKey::new(format!("top-up-from-addresses:{identity_id}"))
}

/// A top-up whose result proof is bound to its transition ([`bind_to_submitted_nonces`]).
pub(crate) struct ConfirmedTopUp {
    /// The input addresses as the proof shows them.
    pub(crate) address_infos: AddressInfos,
    /// The identity's proved balance.
    pub(crate) new_balance: Credits,
    /// What the wait that returned this result established beside it: the metadata of the
    /// proof among it.
    pub(crate) wait: WaitResult,
    /// The top-up's pending operation, closed once this result is in the wallet's state.
    pub(crate) operation: OperationId,
}

/// An identity top-up from platform addresses, built and signed and not yet sent: the output of
/// [`IdentityWallet::sign_top_up_from_addresses`], the input of
/// [`IdentityWallet::send_signed_top_up`]. The split lets the composite sign (the host's signer may
/// prompt) outside the wallet generation's lifecycle gate, which the send takes itself.
pub(crate) struct SignedTopUp {
    intent: AddressTopUp,
    fallback: Option<LegacyTopUp>,
    raw: RawStateTransition,
    version: &'static PlatformVersion,
    settings: Option<PutSettings>,
    /// The top-up's pending operation, recorded and not yet dispatched.
    reservation: Reservation,
}

/// The original funding amounts and nonces, retained until split admission.
struct LegacyTopUp {
    identity: Identity,
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    user_fee_increase: UserFeeIncrease,
}

impl LegacyTopUp {
    async fn sign<S: Signer<PlatformAddress> + Send + Sync>(
        self,
        address_signer: &S,
        version: &PlatformVersion,
    ) -> WalletResult<RawStateTransition> {
        let signed = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            &self.identity,
            self.inputs,
            address_signer,
            self.user_fee_increase,
            version,
            None,
        )
        .await
        .map_err(|e| top_up_error(e.into()))?;
        ensure_valid_state_transition_structure(&signed, version)
            .map_err(|e| top_up_error(e.into()))?;
        Ok(RawStateTransition {
            transaction: checked_broadcast_request(&signed, version)
                .map_err(top_up_error)?
                .state_transition,
            witness: None,
        })
    }
}

fn top_up_delivery(
    sent: Sent,
    operation: OperationId,
    raw: &RawStateTransition,
) -> WalletResult<TrackedBroadcast> {
    if sent.id != operation || sent.hash != raw.id() {
        return Err(unconfirmed(
            "the recorded top-up does not match the submission".into(),
        ));
    }
    Ok(TrackedBroadcast {
        delivery: match sent.delivery {
            SentDelivery::Admitted => BroadcastDelivery::Admitted,
            SentDelivery::MaybeDelivered(error) => BroadcastDelivery::MaybeDelivered(error),
        },
        refusal: sent.refusal,
    })
}

fn top_up_error(e: dash_sdk::Error) -> PlatformWalletError {
    preserve_signer_key_unavailable_or(e, PlatformWalletError::Sdk)
}

/// The proved result of a sent top-up, from `wait`, bound to what it was signed over.
///
/// `wait` does not run for a top-up that never left the wallet, nor for one whose send ended
/// with Platform's refusal as its reason ([`TrackedBroadcast::refusal`]): the only node the
/// bytes reached answered with the refusal, so no node holds a result to wait for. That
/// refusal is returned as it is, with its consensus error. It is the node's word and no
/// proof: the error stays classed as possibly sent
/// ([`PlatformWalletError::is_platform_refusal`]), the record stays open, and the same bytes,
/// which the wallet goes on sending, may still execute (once the address holds enough, for
/// one).
///
/// A refusal that is not the reason (an earlier dispatch may have been delivered, and the
/// refusal can be its effect) goes to `wait` like any other uncertain delivery.
///
/// `M` is what the wait returns beside the proved addresses and balance, handed back as it is:
/// the evidence of the wait.
async fn settle_top_up<W, Fut, M>(
    submitted: &BTreeMap<PlatformAddress, AddressNonce>,
    balance_before: Credits,
    broadcast: TrackedBroadcast,
    wait: W,
) -> WalletResult<(AddressInfos, Credits, M)>
where
    W: FnOnce() -> Fut,
    Fut: Future<Output = Result<(AddressInfos, Credits, M), dash_sdk::Error>>,
{
    let TrackedBroadcast { delivery, refusal } = broadcast;
    match delivery {
        BroadcastDelivery::Admitted => {}
        BroadcastDelivery::NeverDelivered(e) => return Err(top_up_error(e).before_dispatch()),
        BroadcastDelivery::MaybeDelivered(e) if refusal.is_some() => {
            return Err(top_up_error(e).after_dispatch())
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            tracing::warn!(
                error = %e,
                "address top-up broadcast may have been delivered; falling through to the \
                 result wait"
            );
        }
    }
    let confirmed = wait().await.map_err(|e| {
        PlatformWalletError::Sdk(if e.is_state_transition_result_unconfirmed() {
            e
        } else {
            dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(e))
        })
    })?;
    bind_to_submitted_nonces(submitted, balance_before, confirmed)
}

/// What the result proof of a transition between an identity and Platform addresses (a top-up from
/// them, a credit transfer to them) shows of both: the proof must name `identity_id`, carry its
/// balance and show exactly `transition_addresses`, the ones the transition names, ascending.
pub(crate) fn proved_identity_and_addresses<'a>(
    identity_id: Identifier,
    transition_addresses: impl Iterator<Item = &'a PlatformAddress>,
    result: &StateTransitionProofResult,
) -> Result<(AddressInfos, Credits), dash_sdk::Error> {
    let StateTransitionProofResult::VerifiedIdentityWithAddressInfos(identity, addresses) = result
    else {
        return Err(dash_sdk::Error::InvalidProvedResponse(format!(
            "a proof of identity {identity_id} and Platform addresses was expected, but received \
             {result:?}"
        )));
    };
    if identity.id != identity_id {
        return Err(dash_sdk::Error::InvalidProvedResponse(format!(
            "proof returned identity {} instead of {identity_id}",
            identity.id
        )));
    }
    if !addresses.keys().eq(transition_addresses) {
        return Err(dash_sdk::Error::InvalidProvedResponse(
            "proof returned different addresses than the transition names".to_string(),
        ));
    }
    let balance = identity.balance.ok_or_else(|| {
        dash_sdk::Error::InvalidProvedResponse(
            "identity proof did not include updated balance".to_string(),
        )
    })?;
    let infos = AddressInfos::from_iter(addresses.iter().map(|(&address, info)| {
        (
            address,
            info.map(|(nonce, balance)| AddressInfo {
                address,
                nonce,
                balance,
            }),
        )
    }));
    Ok((infos, balance))
}

pub(crate) fn funding_inputs(
    rows: impl IntoIterator<Item = (PlatformAddress, Credits)>,
) -> WalletResult<BTreeMap<PlatformAddress, Credits>> {
    let mut inputs = BTreeMap::new();
    for (address, credits) in rows {
        let sum: &mut Credits = inputs.entry(address).or_default();
        *sum = sum.checked_add(credits).ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "the funding amounts for {address:?} overflow"
            ))
        })?;
    }
    if inputs.is_empty() {
        return Err(PlatformWalletError::InvalidParameter(
            "no funding rows were provided".to_string(),
        ));
    }
    Ok(inputs)
}

pub(crate) fn bind_to_submitted_nonces<M>(
    submitted: &BTreeMap<PlatformAddress, AddressNonce>,
    balance_before: Credits,
    confirmed: (AddressInfos, Credits, M),
) -> WalletResult<(AddressInfos, Credits, M)> {
    if confirmed.1 <= balance_before {
        return Err(unconfirmed(format!(
            "the identity top-up proof shows the identity balance at {}, not above the {} it \
             started from",
            confirmed.1, balance_before
        )));
    }
    for (address, nonce) in submitted {
        let proved = confirmed.0.get(address).and_then(|info| info.as_ref());
        if proved.is_none_or(|info| info.nonce < *nonce) {
            return Err(unconfirmed(format!(
                "the identity top-up proof shows {address:?} at nonce {:?}, before the \
                 submitted nonce {nonce}",
                proved.map(|info| info.nonce)
            )));
        }
    }
    Ok(confirmed)
}

fn unconfirmed(reason: String) -> PlatformWalletError {
    PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
        dash_sdk::Error::ExecutionNotProved(reason),
    )))
}

#[cfg(test)]
mod nonce_binding_tests;
