use crate::platform::transition::address_inputs::collect_address_infos_from_proof;
use crate::platform::transition::address_inputs::{fetch_inputs_with_nonce, nonce_inc};
use crate::platform::transition::broadcast::{
    wait_after_broadcast, BroadcastStateTransition, ProvedExecution, StateTransitionWaitResult,
};
use crate::platform::transition::broadcast_identity::BroadcastRequestForNewIdentity;
use crate::platform::transition::broadcast_request::TransitionSubmission;
use crate::{Error, Sdk};

use super::put_settings::PutSettings;
use super::validation::ensure_valid_state_transition_structure;
use super::waitable::Waitable;
use crate::platform::Fetch;
use dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::dashcore::PrivateKey;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, IdentityV0, PartialIdentity};
use dpp::prelude::{AddressNonce, AssetLockProof, Identity};
use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::identity_id_from_input_addresses;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use drive_proof_verifier::types::AddressInfos;
use std::collections::{BTreeMap, BTreeSet};

/// Trait for creating identities on the platform.
///
/// These puts do not check the new identity's keys at the network's protocol version, and
/// Platform charges a refused key set to the asset lock or to the input addresses. Register
/// through [`CheckedIdentityCreate`](super::checked_identity_create::CheckedIdentityCreate),
/// which checks the keys once before any of these puts, unless the keys were checked already
/// (`identity_keys::check_identity_create_keys_now`).
#[async_trait::async_trait]
pub trait PutIdentity<IS: Signer<IdentityPublicKey>>: Waitable {
    /// Creates an identity using an asset lock proof whose private key
    /// is held in-process.
    ///
    /// Prefer [`Self::put_to_platform_with_signer`] when the asset-lock
    /// private key lives outside Rust (Swift / hardware wallet / HSM):
    /// the `_with_signer` variant routes asset-lock signing through an
    /// external [`key_wallet::signer::Signer`] so the private key never
    /// crosses the FFI boundary as raw bytes.
    async fn put_to_platform_with_private_key(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>;

    /// Creates an identity using an asset lock and waits for confirmation.
    ///
    /// An ambiguous broadcast acknowledgement (including `AlreadyExists`)
    /// is resolved by waiting for the same signed transition's verified result.
    ///
    /// In-process private-key counterpart to
    /// [`Self::put_to_platform_and_wait_for_response_with_signer`].
    async fn put_to_platform_and_wait_for_response_with_private_key(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error>
    where
        Self: Sized;

    /// Creates an identity using an asset lock proof whose private key
    /// is held by an external [`key_wallet::signer::Signer`] (Swift,
    /// hardware wallet, HSM).
    ///
    /// `identity_signer` signs the per-key witnesses on `public_keys[]`
    /// (same as [`Self::put_to_platform_with_private_key`]), while
    /// `asset_lock_signer` produces the outer state-transition ECDSA
    /// signature for the key at `asset_lock_proof_path` — atomically
    /// deriving, signing, and zeroising inside the signer's trust
    /// boundary.
    #[cfg(feature = "core_key_wallet")]
    async fn put_to_platform_with_signer<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync;

    /// Creates an identity using an asset-lock signer and waits for
    /// confirmation. An ambiguous broadcast acknowledgement (including
    /// `AlreadyExists`) is resolved by waiting for the same signed transition's
    /// verified result, as in the private-key variant.
    ///
    /// Signer-driven counterpart to
    /// [`Self::put_to_platform_and_wait_for_response_with_private_key`].
    #[cfg(feature = "core_key_wallet")]
    async fn put_to_platform_and_wait_for_response_with_signer<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error>
    where
        Self: Sized,
        AS: dpp::key_wallet::signer::Signer + Send + Sync;

    /// Creates an identity funded by Platform addresses using explicit nonces.
    ///
    /// Use [Identity::new_with_input_addresses_and_keys](dpp::identity::Identity::new_with_input_addresses_and_keys)
    /// to create an identity. Then use this method to put it to the platform.
    ///
    /// This is a preferred method, as you need to use the same nonces when creating the identity.
    async fn put_with_address_funding<AS: Signer<PlatformAddress> + Send + Sync>(
        &self,
        sdk: &Sdk,
        inputs_with_nonce: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(Identity, AddressInfos, u64), Error>;

    /// Creates an identity funded by Platform addresses, fetching the
    /// current address nonces from Platform automatically.
    ///
    /// Mirrors the auto-fetching pattern in `withdraw_address_funds` /
    /// `transfer_address_funds` — the caller supplies only
    /// `(address, credits)` pairs and we look up each address's
    /// on-chain nonce via `AddressInfo::fetch_many`, increment by 1,
    /// then hand off to [`Self::put_with_address_funding`].
    ///
    /// Prefer this variant when the caller doesn't already have a
    /// trusted nonce source; reaching for
    /// [`Self::put_with_address_funding`] directly otherwise lets you
    /// submit with cached / externally-supplied nonces in one round
    /// trip.
    async fn put_with_address_funding_fetching_nonces<AS: Signer<PlatformAddress> + Send + Sync>(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(Identity, AddressInfos, u64), Error>;
}

#[async_trait::async_trait]
impl<IS: Signer<IdentityPublicKey>> PutIdentity<IS> for Identity {
    async fn put_to_platform_with_private_key(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error> {
        let (state_transition, request) = identity_create_with_asset_lock_and_private_key(
            self,
            sdk,
            asset_lock_proof,
            asset_lock_proof_private_key,
            signer,
            settings,
        )
        .await?;
        let (_, broadcast) =
            TransitionSubmission::submit_request(&state_transition, request, sdk, settings).await?;
        broadcast?;
        Ok(state_transition)
    }

    async fn put_to_platform_and_wait_for_response_with_private_key(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<Identity, Error> {
        let (state_transition, request) = identity_create_with_asset_lock_and_private_key(
            self,
            sdk,
            asset_lock_proof,
            asset_lock_proof_private_key,
            signer,
            settings,
        )
        .await?;
        let (submission, broadcast) =
            TransitionSubmission::submit_request(&state_transition, request, sdk, settings).await?;
        broadcast_then_wait(broadcast, submission, |submission| async move {
            submission.wait_for_identity(sdk, settings).await
        })
        .await
    }

    #[cfg(feature = "core_key_wallet")]
    async fn put_to_platform_with_signer<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        let (state_transition, request) = identity_create_with_asset_lock_and_signer(
            self,
            sdk,
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            identity_signer,
            settings,
        )
        .await?;
        let (_, broadcast) =
            TransitionSubmission::submit_request(&state_transition, request, sdk, settings).await?;
        broadcast?;
        Ok(state_transition)
    }

    #[cfg(feature = "core_key_wallet")]
    async fn put_to_platform_and_wait_for_response_with_signer<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<Identity, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        let (state_transition, request) = identity_create_with_asset_lock_and_signer(
            self,
            sdk,
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            identity_signer,
            settings,
        )
        .await?;
        let (submission, broadcast) =
            TransitionSubmission::submit_request(&state_transition, request, sdk, settings).await?;
        broadcast_then_wait(broadcast, submission, |submission| async move {
            submission.wait_for_identity(sdk, settings).await
        })
        .await
    }

    async fn put_with_address_funding<AS: Signer<PlatformAddress> + Send + Sync>(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(Identity, AddressInfos, u64), Error> {
        put_identity_with_address_funding::<IS, AS>(
            self,
            sdk,
            inputs,
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
    }

    async fn put_with_address_funding_fetching_nonces<AS: Signer<PlatformAddress> + Send + Sync>(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(Identity, AddressInfos, u64), Error> {
        // Platform's convention: transitions submit `last_used + 1`.
        // `fetch_inputs_with_nonce` reads the on-chain "last used",
        // `nonce_inc` bumps by 1 — same helpers used by
        // `withdraw_address_funds` / `transfer_address_funds`.
        let inputs_with_nonce = nonce_inc(fetch_inputs_with_nonce(sdk, &inputs).await?);
        self.put_with_address_funding(
            sdk,
            inputs_with_nonce,
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
    }
}

/// The whole identity the keys a create named are, when they are its whole key set.
///
/// From protocol version 16 the proof of a create holds the keys the create names, with the
/// identity's balance and revision, and not the identity's whole key set
/// ([`StateTransitionProofResult::VerifiedCreatedIdentity`] and its siblings): an update may
/// have added keys since, which the proof says nothing of. Only an update adds keys to an
/// identity, and every update raises its revision, so at revision 0, with a balance and no key
/// reported missing, those keys are all it holds and the identity is built from them. Anything
/// else is handed back, for the caller to read the identity whole.
///
/// That holds only for the keys of the create that made the identity, which `_executed`, the
/// wait's evidence that this create executed, shows these are: the proof alone does not tell
/// this create from another of the same identity, signed with other keys by whoever else can
/// spend what funds it.
fn whole_identity_from_created_keys(
    created: PartialIdentity,
    _executed: ProvedExecution,
) -> Result<Identity, PartialIdentity> {
    match (created.balance, created.revision) {
        (Some(balance), Some(0)) if created.not_found_public_keys.is_empty() => Ok(IdentityV0 {
            id: created.id,
            public_keys: created.loaded_public_keys,
            balance,
            revision: 0,
        }
        .into()),
        _ => Err(created),
    }
}

/// The whole identity that the proof of the keys a create names (`created`) stands for.
///
/// With `executed`, the evidence of the same wait that this create executed
/// ([`StateTransitionWaitResult::proved_execution`]), the identity is built from the keys when
/// they are its whole key set: at revision 0, with a balance and no key reported missing, as
/// only an update adds keys and every update raises the revision. Otherwise it is fetched,
/// proved: a key an update added since, or a key set another create of the same identity named,
/// is then not lost. Without `executed` the keys may be another create's, signed by whoever
/// else can spend what funds the identity (an identity created from the shielded pool takes its
/// id from the notes it spends, not from its keys).
///
/// The proof shows the identity exists, so a read that fails does not make the create a
/// failure: the error is [`Error::StateTransitionResultUnconfirmed`], as for a create whose
/// result could not be read, for the caller to reconcile and read the identity again rather than
/// submit another create.
pub async fn identity_from_created_keys(
    sdk: &Sdk,
    created: PartialIdentity,
    executed: Option<ProvedExecution>,
) -> Result<Identity, Error> {
    let identity_id = match executed {
        Some(executed) => match whole_identity_from_created_keys(created, executed) {
            Ok(identity) => return Ok(identity),
            Err(created) => created.id,
        },
        None => created.id,
    };
    match Identity::fetch(sdk, identity_id).await {
        Ok(Some(identity)) => Ok(identity),
        // A node behind the create's block answers that the identity is absent
        Ok(None) => Err(Error::InvalidProvedResponse(format!(
            "identity {identity_id} was proved created but is proved absent now"
        ))
        .into_unconfirmed()),
        Err(error) => Err(error.into_unconfirmed()),
    }
}

/// After an identity create's broadcast, wait for its result — the step both
/// `put_to_platform_and_wait_for_response_*` variants share, with the wait
/// injected so it can be tested without a Platform: the same signed
/// transition is waited for after a successful or ambiguous acknowledgement.
/// Definite broadcast refusals are returned without invoking the wait.
async fn broadcast_then_wait<'a, W, WFut>(
    broadcast: Result<(), Error>,
    submission: TransitionSubmission<'a>,
    wait: W,
) -> Result<Identity, Error>
where
    W: FnOnce(TransitionSubmission<'a>) -> WFut,
    WFut: std::future::Future<Output = Result<Identity, Error>>,
{
    wait_after_broadcast(broadcast, async move { wait(submission).await }).await
}

/// Build and structurally validate the identity create, without broadcasting.
async fn identity_create_with_asset_lock_and_private_key<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    sdk: &Sdk,
    asset_lock_proof: AssetLockProof,
    asset_lock_proof_private_key: &PrivateKey,
    signer: &S,
    settings: Option<PutSettings>,
) -> Result<(StateTransition, BroadcastStateTransitionRequest), Error> {
    // `broadcast_request_for_new_identity_with_private_key` reads
    // `PutSettings::user_fee_increase` internally; threading
    // `settings` straight through honours that knob without the
    // pre-extraction dance. The CL-height retry path in
    // `platform-wallet` relies on `user_fee_increase` to change the
    // ST's signable bytes (Tenderdash's 24h invalid-tx hash cache
    // would silently drop identical-bytes resubmits).
    identity
        .broadcast_request_for_new_identity_with_private_key(
            asset_lock_proof,
            asset_lock_proof_private_key,
            signer,
            sdk.version(),
            settings,
        )
        .await
}

/// Signer-driven counterpart to
/// [`identity_create_with_asset_lock_and_private_key`].
#[cfg(feature = "core_key_wallet")]
#[allow(clippy::too_many_arguments)]
async fn identity_create_with_asset_lock_and_signer<IS, AS>(
    identity: &Identity,
    sdk: &Sdk,
    asset_lock_proof: AssetLockProof,
    asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
    asset_lock_signer: &AS,
    identity_signer: &IS,
    settings: Option<PutSettings>,
) -> Result<(StateTransition, BroadcastStateTransitionRequest), Error>
where
    IS: Signer<IdentityPublicKey>,
    AS: dpp::key_wallet::signer::Signer + Send + Sync,
{
    // `broadcast_request_for_new_identity_with_signer` reads
    // `PutSettings::user_fee_increase` internally; thread `settings`
    // through to honour the CL-height retry's hash-bumping mechanism
    // (see the matching block in `identity_create_with_asset_lock_and_private_key`).
    identity
        .broadcast_request_for_new_identity_with_signer(
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            identity_signer,
            sdk.version(),
            settings,
        )
        .await
}

async fn put_identity_with_address_funding<
    IS: Signer<IdentityPublicKey>,
    AS: Signer<PlatformAddress>,
>(
    identity: &Identity,
    sdk: &Sdk,
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    output: Option<(PlatformAddress, Credits)>,
    identity_signer: &IS,
    input_signer: &AS,
    settings: Option<PutSettings>,
) -> Result<(Identity, AddressInfos, u64), Error> {
    let expected_addresses: BTreeSet<PlatformAddress> =
        inputs.keys().copied().collect::<BTreeSet<_>>();

    let fee_strategy: AddressFundsFeeStrategy =
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

    let user_fee_increase = settings
        .as_ref()
        .and_then(|settings| settings.user_fee_increase)
        .unwrap_or_default();

    // Compute the expected identity ID deterministically from the input addresses
    // and nonces BEFORE they're moved into try_from_inputs_with_signer. This must
    // NOT use identity.id(), which may be a caller-supplied placeholder that doesn't
    // match the platform-computed ID. See https://github.com/dashpay/platform/issues/3095
    let expected_identity_id = identity_id_from_input_addresses(&inputs)?;

    let state_transition = IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
        identity,
        inputs,
        output,
        fee_strategy,
        identity_signer,
        input_signer,
        user_fee_increase,
        sdk.version(),
    )
    .await?;

    ensure_valid_state_transition_structure(&state_transition, sdk.version())?;

    // `metadata.height` is the proof's committed block — the height
    // pin for these absolutes (`AddressFunds::as_of_height`).
    let wait: StateTransitionWaitResult = state_transition
        .broadcast_and_wait_for_outcome(
            sdk,
            StateTransitionProofGuarantee::ExecutionProved,
            settings,
        )
        .await?;
    // A strict wait returns only a result that proves the create executed
    let executed = wait.proved_execution();
    let metadata = wait.metadata;
    // The whole identity, or, from protocol version 16, the keys the create names
    let (proved_identity_id, proved_identity, address_infos_map) = match wait.outcome.into_result()
    {
        StateTransitionProofResult::VerifiedIdentityFullWithAddressInfos(
            proved_identity,
            address_infos_map,
        ) => (proved_identity.id(), Ok(proved_identity), address_infos_map),
        StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(
            created,
            address_infos_map,
        ) => (created.id, Err(created), address_infos_map),
        other => {
            return Err(Error::InvalidProvedResponse(format!(
                "identity proof was expected but not returned: {:?}",
                other
            )))
        }
    };
    if proved_identity_id != expected_identity_id {
        return Err(Error::InvalidProvedResponse(format!(
            "proof returned identity {} but {} was expected (derived from input addresses)",
            proved_identity_id, expected_identity_id
        )));
    }
    let address_infos = collect_address_infos_from_proof(address_infos_map, &expected_addresses)?;
    let proved_identity = match proved_identity {
        Ok(proved_identity) => proved_identity,
        // A read that fails leaves the proved create unconfirmed, and the verified address
        // infos go with it: this method returns them only beside the whole identity
        Err(created) => identity_from_created_keys(sdk, created, executed).await?,
    };
    Ok((proved_identity, address_infos, metadata.height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::transition::batch::VerifiedTransactionReceipt;
    use crate::platform::transition::broadcast::retry_tests::{retrying_broadcast, Attempt};
    use crate::platform::transition::broadcast::StateBeforeBlockVerification;
    use dapi_grpc::tonic::Status;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::state_transition::proof_result::StateTransitionProofOutcome;
    use dpp::version::PlatformVersion;

    fn signed_create() -> StateTransition {
        use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
        StateTransition::IdentityCreate(
            IdentityCreateTransitionV0 {
                signature: vec![7; 65].into(),
                ..Default::default()
            }
            .into(),
        )
    }

    fn test_submission(transition: &StateTransition) -> TransitionSubmission<'_> {
        TransitionSubmission::for_legacy_wait(transition).unwrap()
    }

    fn created() -> Identity {
        use dpp::identity::v0::IdentityV0;
        Identity::V0(IdentityV0 {
            id: dpp::prelude::Identifier::from([9; 32]),
            public_keys: Default::default(),
            balance: 1,
            revision: 0,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn should_verify_the_same_identity_after_mixed_transport_retry_outcomes() {
        let submitted = signed_create();
        let (broadcast, sent, executions) = retrying_broadcast(
            &submitted,
            vec![
                Attempt::Error(Status::unavailable("acknowledgement lost")),
                Attempt::Error(Status::resource_exhausted("mempool is full")),
            ],
            1,
        )
        .await;
        assert_eq!(sent.len(), 2);
        assert_eq!(executions, 1);
        let expected = submitted.clone();
        let identity = broadcast_then_wait(
            broadcast,
            test_submission(&submitted),
            |submission| async move {
                assert_eq!(submission.transition, &expected);
                assert_eq!(submission.request().state_transition, sent[0]);
                Ok(created())
            },
        )
        .await
        .expect("identity from the existing verified-result wait");
        assert_eq!(identity, created());
    }

    #[tokio::test]
    async fn should_wait_for_the_same_transition_after_an_already_known_broadcast() {
        let submitted = signed_create();
        let waited_for = std::sync::Mutex::new(None);
        let result = broadcast_then_wait(
            Err(Error::AlreadyExists(
                "tx already exists in cache".to_string(),
            )),
            test_submission(&submitted),
            |submission| {
                *waited_for.lock().unwrap() = Some(submission.transition);
                async { Ok(created()) }
            },
        )
        .await;
        assert_eq!(
            result.unwrap(),
            created(),
            "the wait's identity is the result"
        );
        assert_eq!(
            *waited_for.lock().unwrap(),
            Some(&submitted),
            "the wait must be for the transition that was broadcast"
        );
    }

    #[tokio::test]
    async fn should_preserve_untyped_wait_failure_as_unconfirmed() {
        let result = broadcast_then_wait(
            Err(Error::AlreadyExists(
                "state transition already in mempool".to_string(),
            )),
            test_submission(&signed_create()),
            |_| async { Err(Error::Generic("rejected by Platform".to_string())) },
        )
        .await;
        assert!(
            matches!(result, Err(Error::StateTransitionResultUnconfirmed(cause)) if matches!(*cause, Error::Generic(ref message) if message == "rejected by Platform"))
        );
    }

    #[tokio::test]
    async fn should_not_wait_after_definite_broadcast_failure() {
        let waited = std::sync::atomic::AtomicBool::new(false);
        let result = broadcast_then_wait(
            Err(Error::Generic("broadcast rejected".to_string())),
            test_submission(&signed_create()),
            |_| {
                waited.store(true, std::sync::atomic::Ordering::SeqCst);
                async { Ok(created()) }
            },
        )
        .await;
        assert!(matches!(result, Err(Error::Generic(_))));
        assert!(!waited.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn should_return_the_verified_identity_after_ambiguous_acknowledgements() {
        use dapi_grpc::tonic::Status;
        use rs_dapi_client::transport::TransportError;
        use rs_dapi_client::DapiClientError;
        use std::time::Duration;

        for error in [
            Error::TimeoutReached(Duration::from_secs(10), "lost acknowledgement".into()),
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::deadline_exceeded("relay timed out"),
            ))),
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::unavailable("relay disconnected"),
            ))),
            Error::NoAvailableAddressesToRetry(Box::new(Error::DapiClientError(
                DapiClientError::NoAvailableAddressesToRetry(Box::new(TransportError::Grpc(
                    Status::resource_exhausted("broadcasting state transition is timed out"),
                ))),
            ))),
        ] {
            let submitted = signed_create();
            let expected = submitted.clone();
            let identity = broadcast_then_wait(
                Err(error.into_unconfirmed()),
                test_submission(&submitted),
                |submission| async move {
                    assert_eq!(
                        submission.transition, &expected,
                        "wait for the original signed bytes"
                    );
                    // The identity wait's
                    // proof gate owns this result. This seam tests that the
                    // result is awaited and propagated without another broadcast.
                    Ok(created())
                },
            )
            .await
            .expect("verified identity result");
            assert_eq!(identity, created());
        }
    }

    #[tokio::test]
    async fn should_preserve_failed_verification_after_ambiguous_acknowledgement() {
        let result = broadcast_then_wait(
            Err(Error::TimeoutReached(
                std::time::Duration::from_secs(10),
                "relay timed out".into(),
            )),
            test_submission(&signed_create()),
            |_| async {
                Err(Error::InvalidProvedResponse(
                    "invalid identity proof".into(),
                ))
            },
        )
        .await;
        assert!(
            matches!(result, Err(Error::StateTransitionResultUnconfirmed(cause)) if matches!(*cause, Error::InvalidProvedResponse(ref message) if message == "invalid identity proof"))
        );
    }

    /// The keys a create named and the balance and revision a proof from protocol version 16
    /// holds.
    fn created_keys(revision: u64) -> (Identity, PartialIdentity) {
        let identity = Identity::random_identity(2, Some(31), PlatformVersion::latest()).unwrap();
        let created = PartialIdentity {
            id: identity.id(),
            loaded_public_keys: identity.public_keys().clone(),
            balance: Some(identity.balance()),
            revision: Some(revision),
            not_found_public_keys: Default::default(),
        };
        (identity, created)
    }

    /// A wait for the create of `created` whose verified receipt has `code`, if any.
    fn create_wait(created: PartialIdentity, receipt: Option<u32>) -> StateTransitionWaitResult {
        StateTransitionWaitResult {
            outcome: StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedCreatedIdentity(created),
            ),
            metadata: Default::default(),
            receipt: receipt.map(|code| VerifiedTransactionReceipt {
                block_height: 42,
                code,
                gas_used: 1,
            }),
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    /// The evidence of a wait whose receipt proves the create executed.
    fn executed() -> Option<ProvedExecution> {
        let evidence = create_wait(created_keys(0).1, Some(0)).proved_execution();
        assert!(evidence.is_some());
        evidence
    }

    /// The identity `created` names with one key more, which an update or another create of the
    /// same identity left: what a whole read finds.
    fn with_another_key(created: &PartialIdentity) -> Identity {
        let mut whole = Identity::random_identity(3, Some(33), PlatformVersion::latest()).unwrap();
        whole.set_id(created.id);
        assert!(whole.public_keys().len() > created.loaded_public_keys.len());
        whole
    }

    /// At revision 0 no update has run, and only an update adds keys, so the keys of a create
    /// that the wait proved executed are all the identity holds: the identity is built from the
    /// proof, with no read.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_build_the_created_identity_from_its_keys_at_revision_0() {
        let sdk = Sdk::new_mock();
        let (identity, created) = created_keys(0);

        let built = identity_from_created_keys(&sdk, created, executed())
            .await
            .unwrap();

        assert_eq!(built.id(), identity.id());
        assert_eq!(built.public_keys(), identity.public_keys());
        assert_eq!(built.balance(), identity.balance());
        assert_eq!(built.revision(), 0);
    }

    /// Keys reported missing, or no balance, mean the created keys are not a whole identity at
    /// revision 0 either: nothing is built from them.
    #[test]
    fn should_build_a_whole_identity_only_from_complete_created_keys_at_revision_0() {
        let executed = executed().unwrap();
        let (identity, created) = created_keys(0);
        assert_eq!(
            whole_identity_from_created_keys(created.clone(), executed)
                .map(|built| built.public_keys().clone()),
            Ok(identity.public_keys().clone())
        );

        let mut missing_key = created.clone();
        missing_key.not_found_public_keys.insert(7);
        let mut no_balance = created.clone();
        no_balance.balance = None;
        let mut updated = created;
        updated.revision = Some(1);
        for incomplete in [missing_key, no_balance, updated] {
            assert_eq!(
                whole_identity_from_created_keys(incomplete.clone(), executed),
                Err(incomplete)
            );
        }
    }

    /// Without the wait's evidence that this create executed, the keys at revision 0 may be
    /// those of another create of the same identity, which named more: the identity is read
    /// whole, and the key the other create added is kept.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_the_whole_identity_at_revision_0_without_proof_that_this_create_ran() {
        let mut sdk = Sdk::new_mock();
        let (_, created) = created_keys(0);
        let whole = with_another_key(&created);
        sdk.mock()
            .expect_fetch::<Identity, _>(created.id, Some(whole.clone()))
            .await
            .unwrap();

        let read = identity_from_created_keys(&sdk, created, None)
            .await
            .unwrap();

        assert_eq!(read, whole);
    }

    /// Keys reported missing at revision 0 take the proved read, as a later revision does.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_the_whole_identity_when_a_created_key_is_reported_missing() {
        let mut sdk = Sdk::new_mock();
        let (_, mut created) = created_keys(0);
        created.not_found_public_keys.insert(7);
        let whole = with_another_key(&created);
        sdk.mock()
            .expect_fetch::<Identity, _>(created.id, Some(whole.clone()))
            .await
            .unwrap();

        let read = identity_from_created_keys(&sdk, created, executed())
            .await
            .unwrap();

        assert_eq!(read, whole);
    }

    /// At a later revision an update may have added a key the proof of the create does not
    /// show: the identity is read whole, so that a caller keeping it does not lose that key.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_the_whole_identity_when_an_update_may_have_added_keys() {
        let mut sdk = Sdk::new_mock();
        let (_, created) = created_keys(1);
        let whole = with_another_key(&created);
        sdk.mock()
            .expect_fetch::<Identity, _>(created.id, Some(whole.clone()))
            .await
            .unwrap();

        let read = identity_from_created_keys(&sdk, created, executed())
            .await
            .unwrap();

        assert_eq!(read, whole);
    }

    /// The proof shows the identity exists, so a whole-identity read that fails leaves the
    /// create unconfirmed, never a failure that would invite another create: whether the read
    /// answers that the identity is absent (a node behind the create's block) or fails (here, no
    /// answer is set up), and whether the read was needed for a later revision or for want of
    /// evidence that this create ran.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_leave_a_proved_create_unconfirmed_when_its_identity_cannot_be_read() {
        for (revision, evidence) in [(1, executed()), (0, None)] {
            for absent in [true, false] {
                let mut sdk = Sdk::new_mock();
                let (_, created) = created_keys(revision);
                if absent {
                    sdk.mock()
                        .expect_fetch::<Identity, _>(created.id, None::<Identity>)
                        .await
                        .unwrap();
                }

                let error = identity_from_created_keys(&sdk, created, evidence)
                    .await
                    .expect_err("the identity could not be read");

                assert!(
                    error.is_state_transition_result_unconfirmed(),
                    "revision {revision}, absent: {absent}, {error:?}"
                );
            }
        }
    }

    /// From protocol version 16 the proof of a create is the affected state: the strict wait of
    /// an identity put passes on the receipt that proves the create executed, and on nothing
    /// else, and only such a wait gives the evidence that builds an identity from its keys.
    #[test]
    fn should_prove_a_created_identity_executed_only_through_its_receipt() {
        let wait = |receipt| create_wait(created_keys(0).1, receipt);

        assert!(wait(Some(0)).proved_execution().is_some());
        wait(Some(0))
            .require_execution_proved()
            .expect("the receipt proves the create executed");
        for unproved in [None, Some(10_000)] {
            assert_eq!(wait(unproved).proved_execution(), None);
            assert!(matches!(
                wait(unproved).require_execution_proved(),
                Err(Error::ExecutionNotProved(_))
            ));
        }
    }

    #[tokio::test]
    async fn should_wait_after_successful_identity_broadcast() {
        assert_eq!(
            broadcast_then_wait(Ok(()), test_submission(&signed_create()), |_| async {
                Ok(created())
            })
            .await
            .unwrap(),
            created()
        );
    }
}
