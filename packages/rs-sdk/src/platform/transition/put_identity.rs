use super::address_inputs::{collect_address_infos_from_proof, AddressInputs};
use super::put_settings::PutSettings;
use super::validation::{PlaceholderSigner, PLACEHOLDER_ASSET_LOCK_KEY};
use super::waitable::Waitable;
use crate::platform::transition::broadcast::{
    wait_after_broadcast, BroadcastStateTransition, StateTransitionWaitResult, TypedWaitResult,
};
use crate::platform::transition::broadcast_identity::BroadcastRequestForNewIdentity;
use crate::platform::transition::broadcast_request::TransitionSubmission;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::dashcore::PrivateKey;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, IdentityV0, PartialIdentity};
use dpp::native_bls::NativeBlsModule;
use dpp::prelude::{AddressNonce, AssetLockProof, Identifier, Identity};
use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_id_from_input_addresses;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::AddressInfos;
use rs_dapi_client::transport::sleep;
use rs_dapi_client::CanRetry;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Trait for creating identities on the platform.
///
/// Local structure validation can proceed without a proved network version.
/// Platform charges a refused key set to the asset lock or input addresses.
/// Use [`CheckedIdentityCreate`](super::checked_identity_create::CheckedIdentityCreate)
/// to require a proved version and check the keys before signing.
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
            TransitionSubmission::submit_request(&state_transition, request, sdk, settings, None)
                .await?;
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
        self.put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
            sdk,
            asset_lock_proof,
            asset_lock_proof_private_key,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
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
            TransitionSubmission::submit_request(&state_transition, request, sdk, settings, None)
                .await?;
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
        self.put_to_platform_and_wait_for_response_with_signer_with_wait_result(
            sdk,
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            identity_signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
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
        self.put_with_address_funding_with_wait_result(
            sdk,
            inputs,
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
        .map(|waited| (waited.value.0, waited.value.1, waited.metadata.height))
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
        self.put_with_address_funding_fetching_nonces_with_wait_result(
            sdk,
            inputs,
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
        .map(|waited| (waited.value.0, waited.value.1, waited.metadata.height))
    }
}

/// The [`PutIdentity`] creates that return the created identity with what their wait
/// established: the guarantee, the owner's balance, the metadata, the receipt and the state
/// before the transition's block.
///
/// The identity is what the create's wait stands for, as the plain method makes it: built from
/// the keys the create names when they are its whole key set, otherwise read whole
/// ([`identity_from_created_keys`]). A read is `value` only: the other fields are still the
/// wait's, and `metadata` is the block of the proof of the create, not of the read. For a
/// create, `state_before_block` shows the keys the create names as absent before its block, not
/// a whole identity.
#[async_trait::async_trait]
pub trait PutIdentityWithWaitResult<IS: Signer<IdentityPublicKey>>: PutIdentity<IS> {
    /// [`PutIdentity::put_to_platform_and_wait_for_response_with_private_key`] that returns the
    /// identity with what the wait established. When the result wait reports the identity
    /// already exists, the identity is read instead, as the plain method does: the result then
    /// carries that read's metadata, the
    /// [`AffectedState`](StateTransitionProofGuarantee::AffectedState) guarantee, no receipt and
    /// no state before a block.
    async fn put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Self>, Error>
    where
        Self: Sized;

    /// [`PutIdentity::put_to_platform_and_wait_for_response_with_signer`] that returns the
    /// identity with what the wait established, as
    /// [`Self::put_to_platform_and_wait_for_response_with_private_key_with_wait_result`] does.
    #[cfg(feature = "core_key_wallet")]
    async fn put_to_platform_and_wait_for_response_with_signer_with_wait_result<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Self>, Error>
    where
        Self: Sized,
        AS: dpp::key_wallet::signer::Signer + Send + Sync;

    /// [`PutIdentity::put_with_address_funding`] that returns the identity, and the input
    /// addresses and the change output's, if there is one, as the proof shows them, with what
    /// the wait established. The height the plain method returns is `metadata.height`.
    async fn put_with_address_funding_with_wait_result<AS: Signer<PlatformAddress> + Send + Sync>(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(Identity, AddressInfos)>, Error>;

    /// [`PutIdentity::put_with_address_funding_fetching_nonces`] that returns the identity,
    /// and the input addresses and the change output's, if there is one, with what the wait
    /// established, as [`Self::put_with_address_funding_with_wait_result`] does.
    async fn put_with_address_funding_fetching_nonces_with_wait_result<
        AS: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(Identity, AddressInfos)>, Error>;
}

#[async_trait::async_trait]
impl<IS: Signer<IdentityPublicKey>> PutIdentityWithWaitResult<IS> for Identity {
    async fn put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Identity>, Error> {
        let (state_transition, request) = identity_create_with_asset_lock_and_private_key(
            self,
            sdk,
            asset_lock_proof,
            asset_lock_proof_private_key,
            signer,
            settings,
        )
        .await?;
        submit_identity_create_and_wait(sdk, &state_transition, request, settings).await
    }

    #[cfg(feature = "core_key_wallet")]
    async fn put_to_platform_and_wait_for_response_with_signer_with_wait_result<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Identity>, Error>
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
            TransitionSubmission::submit_request(&state_transition, request, sdk, settings, None)
                .await?;
        broadcast_then_wait(broadcast, submission, |submission| async move {
            submission
                .wait_for_identity_with_wait_result(sdk, settings)
                .await
        })
        .await
    }

    async fn put_with_address_funding_with_wait_result<
        AS: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(Identity, AddressInfos)>, Error> {
        put_identity_with_address_funding(
            self,
            sdk,
            AddressInputs::Provided(inputs),
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
    }

    async fn put_with_address_funding_fetching_nonces_with_wait_result<
        AS: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(Identity, AddressInfos)>, Error> {
        put_identity_with_address_funding(
            self,
            sdk,
            AddressInputs::Fetch(inputs),
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
    }
}

/// How many times [`identity_from_created_keys`] reads a proved create's identity again when a
/// read does not show it at the revision its proof shows or a later one.
const CREATED_IDENTITY_REREADS: u32 = 3;

/// The wait before the first re-read of a proved create's identity; each later one waits that
/// much longer.
const CREATED_IDENTITY_REREAD_DELAY: Duration = Duration::from_secs(1);

/// The keys an identity create named, as the proof of a wait for it holds them from protocol
/// version 16, with whether that same wait proved this create executed.
///
/// From protocol version 16 the proof of a create holds the keys the create names, with the
/// identity's balance and revision, and not the identity's whole key set
/// ([`StateTransitionProofResult::VerifiedCreatedIdentity`] and its siblings): an update may
/// have added keys since, which the proof says nothing of, and another create of the same
/// identity may have named other keys. [`identity_from_created_keys`] turns it into the whole
/// identity.
///
/// Only [`StateTransitionWaitResult::created_identity_keys`] and the `created_identity_keys` of
/// a [`TypedWaitResult`] that holds the proved result make one, both from the result and the
/// evidence of one wait, so evidence of another wait cannot stand for the keys.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedIdentityKeys {
    keys: PartialIdentity,
    executed: bool,
}

impl CreatedIdentityKeys {
    /// The created identity's id.
    pub fn id(&self) -> Identifier {
        self.keys.id
    }

    /// Whether the wait that proved these keys proved this create executed: a verified
    /// receipt of its inclusion with code 0.
    pub fn is_execution_proved(&self) -> bool {
        self.executed
    }

    /// The whole identity these keys are, when they are its whole key set; otherwise they are
    /// handed back, for the identity to be read whole.
    ///
    /// Only an update adds keys to an identity, and every update raises its revision, so at
    /// revision 0, with a balance and no key reported missing, the keys of the create that
    /// made the identity are all it holds. Whether these are that create's keys only the wait's
    /// evidence that this create executed shows: the proof alone does not tell this create
    /// from another of the same identity, signed with other keys by whoever else can spend what
    /// funds it (an identity created from the shielded pool takes its id from the notes it
    /// spends, not from its keys).
    fn into_whole_identity(self) -> Result<Identity, Self> {
        match (self.executed, self.keys.balance, self.keys.revision) {
            (true, Some(balance), Some(0)) if self.keys.not_found_public_keys.is_empty() => {
                Ok(IdentityV0 {
                    id: self.keys.id,
                    public_keys: self.keys.loaded_public_keys,
                    balance,
                    revision: 0,
                }
                .into())
            }
            _ => Err(self),
        }
    }
}

impl CreatedIdentityKeys {
    /// The keys `result` holds when it is one of the created-identity results of protocol
    /// version 16, with `executed`, whether the wait that proved `result` proved the create
    /// executed. The one place that reads them out of a result, for a wait and for a typed
    /// result alike.
    fn from_result(result: &StateTransitionProofResult, executed: bool) -> Option<Self> {
        let keys = match result {
            StateTransitionProofResult::VerifiedCreatedIdentity(keys)
            | StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(keys, _)
            | StateTransitionProofResult::VerifiedCreatedIdentityWithShieldedNullifiers(keys, _) => {
                keys.clone()
            }
            _ => return None,
        };
        Some(CreatedIdentityKeys { keys, executed })
    }
}

impl StateTransitionWaitResult {
    /// The keys the identity create this wait was for named, when its result is one of the
    /// created-identity results of protocol version 16
    /// ([`StateTransitionProofResult::VerifiedCreatedIdentity`] and its siblings), with whether
    /// this wait proved the create executed ([`Self::is_execution_proved`]). The rest of the
    /// result, the address infos or the nullifiers, stays in `outcome`. `None` for any other
    /// result, the whole identity a producer before protocol version 16 proves included.
    pub fn created_identity_keys(&self) -> Option<CreatedIdentityKeys> {
        CreatedIdentityKeys::from_result(self.outcome.result(), self.is_execution_proved())
    }
}

impl TypedWaitResult<StateTransitionProofResult> {
    /// [`StateTransitionWaitResult::created_identity_keys`] for a typed result whose value is
    /// the verified result of an identity create, as the create from the shielded pool returns
    /// it: the keys the create named, with whether this result's wait proved the create
    /// executed ([`Self::is_execution_proved`]). [`identity_from_created_keys`] turns them into
    /// the whole identity. `None` for any other result.
    pub fn created_identity_keys(&self) -> Option<CreatedIdentityKeys> {
        CreatedIdentityKeys::from_result(&self.value, self.is_execution_proved())
    }
}

/// The whole identity an identity create's proved keys (`created`) stand for: the one place
/// that decides when those keys are the whole identity, and how the identity is read when they
/// are not.
///
/// When the wait proved this create executed and the keys are at revision 0, the identity is
/// built from them with no read ([`CreatedIdentityKeys`]). Otherwise it is read whole, proved,
/// so that a key an update added since, or a key set another create of the same identity
/// named, is not lost. A read counts only at the revision the proof shows or a later one: an
/// older read, as a node behind an update answers, may lack a key the update added.
///
/// The proof shows the identity exists, so a read that does not count is not a failure of the
/// create. The identity is read again, up to three times, one, two and three seconds apart, for
/// a node that is behind to catch up or another node to answer; a read that failed in a way no
/// re-read mends is not repeated. If no read counts, the error is
/// [`Error::StateTransitionResultUnconfirmed`], as for a create whose result could not be read:
/// the caller reconciles and reads the identity again rather than submit another create. A
/// proof without a revision fails closed the same way.
///
/// The revision bounds the keys, not the balance: a read at the proved revision may be of a
/// block before the proof's, with the balance that block left.
pub async fn identity_from_created_keys(
    sdk: &Sdk,
    created: CreatedIdentityKeys,
) -> Result<Identity, Error> {
    let created = match created.into_whole_identity() {
        Ok(identity) => return Ok(identity),
        Err(created) => created,
    };
    let identity_id = created.id();
    let Some(proved_revision) = created.keys.revision else {
        return Err(Error::InvalidProvedResponse(format!(
            "the proof of identity {identity_id}'s create holds no revision, so no read of it \
             can be shown to be as new as the proof"
        ))
        .into_unconfirmed());
    };
    let mut rereads = 0;
    loop {
        let unread = match Identity::fetch(sdk, identity_id).await {
            Ok(Some(identity)) if identity.revision() >= proved_revision => return Ok(identity),
            // A node behind an update the proof shows
            Ok(Some(identity)) => Error::InvalidProvedResponse(format!(
                "identity {identity_id} was read at revision {}, older than revision \
                 {proved_revision}, which its create's proof shows",
                identity.revision()
            )),
            // A node behind the create's block
            Ok(None) => Error::InvalidProvedResponse(format!(
                "identity {identity_id} was proved created but is proved absent now"
            )),
            Err(error) if !error.can_retry() => return Err(error.into_unconfirmed()),
            Err(error) => error,
        };
        if rereads == CREATED_IDENTITY_REREADS {
            return Err(unread.into_unconfirmed());
        }
        rereads += 1;
        sleep(CREATED_IDENTITY_REREAD_DELAY.saturating_mul(rereads)).await;
    }
}

/// The identity a wait for an identity create stands for, when its result holds no more than
/// the identity (an asset-lock create): from protocol version 16 the keys the create names,
/// made whole by [`identity_from_created_keys`] with what the wait proved of the create. Any
/// other result, the whole identity a producer before protocol version 16 proves included,
/// stands for the create only when the wait proved it executed, as a strict wait requires.
pub(crate) async fn identity_from_create_wait(
    sdk: &Sdk,
    wait: StateTransitionWaitResult,
) -> Result<Identity, Error> {
    match wait.created_identity_keys() {
        Some(created) => identity_from_created_keys(sdk, created).await,
        None => wait.require_execution_proved()?.into_result(),
    }
}

/// What a wait for an address-funded identity create stands for, once the create was sent:
/// the identity, the input addresses and the change output's, if it has one, as the proof shows
/// them, and the height of the proof's block, which pins those absolutes
/// (`AddressFunds::as_of_height`).
///
/// From protocol version 16 the proof holds the keys the create names, made whole by
/// [`identity_from_created_keys`] with what the wait proved of the create; the whole identity a
/// producer before protocol version 16 proves stands for the create only when the wait proved
/// it executed, and is otherwise unconfirmed, as a strict wait after a send is. The proved
/// identity must be the one `expected_identity_id` names, and the proved addresses exactly
/// `expected_addresses`: those the create spends and its change output's.
async fn address_funded_identity_from_wait(
    sdk: &Sdk,
    wait: StateTransitionWaitResult,
    expected_identity_id: Identifier,
    expected_addresses: &BTreeSet<PlatformAddress>,
) -> Result<(Identity, AddressInfos, u64), Error> {
    let created = wait.created_identity_keys();
    let wait = match created {
        Some(_) => wait,
        None => wait
            .require_execution_proved()
            .map_err(Error::into_unconfirmed)?,
    };
    let height = wait.metadata.height;
    let (proved_identity, address_infos_map) = match (wait.outcome.into_result(), created) {
        (
            StateTransitionProofResult::VerifiedIdentityFullWithAddressInfos(
                proved_identity,
                address_infos_map,
            ),
            _,
        ) => (Ok(proved_identity), address_infos_map),
        (
            StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(
                _,
                address_infos_map,
            ),
            Some(created),
        ) => (Err(created), address_infos_map),
        (other, _) => {
            return Err(Error::InvalidProvedResponse(format!(
                "identity proof was expected but not returned: {:?}",
                other
            )))
        }
    };
    let proved_identity_id = match &proved_identity {
        Ok(proved_identity) => proved_identity.id(),
        Err(created) => created.id(),
    };
    if proved_identity_id != expected_identity_id {
        return Err(Error::InvalidProvedResponse(format!(
            "proof returned identity {} but {} was expected (derived from input addresses)",
            proved_identity_id, expected_identity_id
        )));
    }
    let address_infos = collect_address_infos_from_proof(address_infos_map, expected_addresses)?;
    let proved_identity = match proved_identity {
        Ok(proved_identity) => proved_identity,
        // A read that does not count leaves the proved create unconfirmed, and the verified
        // address infos go with it: this method returns them only beside the whole identity
        Err(created) => identity_from_created_keys(sdk, created).await?,
    };
    Ok((proved_identity, address_infos, height))
}

/// After an identity create's broadcast, wait for its result — the step both
/// `put_to_platform_and_wait_for_response_*` variants share, with the wait
/// injected so it can be tested without a Platform: the same signed
/// transition is waited for after a successful or ambiguous acknowledgement.
/// Definite broadcast refusals are returned without invoking the wait.
async fn broadcast_then_wait<'a, T, W, WFut>(
    broadcast: Result<(), Error>,
    submission: TransitionSubmission<'a>,
    wait: W,
) -> Result<T, Error>
where
    W: FnOnce(TransitionSubmission<'a>) -> WFut,
    WFut: std::future::Future<Output = Result<T, Error>>,
{
    wait_after_broadcast(broadcast, async move { wait(submission).await }).await
}

async fn check_asset_lock_create(
    identity: &Identity,
    sdk: &Sdk,
    proof: &AssetLockProof,
    signer: &impl Signer<IdentityPublicKey>,
    settings: Option<PutSettings>,
) -> Result<(), Error> {
    let placeholder = &PlaceholderSigner(signer);
    let fee = settings
        .and_then(|s| s.user_fee_increase)
        .unwrap_or_default();
    sdk.ensure_valid_before_signing(
        settings,
        |version| async move {
            Ok(
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    identity,
                    proof.clone(),
                    &PLACEHOLDER_ASSET_LOCK_KEY,
                    placeholder,
                    &NativeBlsModule,
                    fee,
                    version,
                )
                .await?,
            )
        },
        sdk.version(),
    )
    .await
}

/// Send a signed identity create built by
/// [`identity_create_with_asset_lock_and_private_key`] and wait for its result: the second
/// half of
/// [`PutIdentityWithWaitResult::put_to_platform_and_wait_for_response_with_private_key_with_wait_result`],
/// for a caller that signed the create earlier.
pub(crate) async fn submit_identity_create_and_wait(
    sdk: &Sdk,
    state_transition: &StateTransition,
    request: BroadcastStateTransitionRequest,
    settings: Option<PutSettings>,
) -> Result<TypedWaitResult<Identity>, Error> {
    let (submission, broadcast) =
        TransitionSubmission::submit_request(state_transition, request, sdk, settings, None)
            .await?;
    broadcast_then_wait(broadcast, submission, |submission| async move {
        submission
            .wait_for_identity_with_wait_result(sdk, settings)
            .await
    })
    .await
}

/// Build and structurally validate the identity create, without broadcasting.
pub(crate) async fn identity_create_with_asset_lock_and_private_key<
    S: Signer<IdentityPublicKey>,
>(
    identity: &Identity,
    sdk: &Sdk,
    asset_lock_proof: AssetLockProof,
    asset_lock_proof_private_key: &PrivateKey,
    signer: &S,
    settings: Option<PutSettings>,
) -> Result<(StateTransition, BroadcastStateTransitionRequest), Error> {
    check_asset_lock_create(identity, sdk, &asset_lock_proof, signer, settings).await?;
    // `broadcast_request_for_new_identity_with_private_key` reads
    // `PutSettings::user_fee_increase` internally; threading
    // `settings` straight through honours that knob without the
    // pre-extraction dance. The CL-height retry path in
    // `platform-wallet` relies on `user_fee_increase` to change the
    // ST's signable bytes (Tenderdash's 24h invalid-tx hash cache
    // would silently drop identical-bytes resubmits).
    let (transition, request) = identity
        .broadcast_request_for_new_identity_with_private_key(
            asset_lock_proof,
            asset_lock_proof_private_key,
            signer,
            sdk.version(),
            settings,
        )
        .await?;
    sdk.ensure_valid_state_transition(&transition, settings)
        .await?;
    Ok((transition, request))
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
    check_asset_lock_create(identity, sdk, &asset_lock_proof, identity_signer, settings).await?;
    // `broadcast_request_for_new_identity_with_signer` reads
    // `PutSettings::user_fee_increase` internally; thread `settings`
    // through to honour the CL-height retry's hash-bumping mechanism
    // (see the matching block in `identity_create_with_asset_lock_and_private_key`).
    let (transition, request) = identity
        .broadcast_request_for_new_identity_with_signer(
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            identity_signer,
            sdk.version(),
            settings,
        )
        .await?;
    sdk.ensure_valid_state_transition(&transition, settings)
        .await?;
    Ok((transition, request))
}

async fn put_identity_with_address_funding<
    IS: Signer<IdentityPublicKey>,
    AS: Signer<PlatformAddress>,
>(
    identity: &Identity,
    sdk: &Sdk,
    inputs: AddressInputs,
    output: Option<(PlatformAddress, Credits)>,
    identity_signer: &IS,
    input_signer: &AS,
    settings: Option<PutSettings>,
) -> Result<TypedWaitResult<(Identity, AddressInfos)>, Error> {
    let identity_placeholder = PlaceholderSigner(identity_signer);
    let input_placeholder = PlaceholderSigner(input_signer);
    sdk.ensure_valid_before_signing(
        settings,
        |version| {
            build_address_funded_identity(
                identity,
                inputs.for_validation(),
                output,
                &identity_placeholder,
                &input_placeholder,
                settings,
                version,
            )
        },
        sdk.version(),
    )
    .await?;
    let inputs = inputs.resolve(sdk).await?;
    // The proof of the create shows every address it touches: the inputs and the change output
    let expected_addresses: BTreeSet<PlatformAddress> = inputs
        .keys()
        .copied()
        .chain(output.map(|(address, _)| address))
        .collect();

    // Compute the expected identity ID deterministically from the input addresses
    // and nonces BEFORE they're moved into try_from_inputs_with_signer. This must
    // NOT use identity.id(), which may be a caller-supplied placeholder that doesn't
    // match the platform-computed ID. See https://github.com/dashpay/platform/issues/3095
    let expected_identity_id = identity_id_from_input_addresses(&inputs)?;

    let state_transition = build_address_funded_identity(
        identity,
        inputs,
        output,
        identity_signer,
        input_signer,
        settings,
        sdk.version(),
    )
    .await?;
    sdk.ensure_valid_state_transition(&state_transition, settings)
        .await?;

    // The affected state: from protocol version 16 the proof of a create holds the keys it
    // names, which stand for the identity with or without the receipt that proves this create
    // executed ([`address_funded_identity_from_wait`])
    let wait = state_transition
        .broadcast_and_wait_for_outcome(sdk, StateTransitionProofGuarantee::AffectedState, settings)
        .await?;
    // The height the conversion returns beside the identity is the wait's `metadata.height`
    wait.into_typed_with(|wait| {
        address_funded_identity_from_wait(sdk, wait, expected_identity_id, &expected_addresses)
    })
    .await
    .map(|waited| waited.map(|(identity, address_infos, _height)| (identity, address_infos)))
}

async fn build_address_funded_identity<
    IS: Signer<IdentityPublicKey>,
    AS: Signer<PlatformAddress>,
>(
    identity: &Identity,
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    output: Option<(PlatformAddress, Credits)>,
    identity_signer: &IS,
    input_signer: &AS,
    settings: Option<PutSettings>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    let fee_strategy: AddressFundsFeeStrategy =
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

    let user_fee_increase = settings
        .as_ref()
        .and_then(|settings| settings.user_fee_increase)
        .unwrap_or_default();

    Ok(
        IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
            identity,
            inputs,
            output,
            fee_strategy,
            identity_signer,
            input_signer,
            user_fee_increase,
            platform_version,
        )
        .await?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::transition::batch::VerifiedTransactionReceipt;
    use crate::platform::transition::broadcast::retry_tests::{retrying_broadcast, Attempt};
    use crate::platform::transition::broadcast::StateBeforeBlockVerification;
    use dapi_grpc::platform::v0::ResponseMetadata;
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
        let result: Result<Identity, Error> = broadcast_then_wait(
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
        let result: Result<Identity, Error> = broadcast_then_wait(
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

    /// The identity `created` names at `revision`, with one key more, which an update or
    /// another create of the same identity left: what a whole read finds.
    fn read_whole(created: &PartialIdentity, revision: u64) -> Identity {
        let mut whole = Identity::random_identity(3, Some(33), PlatformVersion::latest()).unwrap();
        whole.set_id(created.id);
        whole.set_revision(revision);
        assert!(whole.public_keys().len() > created.loaded_public_keys.len());
        whole
    }

    /// The input address of the address-funded create.
    const ADDRESS: PlatformAddress = PlatformAddress::P2pkh([8; 20]);

    /// The height of the block the wait's proof is of.
    const PROOF_HEIGHT: u64 = 42;

    /// Which create a wait is for: each caller of the conversion and the result it reads.
    #[derive(Clone, Copy, Debug)]
    enum Create {
        /// `put_to_platform_and_wait_for_response_*`, through `wait_for_identity`
        AssetLock,
        /// `put_with_address_funding*`
        AddressFunded,
        /// The wallet's shielded create, which hands the created keys to the conversion
        Shielded,
    }

    /// The result a wait for `create` proves from protocol version 16: the keys it names, and
    /// what the create's kind adds.
    fn created_result(create: Create, created: PartialIdentity) -> StateTransitionProofResult {
        match create {
            Create::AssetLock => StateTransitionProofResult::VerifiedCreatedIdentity(created),
            Create::AddressFunded => {
                StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(
                    created,
                    BTreeMap::from([(ADDRESS, Some((1, 500)))]),
                )
            }
            Create::Shielded => {
                StateTransitionProofResult::VerifiedCreatedIdentityWithShieldedNullifiers(
                    created,
                    vec![(vec![7; 32], true)],
                )
            }
        }
    }

    /// A wait whose proof holds `result` with `guarantee`, at [`PROOF_HEIGHT`], and whose
    /// verified receipt has `receipt` as its code, if it has one.
    fn wait_with(
        result: StateTransitionProofResult,
        guarantee: StateTransitionProofGuarantee,
        receipt: Option<u32>,
    ) -> StateTransitionWaitResult {
        StateTransitionWaitResult {
            outcome: match guarantee {
                StateTransitionProofGuarantee::ExecutionProved => {
                    StateTransitionProofOutcome::execution_proved(result)
                }
                StateTransitionProofGuarantee::AffectedState => {
                    StateTransitionProofOutcome::affected_state(result)
                }
            },
            metadata: ResponseMetadata {
                height: PROOF_HEIGHT,
                ..Default::default()
            },
            receipt: receipt.map(|code| VerifiedTransactionReceipt {
                block_height: PROOF_HEIGHT,
                code,
                gas_used: 1,
            }),
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    /// What `create`'s caller makes of `wait`: the identity, and for the address-funded create
    /// the address infos and height it returns beside it.
    async fn convert(
        sdk: &Sdk,
        create: Create,
        wait: StateTransitionWaitResult,
        identity_id: Identifier,
    ) -> Result<Identity, Error> {
        match create {
            Create::AssetLock => identity_from_create_wait(sdk, wait).await,
            Create::AddressFunded => {
                let (identity, infos, height) = address_funded_identity_from_wait(
                    sdk,
                    wait,
                    identity_id,
                    &BTreeSet::from([ADDRESS]),
                )
                .await?;
                assert_eq!(height, PROOF_HEIGHT);
                assert_eq!(infos.len(), 1);
                Ok(identity)
            }
            Create::Shielded => {
                let created = wait
                    .created_identity_keys()
                    .expect("a created-identity result");
                identity_from_created_keys(sdk, created).await
            }
        }
    }

    /// What the whole read of the identity answers.
    #[derive(Clone, Copy, Debug)]
    enum Read {
        /// Nothing is asked: a read here would answer that the identity is absent.
        NotAsked,
        /// The identity, with a key more than the create named, at this revision.
        Whole(u64),
        /// That the identity is absent.
        Absent,
        /// No answer: the read fails.
        Fails,
    }

    /// What the caller returns.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Returned {
        /// The identity built from the keys the create named.
        BuiltFromKeys,
        /// The identity the whole read found.
        ReadWhole,
        /// The create, unconfirmed, after the identity was read again, a second, two and three
        /// seconds apart, for a read that may count later.
        UnconfirmedAfterRereads,
        /// The create, unconfirmed at once, for a read that failed in a way no re-read mends
        /// (here a request the mock does not answer).
        Unconfirmed,
    }

    /// Each caller of the conversion, for each of its result variants from protocol version
    /// 16: the identity is built from the keys only at revision 0 with the wait's evidence that
    /// this create executed, and read whole otherwise; a read counts only at the revision the
    /// proof shows or a later one, and the identity is read again before the create is left
    /// unconfirmed.
    #[cfg(feature = "mocks")]
    #[tokio::test(start_paused = true)]
    async fn should_turn_the_proved_keys_of_each_create_into_the_whole_identity() {
        // (case, proved revision, receipt code, read, returned)
        let cases: [(&str, u64, Option<u32>, Read, Returned); 7] = [
            (
                "revision 0, executed",
                0,
                Some(0),
                Read::NotAsked,
                Returned::BuiltFromKeys,
            ),
            (
                "revision above 0, executed",
                1,
                Some(0),
                Read::Whole(1),
                Returned::ReadWhole,
            ),
            (
                "revision 0, no receipt",
                0,
                None,
                Read::Whole(0),
                Returned::ReadWhole,
            ),
            (
                "revision 0, a receipt of a paid refusal",
                0,
                Some(10_000),
                Read::Whole(0),
                Returned::ReadWhole,
            ),
            (
                "read older than the proof",
                2,
                Some(0),
                Read::Whole(1),
                Returned::UnconfirmedAfterRereads,
            ),
            (
                "read absent",
                1,
                Some(0),
                Read::Absent,
                Returned::UnconfirmedAfterRereads,
            ),
            ("read fails", 1, None, Read::Fails, Returned::Unconfirmed),
        ];
        for create in [Create::AssetLock, Create::AddressFunded, Create::Shielded] {
            for (case, revision, receipt, read, returned) in cases {
                let mut sdk = Sdk::new_mock();
                let (identity, created) = created_keys(revision);
                let whole = match read {
                    Read::Whole(read_revision) => Some(read_whole(&created, read_revision)),
                    Read::NotAsked | Read::Absent | Read::Fails => None,
                };
                if !matches!(read, Read::Fails) {
                    sdk.mock()
                        .expect_fetch::<Identity, _>(created.id, whole.clone())
                        .await
                        .unwrap();
                }
                let wait = wait_with(
                    created_result(create, created.clone()),
                    StateTransitionProofGuarantee::AffectedState,
                    receipt,
                );
                let started = tokio::time::Instant::now();

                let result = convert(&sdk, create, wait, created.id).await;

                let context = format!("{create:?}, {case}: {result:?}");
                match returned {
                    Returned::BuiltFromKeys => {
                        let built = result.expect(&context);
                        assert_eq!(built.id(), identity.id(), "{context}");
                        assert_eq!(built.public_keys(), identity.public_keys(), "{context}");
                        assert_eq!(built.balance(), identity.balance(), "{context}");
                        assert_eq!(built.revision(), 0, "{context}");
                    }
                    Returned::ReadWhole => {
                        assert_eq!(result.expect(&context), whole.unwrap(), "{context}");
                        assert_eq!(started.elapsed(), Duration::ZERO, "{context}");
                    }
                    Returned::UnconfirmedAfterRereads | Returned::Unconfirmed => {
                        let error = result.expect_err(&context);
                        assert!(error.is_state_transition_result_unconfirmed(), "{context}");
                        let waited = if returned == Returned::Unconfirmed {
                            Duration::ZERO
                        } else {
                            Duration::from_secs(6)
                        };
                        assert_eq!(started.elapsed(), waited, "{context}");
                    }
                }
            }
        }
    }

    /// A proof before protocol version 16 holds the whole identity, which each caller returns
    /// as before, and only with the wait's evidence that the create executed: the shielded
    /// create's whole identity is the wallet's to read, as before.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_return_the_whole_identity_a_proof_before_protocol_version_16_holds() {
        let sdk = Sdk::new_mock();
        let (identity, _) = created_keys(0);
        // The whole identity a producer before 16 proves for `create`
        let full_result = |create| match create {
            Create::AssetLock => StateTransitionProofResult::VerifiedIdentity(identity.clone()),
            Create::AddressFunded | Create::Shielded => {
                StateTransitionProofResult::VerifiedIdentityFullWithAddressInfos(
                    identity.clone(),
                    BTreeMap::from([(ADDRESS, Some((1, 500)))]),
                )
            }
        };
        for create in [Create::AssetLock, Create::AddressFunded] {
            // Proved executed by the proof itself, as a producer before 16 proves a create
            let wait = wait_with(
                full_result(create),
                StateTransitionProofGuarantee::ExecutionProved,
                None,
            );
            assert_eq!(wait.created_identity_keys(), None);
            assert_eq!(
                convert(&sdk, create, wait, identity.id()).await.unwrap(),
                identity,
                "{create:?}"
            );

            // A result that does not prove the create executed is not the create's identity
            let wait = wait_with(
                full_result(create),
                StateTransitionProofGuarantee::AffectedState,
                None,
            );
            let error = convert(&sdk, create, wait, identity.id())
                .await
                .expect_err("no evidence that the create executed");
            let cause = match &error {
                Error::StateTransitionResultUnconfirmed(cause) => cause.as_ref(),
                error => error,
            };
            assert!(
                matches!(cause, Error::ExecutionNotProved(_)),
                "{create:?}: {error:?}"
            );
        }

        let shielded = wait_with(
            StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(
                identity,
                vec![(vec![7; 32], true)],
            ),
            StateTransitionProofGuarantee::AffectedState,
            None,
        );
        assert_eq!(shielded.created_identity_keys(), None);
    }

    /// The evidence travels with the keys from the wait that proved them: only a verified
    /// receipt with code 0 of that wait counts, and a proof without a revision is not read.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_take_the_evidence_for_the_created_keys_from_their_own_wait() {
        let (_, created) = created_keys(0);
        let evidence = |receipt| {
            wait_with(
                created_result(Create::AssetLock, created.clone()),
                StateTransitionProofGuarantee::AffectedState,
                receipt,
            )
            .created_identity_keys()
            .expect("a created-identity result")
            .is_execution_proved()
        };
        assert!(evidence(Some(0)));
        assert!(!evidence(None));
        assert!(!evidence(Some(10_000)));

        let mut without_revision = created;
        without_revision.revision = None;
        let created = wait_with(
            created_result(Create::AssetLock, without_revision),
            StateTransitionProofGuarantee::AffectedState,
            Some(0),
        )
        .created_identity_keys()
        .unwrap();
        let error = identity_from_created_keys(&Sdk::new_mock(), created)
            .await
            .expect_err("no read can be shown to be as new as the proof");
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
    }

    /// The keys are the whole identity only when the wait proved the create executed, at
    /// revision 0, with a balance and no key reported missing. Anything less is handed back, for
    /// the identity to be read whole.
    #[test]
    fn should_build_a_whole_identity_only_from_complete_created_keys_at_revision_0() {
        let (identity, complete) = created_keys(0);
        let built = CreatedIdentityKeys {
            keys: complete.clone(),
            executed: true,
        }
        .into_whole_identity()
        .expect("complete keys at revision 0 of a create that executed");
        assert_eq!(built.id(), identity.id());
        assert_eq!(built.public_keys(), identity.public_keys());
        assert_eq!(built.balance(), identity.balance());
        assert_eq!(built.revision(), 0);

        let mut missing_key = complete.clone();
        missing_key.not_found_public_keys = BTreeSet::from([9]);
        let mut no_balance = complete.clone();
        no_balance.balance = None;
        let mut updated = complete.clone();
        updated.revision = Some(1);
        let mut no_revision = complete.clone();
        no_revision.revision = None;
        for (keys, executed) in [
            (missing_key, true),
            (no_balance, true),
            (updated, true),
            (no_revision, true),
            (complete, false),
        ] {
            let incomplete = CreatedIdentityKeys { keys, executed };
            assert_eq!(
                incomplete.clone().into_whole_identity(),
                Err(incomplete),
                "keys that are not shown to be the whole identity must be handed back"
            );
        }
    }

    /// From protocol version 16 the proof of a create is the affected state: the strict wait of
    /// an identity put passes on the receipt that proves the create executed, and on nothing
    /// else.
    #[test]
    fn should_prove_a_created_identity_executed_only_through_its_receipt() {
        let wait = |receipt| {
            wait_with(
                created_result(Create::AssetLock, created_keys(0).1),
                StateTransitionProofGuarantee::AffectedState,
                receipt,
            )
        };

        wait(Some(0))
            .require_execution_proved()
            .expect("the receipt proves the create executed");
        for unproved in [None, Some(10_000)] {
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

#[cfg(all(test, feature = "mocks"))]
mod wait_result_tests {
    use super::*;
    use crate::sdk::put_test_support::{
        assert_answered_wait, assert_no_identity_before, expect_executed, no_identity_before,
        verify_receipts_of_test_quorum, CountingSigner, FixedAddressWitnesses, PutFixture,
        EXECUTED_AT,
    };
    use crate::SdkBuilder;
    use dpp::dashcore::Network;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::state_transition::proof_result::StateTransitionProofOutcome;
    use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
    use dpp::version::PlatformVersion;

    /// How the identity a create's proved keys stand for is made.
    #[derive(Clone, Copy, Debug)]
    enum Made {
        /// From the keys: they are at revision 0 and the receipt proves the create executed.
        FromKeys,
        /// Read whole: the keys are at revision 1, so an update may have added keys since.
        ReadWhole,
    }

    fn sdk() -> Sdk {
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        verify_receipts_of_test_quorum(&sdk);
        sdk
    }

    /// The identity a create registers, with its id as `id`.
    fn identity(id: Identifier) -> Identity {
        let (master, _) = IdentityPublicKey::random_addable_master_authentication_key(
            0,
            Some(31),
            PlatformVersion::latest(),
        )
        .expect("a master key");
        Identity::V0(IdentityV0 {
            id,
            public_keys: [(0, master)].into(),
            balance: 0,
            revision: 0,
        })
    }

    /// What the proof of `identity`'s create holds when the identity is made as `made`: the keys
    /// the create names, with a balance and a revision.
    fn created_keys(identity: &Identity, made: Made) -> PartialIdentity {
        PartialIdentity {
            id: identity.id(),
            loaded_public_keys: identity.public_keys().clone(),
            balance: Some(identity.balance()),
            revision: Some(match made {
                Made::FromKeys => 0,
                Made::ReadWhole => 1,
            }),
            not_found_public_keys: Default::default(),
        }
    }

    /// The identity a whole read of `identity` finds after an update: a key more, revision 1.
    fn updated(identity: &Identity) -> Identity {
        let mut whole = identity.clone();
        let (key, _) = IdentityPublicKey::random_addable_critical_level_authentication_key(
            1,
            Some(33),
            PlatformVersion::latest(),
        )
        .expect("another key");
        whole.add_public_key(key);
        whole.set_revision(1);
        whole
    }

    /// Answers `transition`'s wait with `result`, and with the state before its block, and when
    /// the identity is read whole, the read with `identity` updated.
    async fn answer(
        sdk: &mut Sdk,
        transition: &StateTransition,
        identity: &Identity,
        result: StateTransitionProofResult,
        made: Made,
    ) {
        expect_executed(
            sdk,
            transition,
            StateTransitionProofOutcome::affected_state(result),
            Some(no_identity_before(identity.id())),
        )
        .await;
        if matches!(made, Made::ReadWhole) {
            sdk.mock()
                .expect_fetch::<Identity, _>(identity.id(), Some(updated(identity)))
                .await
                .expect("the read is expected");
        }
    }

    /// The identity the plain method returns when it is made as `made`.
    fn expected(identity: &Identity, made: Made) -> Identity {
        match made {
            Made::FromKeys => {
                let mut built = identity.clone();
                built.set_revision(0);
                built
            }
            Made::ReadWhole => updated(identity),
        }
    }

    fn asset_lock() -> (AssetLockProof, PrivateKey) {
        let one_time_key =
            PrivateKey::from_byte_array(&[0x21; 32], Network::Testnet).expect("a private key");
        (
            instant_asset_lock_proof_fixture(Some(one_time_key.clone()), None),
            one_time_key,
        )
    }

    /// An SDK that answers the asset-lock create of `identity` as a node that executed it does.
    async fn answered_asset_lock_create(identity: &Identity, made: Made) -> Sdk {
        let mut sdk = sdk();
        let (proof, key) = asset_lock();
        let (transition, _) = identity_create_with_asset_lock_and_private_key(
            identity,
            &sdk,
            proof,
            &key,
            &CountingSigner::default(),
            PutFixture::settings(),
        )
        .await
        .expect("the create is signed");
        let result =
            StateTransitionProofResult::VerifiedCreatedIdentity(created_keys(identity, made));
        answer(&mut sdk, &transition, identity, result, made).await;
        sdk
    }

    /// The asset-lock create's twin returns the identity the plain method returns, built from
    /// the proved keys or read whole, beside the evidence of the create's own wait: its block,
    /// its receipt and the keys absent before it, whatever block the read was of.
    #[tokio::test]
    async fn should_return_the_identity_of_an_asset_lock_create_with_its_waits_evidence() {
        for made in [Made::FromKeys, Made::ReadWhole] {
            let identity = identity(Identifier::new([0x31; 32]));
            let (proof, key) = asset_lock();
            let waited = identity
                .put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
                    &answered_asset_lock_create(&identity, made).await,
                    proof,
                    &key,
                    &CountingSigner::default(),
                    PutFixture::settings(),
                )
                .await
                .unwrap_or_else(|error| panic!("{made:?}: {error:?}"));
            let (proof, key) = asset_lock();
            let plain = identity
                .put_to_platform_and_wait_for_response_with_private_key(
                    &answered_asset_lock_create(&identity, made).await,
                    proof,
                    &key,
                    &CountingSigner::default(),
                    PutFixture::settings(),
                )
                .await
                .unwrap_or_else(|error| panic!("{made:?}: {error:?}"));

            assert_eq!(waited.value, plain, "{made:?}");
            assert_eq!(waited.value, expected(&identity, made), "{made:?}");
            assert_eq!(waited.metadata.height, EXECUTED_AT, "{made:?}");
            assert_answered_wait(&waited, Some(no_identity_before(identity.id())));
            assert_no_identity_before(&waited, identity.id());
        }
    }

    fn input() -> PlatformAddress {
        PlatformAddress::P2pkh([0x41; 20])
    }

    fn inputs() -> BTreeMap<PlatformAddress, (AddressNonce, Credits)> {
        BTreeMap::from([(input(), (1, 10_000_000_000))])
    }

    /// The change output of a create that has one. From protocol version 16 a new output is a
    /// post-quantum address.
    fn change() -> (PlatformAddress, Credits) {
        (PlatformAddress::P2pqkh([0x42; 32]), 1_000_000_000)
    }

    /// The addresses the proof of a create with the change output `output` shows, with their
    /// nonces and balances: the input's and the change output's.
    fn proved_addresses(
        output: Option<(PlatformAddress, Credits)>,
    ) -> BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>> {
        let mut proved = BTreeMap::from([(input(), Some((1, 4_000_000_000)))]);
        proved.extend(output.map(|(address, credits)| (address, Some((0, credits)))));
        proved
    }

    /// An SDK that answers the address-funded create of `identity` with the change output
    /// `output` as a node that executed it does, with a proof that shows `proved`.
    async fn answered_address_funded_create(
        identity: &Identity,
        made: Made,
        output: Option<(PlatformAddress, Credits)>,
        proved: BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
    ) -> Sdk {
        let mut sdk = sdk();
        let transition = IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
            identity,
            inputs(),
            output,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            &CountingSigner::default(),
            &FixedAddressWitnesses,
            0,
            PlatformVersion::latest(),
        )
        .await
        .expect("the create is signed");
        let result = StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(
            created_keys(identity, made),
            proved,
        );
        answer(&mut sdk, &transition, identity, result, made).await;
        sdk
    }

    /// The address-funded create's twin returns the identity and the proved addresses the plain
    /// method returns, built from the proved keys or read whole, beside the evidence of the
    /// create's own wait; the height the plain method returns is that wait's block. The proved
    /// addresses are the input's and, when the create has a change output, that output's.
    #[tokio::test]
    async fn should_return_the_identity_of_an_address_funded_create_with_its_waits_evidence() {
        for (made, output) in [
            (Made::FromKeys, None),
            (Made::ReadWhole, None),
            (Made::FromKeys, Some(change())),
            (Made::ReadWhole, Some(change())),
        ] {
            let case = format!("{made:?}, change output {output:?}");
            let identity =
                identity(identity_id_from_input_addresses(&inputs()).expect("an identity id"));
            let proved = proved_addresses(output);
            let waited = identity
                .put_with_address_funding_with_wait_result(
                    &answered_address_funded_create(&identity, made, output, proved.clone()).await,
                    inputs(),
                    output,
                    &CountingSigner::default(),
                    &FixedAddressWitnesses,
                    PutFixture::settings(),
                )
                .await
                .unwrap_or_else(|error| panic!("{case}: {error:?}"));
            let (plain, plain_infos, height) = identity
                .put_with_address_funding(
                    &answered_address_funded_create(&identity, made, output, proved.clone()).await,
                    inputs(),
                    output,
                    &CountingSigner::default(),
                    &FixedAddressWitnesses,
                    PutFixture::settings(),
                )
                .await
                .unwrap_or_else(|error| panic!("{case}: {error:?}"));

            assert_eq!(waited.value.0, plain, "{case}");
            assert_eq!(waited.value.0, expected(&identity, made), "{case}");
            assert_eq!(waited.value.1, plain_infos, "{case}");
            let returned: BTreeMap<_, _> = plain_infos
                .iter()
                .map(|(address, info)| {
                    let funds = info.as_ref().map(|info| (info.nonce, info.balance));
                    (*address, funds)
                })
                .collect();
            assert_eq!(returned, proved, "{case}");
            assert_eq!(waited.metadata.height, height, "{case}");
            assert_answered_wait(&waited, Some(no_identity_before(identity.id())));
            assert_no_identity_before(&waited, identity.id());
        }
    }

    /// The proved addresses must be exactly those the create names: a proof without the change
    /// output's address, with an address the create does not name, or with another address in
    /// the change output's place, is refused.
    #[tokio::test]
    async fn should_refuse_a_create_whose_proof_shows_other_addresses_than_it_names() {
        const OTHER_NUMBER: &str = "proof returned different number of addresses";
        let elsewhere = (PlatformAddress::P2pqkh([0x43; 32]), change().1);
        for (case, output, proved, refusal) in [
            (
                "the change output is missing",
                Some(change()),
                proved_addresses(None),
                OTHER_NUMBER,
            ),
            (
                "an address the create does not name",
                None,
                proved_addresses(Some(change())),
                OTHER_NUMBER,
            ),
            (
                "another address in the change output's place",
                Some(change()),
                proved_addresses(Some(elsewhere)),
                "proof returned different addresses",
            ),
        ] {
            let identity =
                identity(identity_id_from_input_addresses(&inputs()).expect("an identity id"));
            let error = identity
                .put_with_address_funding(
                    &answered_address_funded_create(&identity, Made::FromKeys, output, proved)
                        .await,
                    inputs(),
                    output,
                    &CountingSigner::default(),
                    &FixedAddressWitnesses,
                    PutFixture::settings(),
                )
                .await
                .expect_err(case);
            assert!(
                matches!(&error, Error::InvalidProvedResponse(message) if message.contains(refusal)),
                "{case}: {error:?}"
            );
        }
    }
}
