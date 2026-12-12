//! Top-up an identity from platform addresses.

use std::collections::BTreeMap;
use std::future::Future;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::dash_platform_queries::transition::validation::ensure_valid_state_transition_structure;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::broadcast_request::checked_broadcast_request;
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::prelude::{AddressNonce, Identifier};
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use tokio::sync::RwLockReadGuard;

use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::BlockTime;

use super::*;

#[cfg(test)]
mod external_identity_tests;

/// Which identities an address top-up accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopUpScope {
    /// Any identity Platform knows, the wallet's own or someone else's.
    AnyIdentity,
    /// Only an identity held by the identity manager (deprecated route).
    ManagedOnly,
}

impl IdentityWallet {
    /// Build and sign an address-funded top-up without broadcasting; [`Self::send_signed_top_up`]
    /// sends it. Reads the identity's baseline balance from Platform before signing and verifies
    /// the handle's wallet generation before asking the host signer.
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
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm).map_err(|_| self.removed())?;
            if info.identity_manager.identity(identity_id).is_none() {
                return Err(PlatformWalletError::IdentityNotFound(*identity_id));
            }
        }
        let identity = Identity::fetch(&self.sdk, *identity_id)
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

        Box::pin(self.sign_top_up(
            &identity,
            identity.balance(),
            inputs,
            address_signer,
            settings,
        ))
        .await
    }

    fn removed(&self) -> PlatformWalletError {
        PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
    }

    /// Persist a confirmed top-up's proved balance when the identity is managed, returning the
    /// reported balance. `_lifecycle` proves the wallet generation's lifecycle gate is held.
    pub(crate) async fn record_top_up_balance(
        &self,
        identity_id: &Identifier,
        new_balance: Credits,
        metadata: ResponseMetadata,
        _lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Credits {
        let mut wm = self.wallet_manager.write().await;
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

    /// Build, sign, validate structure, and size-check the top-up transition without sending.
    async fn sign_top_up<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        identity: &Identity,
        balance_before: Credits,
        inputs: BTreeMap<PlatformAddress, Credits>,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<SignedTopUp, PlatformWalletError> {
        let inputs = fetch_inputs_with_nonce(&self.sdk, &inputs)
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
        // Check generation before invoking the host signer; decisive check runs under the gate.
        {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm).map_err(|_| self.removed())?;
        }
        let user_fee_increase = settings
            .as_ref()
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();
        let state_transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            identity,
            inputs,
            address_signer,
            user_fee_increase,
            self.sdk.version(),
            None,
        )
        .await
        .map_err(|e| top_up_error(e.into()))?;
        ensure_valid_state_transition_structure(&state_transition, self.sdk.version())
            .map_err(|e| top_up_error(e.into()))?;
        checked_broadcast_request(&state_transition, self.sdk.version()).map_err(top_up_error)?;
        Ok(SignedTopUp {
            identity_id: identity.id(),
            balance_before,
            submitted,
            state_transition,
            settings,
        })
    }

    /// Broadcast a signed top-up and wait for a proof bound to its submitted nonces and balance
    /// growth.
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
        let delivery = Box::pin(broadcast_tracking_delivery(
            &self.sdk,
            &state_transition,
            settings,
        ))
        .await;
        Box::pin(settle_top_up(
            &submitted,
            balance_before,
            delivery,
            || async {
                let (result, metadata) = state_transition
                    .wait_for_affected_state_with_metadata::<StateTransitionProofResult>(
                        &self.sdk, settings,
                    )
                    .await?;
                proved_top_up(identity_id, &submitted, result)
                    .map(|(infos, balance)| (infos, balance, metadata))
            },
        ))
        .await
    }
}

/// Signed address top-up awaiting broadcast under the wallet generation's lifecycle gate.
pub(crate) struct SignedTopUp {
    identity_id: Identifier,
    balance_before: Credits,
    submitted: BTreeMap<PlatformAddress, AddressNonce>,
    state_transition: StateTransition,
    settings: Option<PutSettings>,
}

fn top_up_error(e: dash_sdk::Error) -> PlatformWalletError {
    preserve_signer_key_unavailable_or(e, PlatformWalletError::Sdk)
}

/// Settle broadcast delivery: only `NeverDelivered` returns a pre-dispatch error; any possibly
/// delivered broadcast waits for a result proof bound to `submitted` and `balance_before`.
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

/// Merge funding rows by address, rejecting empty inputs or overflowing per-address sums.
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

/// Confirm the proved state reflects consumed input nonces and an identity balance strictly above
/// `balance_before`; otherwise report `StateTransitionResultUnconfirmed` so the host does not
/// double-pay.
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
mod nonce_binding_tests {
    use super::*;
    use crate::broadcast_outcome::track_delivery;
    use crate::error::PaymentDelivery;
    use dash_sdk::dapi_client::DapiClientError;
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::StateTransition;

    const FIRST: PlatformAddress = PlatformAddress::P2pkh([1; 20]);
    const SECOND: PlatformAddress = PlatformAddress::P2pkh([2; 20]);
    const BALANCE_BEFORE: Credits = 700;

    fn proved(nonces: &[(PlatformAddress, Option<AddressNonce>)]) -> AddressInfos {
        AddressInfos::from_iter(nonces.iter().map(|(address, nonce)| {
            (
                *address,
                nonce.map(|nonce| AddressInfo {
                    address: *address,
                    nonce,
                    balance: 5,
                }),
            )
        }))
    }

    fn submitted() -> BTreeMap<PlatformAddress, AddressNonce> {
        BTreeMap::from([(FIRST, 4), (SECOND, 9)])
    }

    fn bind_with_balance(
        proved_nonces: &[(PlatformAddress, Option<AddressNonce>)],
        proved_balance: Credits,
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError> {
        bind_to_submitted_nonces(
            &submitted(),
            BALANCE_BEFORE,
            (
                proved(proved_nonces),
                proved_balance,
                ResponseMetadata::default(),
            ),
        )
    }

    fn assert_unconfirmed<T: std::fmt::Debug>(
        result: &Result<T, PlatformWalletError>,
        ctx: impl std::fmt::Display,
    ) {
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed()
            ),
            "{ctx}: {result:?}"
        );
    }

    #[test]
    fn should_report_a_snapshot_before_the_submitted_nonces_as_unconfirmed() {
        for proved_nonces in [
            [(FIRST, Some(3)), (SECOND, Some(8))],
            [(FIRST, Some(4)), (SECOND, Some(8))],
            [(FIRST, Some(4)), (SECOND, None)],
        ] {
            assert_unconfirmed(
                &bind_with_balance(&proved_nonces, 777),
                format!("{proved_nonces:?}"),
            );
        }
    }

    #[test]
    fn should_keep_a_result_whose_proof_shows_the_submitted_nonces_used() {
        for proved_nonces in [
            [(FIRST, Some(4)), (SECOND, Some(9))],
            [(FIRST, Some(5)), (SECOND, Some(9))],
        ] {
            let (_, balance, _) =
                bind_with_balance(&proved_nonces, 777).expect("bound to the submitted nonces");
            assert_eq!(balance, 777);
        }
    }

    #[test]
    fn should_report_used_nonces_without_a_higher_identity_balance_as_unconfirmed() {
        for proved_balance in [BALANCE_BEFORE, BALANCE_BEFORE - 1] {
            let result = bind_with_balance(&[(FIRST, Some(4)), (SECOND, Some(9))], proved_balance);
            assert_unconfirmed(&result, proved_balance);
        }
    }

    #[test]
    fn should_keep_growth_over_platforms_balance_that_a_stale_cache_hides() {
        const STALE_CACHE: Credits = 800;
        const PROVED: Credits = 750;
        let sub = submitted();
        let proof = || {
            (
                proved(&[(FIRST, Some(4)), (SECOND, Some(9))]),
                PROVED,
                ResponseMetadata::default(),
            )
        };

        let (_, balance, _) = bind_to_submitted_nonces(&sub, BALANCE_BEFORE, proof())
            .expect("growth over Platform's balance stands");
        assert_eq!(balance, PROVED);
        assert_unconfirmed(
            &bind_to_submitted_nonces(&sub, STALE_CACHE, proof()),
            "stale",
        );
    }

    #[tokio::test]
    async fn should_not_report_a_nonce_refusal_of_the_first_broadcast_as_safe_to_retry() {
        let sub = submitted();
        let transition: StateTransition = AddressFundsTransferTransitionV0 {
            inputs: BTreeMap::from([(FIRST, (4, 1_000)), (SECOND, (9, 1_000))]),
            ..Default::default()
        }
        .into();
        let nonce_refusal = |expected| {
            dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
                ConsensusError::StateError(StateError::AddressInvalidNonceError(
                    AddressInvalidNonceError::new(FIRST, 4, expected),
                )),
            )))
        };

        for expected in [5, 3] {
            let delivery = || {
                track_delivery(&transition, 2, || {
                    std::future::ready(Err(nonce_refusal(expected)))
                })
            };

            let mut waited = false;
            let failed_wait = settle_top_up(&sub, BALANCE_BEFORE, delivery().await, || {
                waited = true;
                std::future::ready(Err(nonce_refusal(expected)))
            })
            .await;
            assert!(waited, "{expected}: the result wait must run");
            assert_unconfirmed(&failed_wait, expected);

            let proved_res = settle_top_up(&sub, BALANCE_BEFORE, delivery().await, || {
                std::future::ready(Ok((
                    proved(&[(FIRST, Some(4)), (SECOND, Some(9))]),
                    777,
                    ResponseMetadata::default(),
                )))
            })
            .await;
            assert!(
                matches!(&proved_res, Ok((_, 777, _))),
                "{expected}: {proved_res:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_report_a_top_up_refused_before_sending_without_waiting() {
        let result = settle_top_up(
            &submitted(),
            BALANCE_BEFORE,
            BroadcastDelivery::NeverDelivered(dash_sdk::Error::DapiClientError(
                DapiClientError::NoAvailableAddresses,
            )),
            || -> std::future::Ready<Result<_, dash_sdk::Error>> {
                panic!("a top-up that was never sent must not wait")
            },
        )
        .await;
        let error = result.expect_err("a top-up never sent must fail");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::Sdk(e) if !e.is_state_transition_result_unconfirmed()
            ),
            "{error:?}"
        );
    }
}
