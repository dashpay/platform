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
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::broadcast_request::checked_broadcast_request;
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::Fetch;

use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::{StateTransition, StateTransitionEstimatedFeeValidation};
use dpp::version::PlatformVersion;

use dash_sdk::query_types::{AddressInfo, AddressInfos};

use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::wallet::platform_addresses::ArchiveReserve;
use crate::BlockTime;
use tokio::sync::RwLockReadGuard;

use super::*;

#[cfg(test)]
mod auto_input_tests;
#[cfg(test)]
mod external_identity_tests;

/// What the first input of an automatic address top-up keeps to pay the fee, for each number
/// of inputs a selection may have: `fee_reserve`, the credits the caller names, and never
/// less than the fee `platform_version` requires the paying input to afford
/// (`calculate_min_required_fee`, the version's own rule, raised by `user_fee_increase` in
/// percent), below which the network refuses the top-up outright.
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
    let fees: Vec<Credits> =
        (0..=max_inputs)
            .map(|input_count| {
                let floor = IdentityTopUpFromAddressesTransition::from(
                    IdentityTopUpFromAddressesTransitionV0 {
                        inputs: (0..input_count)
                            .map(|index| (placeholder(index), (0, 0)))
                            .collect(),
                        ..Default::default()
                    },
                )
                .calculate_min_required_fee(platform_version);
                match floor {
                    Ok(floor) => fee_reserve.max(floor.saturating_add(
                        floor.saturating_mul(Credits::from(user_fee_increase)) / 100,
                    )),
                    Err(_) => Credits::MAX,
                }
            })
            .collect();
    move |input_count| {
        fees.get(input_count)
            .or(fees.last())
            .copied()
            .unwrap_or(Credits::MAX)
    }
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
        ensure_valid_state_transition_structure(&top_up, platform_version())
            .map_err(|e| top_up_error(e.into()))?;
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
        metered(inputs.len()).saturating_add(archive.for_inputs(inputs))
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
    /// `identity_id`; `scope` selects eligible identities.
    pub(crate) async fn sign_top_up_from_addresses<S, I>(
        &self,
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
        let identity = Identity::fetch(&self.core.sdk, *identity_id)
            .await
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

        self.sign_top_up(
            &identity,
            identity.balance(),
            inputs,
            address_signer,
            settings,
        )
        .await
    }

    fn removed(&self) -> PlatformWalletError {
        PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
    }

    pub(crate) async fn record_top_up_balance(
        &self,
        identity_id: &Identifier,
        new_balance: Credits,
        metadata: ResponseMetadata,
        _lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Credits {
        let mut state = self.core.ledger().write().await;
        match state
            .as_mut()
            .ok()
            .and_then(|info| info.identity_manager.managed_identity_mut(identity_id))
        {
            Some(managed) => managed.persist_confirmed_balance(
                new_balance,
                BlockTime::from(metadata),
                &self.persister,
            ),
            None => new_balance,
        }
    }

    async fn sign_top_up<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        identity: &Identity,
        balance_before: Credits,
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
            .collect::<WalletResult<BTreeMap<_, _>>>()?;
        let submitted = inputs
            .iter()
            .map(|(address, (nonce, _))| (*address, *nonce))
            .collect();
        {
            self.core
                .ledger()
                .read()
                .await
                .map_err(|_| self.removed())?;
        }
        let user_fee_increase = settings
            .as_ref()
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        let state_transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            identity,
            inputs,
            address_signer,
            user_fee_increase,
            self.core.sdk.version(),
            None,
        )
        .await
        .map_err(|e| top_up_error(e.into()))?;
        ensure_valid_state_transition_structure(&state_transition, self.core.sdk.version())
            .map_err(|e| top_up_error(e.into()))?;
        checked_broadcast_request(&state_transition, self.core.sdk.version())
            .map_err(top_up_error)?;
        Ok(SignedTopUp {
            identity_id: identity.id(),
            balance_before,
            submitted,
            state_transition,
            settings,
        })
    }

    pub(crate) async fn send_signed_top_up(
        &self,
        signed: SignedTopUp,
    ) -> WalletResult<(AddressInfos, Credits, ResponseMetadata)> {
        let SignedTopUp {
            identity_id,
            balance_before,
            submitted,
            state_transition,
            settings,
        } = signed;
        let delivery =
            broadcast_tracking_delivery(&self.core.sdk, &state_transition, settings).await;
        settle_top_up(&submitted, balance_before, delivery, || async {
            let (result, metadata) = state_transition
                .wait_for_affected_state_with_metadata::<StateTransitionProofResult>(
                    &self.core.sdk,
                    settings,
                )
                .await?;
            proved_top_up(identity_id, &submitted, result)
                .map(|(infos, balance)| (infos, balance, metadata))
        })
        .await
    }
}

/// An identity top-up from platform addresses, built and signed and not yet sent: the output of
/// [`IdentityWallet::sign_top_up_from_addresses`], the input of
/// [`IdentityWallet::send_signed_top_up`]. The split lets the composite sign (the host's signer may
/// prompt) outside the wallet generation's lifecycle gate and send under it.
pub(crate) struct SignedTopUp {
    identity_id: Identifier,
    /// Platform's balance of the identity read before signing, the baseline
    /// the proof must show growth from ([`bind_to_submitted_nonces`]).
    balance_before: Credits,
    submitted: BTreeMap<PlatformAddress, AddressNonce>,
    state_transition: StateTransition,
    settings: Option<PutSettings>,
}

fn top_up_error(e: dash_sdk::Error) -> PlatformWalletError {
    preserve_signer_key_unavailable_or(e, PlatformWalletError::Sdk)
}

async fn settle_top_up<W, Fut>(
    submitted: &BTreeMap<PlatformAddress, AddressNonce>,
    balance_before: Credits,
    delivery: BroadcastDelivery,
    wait: W,
) -> WalletResult<(AddressInfos, Credits, ResponseMetadata)>
where
    W: FnOnce() -> Fut,
    Fut: Future<Output = Result<(AddressInfos, Credits, ResponseMetadata), dash_sdk::Error>>,
{
    match delivery {
        BroadcastDelivery::Admitted => {}
        BroadcastDelivery::NeverDelivered(e) => return Err(top_up_error(e).before_dispatch()),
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

/// The proved identity balance and input addresses of a top-up's result proof: the proof must name
/// `identity_id`, carry its balance and show exactly the `submitted` input addresses.
fn proved_top_up(
    identity_id: Identifier,
    submitted: &BTreeMap<PlatformAddress, AddressNonce>,
    result: StateTransitionProofResult,
) -> Result<(AddressInfos, Credits), dash_sdk::Error> {
    let StateTransitionProofResult::VerifiedIdentityWithAddressInfos(identity, addresses) = result
    else {
        return Err(dash_sdk::Error::InvalidProvedResponse(format!(
            "identity top-up proof was expected for {identity_id}, but received {result:?}"
        )));
    };
    if identity.id != identity_id {
        return Err(dash_sdk::Error::InvalidProvedResponse(format!(
            "proof returned identity {} but {identity_id} was topped up",
            identity.id
        )));
    }
    if !addresses.keys().eq(submitted.keys()) {
        return Err(dash_sdk::Error::InvalidProvedResponse(
            "proof returned different addresses than the top-up spent".to_string(),
        ));
    }
    let balance = identity.balance.ok_or_else(|| {
        dash_sdk::Error::InvalidProvedResponse(
            "identity proof did not include updated balance".to_string(),
        )
    })?;
    let infos = AddressInfos::from_iter(addresses.into_iter().map(|(address, info)| {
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

fn bind_to_submitted_nonces(
    submitted: &BTreeMap<PlatformAddress, AddressNonce>,
    balance_before: Credits,
    confirmed: (AddressInfos, Credits, ResponseMetadata),
) -> WalletResult<(AddressInfos, Credits, ResponseMetadata)> {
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
