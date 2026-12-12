//! Top-up an identity from platform addresses.

use std::collections::BTreeMap;
use std::future::Future;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::prelude::{AddressNonce, Identifier};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::dash_platform_queries::transition::validation::ensure_valid_state_transition_structure;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::broadcast_request::checked_broadcast_request;
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::Fetch;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;

use dash_sdk::query_types::{AddressInfo, AddressInfos};

use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::BlockTime;
use tokio::sync::RwLockReadGuard;

use super::*;

#[cfg(test)]
mod external_identity_tests;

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
    /// Build and sign the top-up of an identity from platform address
    /// balances, whoever owns the identity; [`Self::send_signed_top_up`]
    /// sends it. Address nonces are looked up automatically.
    ///
    /// The identity is fetched from Platform (proved), never read from the
    /// identity manager, and is never added to it: the manager's own
    /// identities are written back by [`Self::record_top_up_balance`] once
    /// the top-up is confirmed. The balance the top-up must grow is the one
    /// in that fetched identity, read before anything is signed, so a cached
    /// balance above Platform's cannot make an executed top-up look
    /// unconfirmed.
    ///
    /// Crate-private: neither step holds the lifecycle gate, writes the
    /// managed balance back or reconciles the spent addresses. Callers
    /// outside the crate use
    /// [`PlatformWallet::top_up_identity_from_addresses`], which signs
    /// outside the lifecycle gate, sends under it, writes back and
    /// reconciles. The sign step reads the wallet's state only through this
    /// handle's generation: a wallet removed or re-created since the handle
    /// was taken is [`PlatformWalletError::WalletRemovedBeforeSend`] before
    /// the host is asked to sign, checked once the identity and the address
    /// nonces are read and, with [`TopUpScope::ManagedOnly`], when the
    /// identity manager is read.
    ///
    /// # Errors
    ///
    /// Before any network I/O, funding rows that are empty or whose sum for
    /// one address overflows are [`PlatformWalletError::InvalidParameter`].
    /// With [`TopUpScope::ManagedOnly`], an identity the identity manager
    /// does not hold is [`PlatformWalletError::IdentityNotFound`] before
    /// Platform is asked, and Platform returning no identity (not yet
    /// visible, or lagging) is
    /// [`PlatformWalletError::IdentityBalanceUnavailable`]; with
    /// [`TopUpScope::AnyIdentity`] that is
    /// [`PlatformWalletError::IdentityNotFound`]. A failed lookup is
    /// [`PlatformWalletError::IdentityLookupFailed`]. All of them before
    /// anything is signed or broadcast.
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity to top up.
    /// * `inputs` - Funding rows: platform addresses and the credits to
    ///   spend from each. Rows naming the same address are summed; a sum
    ///   that overflows is refused as an invalid parameter.
    /// * `address_signer` - Produces ECDSA signatures for the input
    ///   [`PlatformAddress`]es. Construction is the caller's concern —
    ///   seed-backed, hardware, FFI trampoline, whatever — the wallet
    ///   struct carries no key material itself.
    /// * `scope` - Which identities the top-up accepts; see [`TopUpScope`].
    ///
    /// [`PlatformWallet::top_up_identity_from_addresses`]:
    /// crate::wallet::PlatformWallet::top_up_identity_from_addresses
    pub(crate) async fn sign_top_up_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
        scope: TopUpScope,
    ) -> Result<SignedTopUp, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        let inputs = funding_inputs(inputs)?;
        if scope == TopUpScope::ManagedOnly {
            let wm = self.core.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm).map_err(|_| self.removed())?;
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
        let mut wm = self.core.wallet_manager.write().await;
        match self
            .current_wallet_info_mut(&mut wm)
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
    ) -> Result<SignedTopUp, PlatformWalletError> {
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
        let submitted = inputs
            .iter()
            .map(|(address, (nonce, _))| (*address, *nonce))
            .collect();
        {
            let wm = self.core.wallet_manager.read().await;
            self.current_wallet_info(&wm).map_err(|_| self.removed())?;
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
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError> {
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

/// An identity top-up from platform addresses, built and signed and not yet
/// sent: the output of [`IdentityWallet::sign_top_up_from_addresses`], the
/// input of
/// [`IdentityWallet::send_signed_top_up`]. The split lets the composite sign
/// (the host's signer may prompt) outside the wallet generation's lifecycle
/// gate and send under it.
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
) -> Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError>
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

/// The proved identity balance and input addresses of a top-up's result
/// proof: the proof must name `identity_id`, carry its balance and show
/// exactly the `submitted` input addresses.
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
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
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
) -> Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError> {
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
