//! A registration of an identity paid by an asset lock, sent as a pending operation: the composite
//! a host calls. What tells the registration's own outcome, and what writes it, is
//! [`super::identity_asset_lock`].

use std::time::Duration;

use dash_sdk::platform::transition::asset_lock_submission::as_state_transition_max_size_exceeded;
use dash_sdk::platform::transition::broadcast_request::checked_broadcast_request;
use dash_sdk::platform::transition::put_identity::{
    identity_from_created_keys, CreatedIdentityKeys,
};
use dash_sdk::Sdk;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValueGettersV0;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::state_transition::asset_lock_proof::validate_asset_lock_transaction_inputs::validate_asset_lock_transaction_inputs;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{KeyID, KeyType};
use dpp::native_bls::NativeBlsModule;
use dpp::prelude::{AssetLockProof, UserFeeIncrease};
use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::util::witness_signature::SignatureScheme;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::ExtendedPubKeySigner;

use super::identity_asset_lock::{holds_a_signed_key, signed_keys, signed_keys_unreadable};
use super::*;
use crate::broadcast_outcome::carries_consensus_rejection;
use crate::outbox::admission::Admission;
use crate::outbox::kind::{AssetLockIdentityCreate, OperationKind};
use crate::outbox::record::{
    IntentKey, LandedBy, OperationState, OperationSummary, PAID_FAILURE_CODE_NOT_KNOWN,
};
use crate::outbox::resolve::{OutcomeSource, Resolution, WaitProof};
use crate::outbox::store::OutboxStoreError;
use crate::outbox::Reservation;
use crate::wallet::asset_lock::fee_increase::unused_fee_increase;
use crate::wallet::asset_lock::unfinished::{NewLockPayment, OutpointRead, RegisteredIdentity};
use crate::wallet::asset_lock::AssetLockFunding;
use crate::wallet::identity::network::{
    refuse_keys_the_network_refuses_now, refuse_keys_without_a_master, unconfirmed,
    FundedRegistration, IdentityKeySeedResolver, RegisteredAtSlot, RegistrationFunding,
    SpendAnswer, WaitedResult,
};
use crate::wallet::pending_operations::store_error;
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep, Written};
use crate::WalletResult;

/// How many times one registration asks how far Platform's Core chain is, before it gives up on
/// a ChainLock proof Platform cannot check yet.
const CORE_HEIGHT_CHECKS: u32 = 8;

/// The time between two of [`CORE_HEIGHT_CHECKS`].
const CORE_HEIGHT_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// The intent key of a registration paid by an asset lock: one is in flight per wallet at a time,
/// whatever its lock and its slot.
fn identity_create_intent_key() -> IntentKey {
    IntentKey::new("identity-create")
}

/// What a registration is signed over, settled before its record is made.
struct RegistrationContent {
    proof: AssetLockProof,
    user_fee_increase: UserFeeIncrease,
    /// The protocol version it is built, sent and waited for at.
    version: &'static PlatformVersion,
}

impl PlatformWallet {
    /// Register a new identity on Platform, paid by an asset lock, at the wallet's identity slot
    /// `identity_index` with the keys `keys`, which are derived there.
    ///
    /// The lock is a new one, or a tracked one resumed
    /// ([`AssetLockFunding::FromExistingAssetLock`]). Once it is proved, the registration is a
    /// pending operation: its signed bytes are stored before they are first sent, the same bytes
    /// are what is sent again after a restart, and its record is closed only once proved reads show
    /// what became of it and the wallet's state holds that durably. While the record is open, every
    /// other registration from an asset lock is refused. Until the lock is proved there is no
    /// record: a call that ends before leaves the tracked lock, to be resumed.
    ///
    /// One call at a time is between its first look at the earlier registrations and its own
    /// record, whether it pays with a new lock, resumes one or takes an invitation back: of two,
    /// neither would see what the other is about to register, and both would pay. Another call is
    /// refused at once rather than kept waiting, as the first may wait for a ChainLock without a
    /// bound: with [`PlatformWalletError::UnfinishedAssetLocks`] when it would pay with a new lock
    /// beside the one the first pays with, and with [`PlatformWalletError::InvalidParameter`]
    /// otherwise. Nothing is built, relayed or signed for it. This orders the calls of one
    /// manager; two managers over one store do not see each other's.
    ///
    /// In this order:
    ///
    /// 1. Key 0 must be a MASTER authentication key: it signs the identity create.
    /// 2. Earlier registrations whose outcome is not known are settled. When one paid by the
    ///    resumed lock executed, its identity is returned, whatever the lock's row says and
    ///    whatever `keys` are, with nothing signed or sent. The lock is reported as used
    ///    ([`PlatformWalletError::AssetLockAlreadyConsumed`]) when another installation of the
    ///    wallet registered the identity with other keys, as nothing here shows its slot: a
    ///    discovery scan finds it. A registration still open refuses the call
    ///    ([`PlatformWalletError::PendingOperationInProgress`]), and one paid by another lock that
    ///    turns out to have executed refuses it once
    ///    ([`PlatformWalletError::EarlierOperationExecuted`]). An open operation this build cannot
    ///    read refuses the call too, until the user gives up on it, when it is a registration or
    ///    its kind is not known: a later build may have recorded a registration this one cannot
    ///    tell from another operation.
    /// 3. A resumed lock must be one this registration can use. It is refused, with nothing
    ///    relayed or signed, at another slot than the one it was built for
    ///    ([`PlatformWalletError::AssetLockRegistrationSlotMismatch`]). An invitation lock taken
    ///    back with `consume_invitation_voucher` registers at any slot, and a lock rebuilt from
    ///    the chain, whose slot is not known, at any slot neither the wallet nor Platform has an
    ///    identity at. The lock is then reconciled with what Platform proves about it: an identity
    ///    it had registered is taken into the wallet and returned, a lock used up otherwise is
    ///    [`PlatformWalletError::AssetLockAlreadyConsumed`], and one proved used whose identity
    ///    could not be read is [`PlatformWalletError::IdentityLookupFailed`], with the lock held.
    ///    A read that fails, or that the network does not serve, changes nothing. Last, every key
    ///    must be the one the wallet derives at `identity_index` for its key id and type
    ///    ([`PlatformWalletError::IdentityKeysNotDerivedAtSlot`]), so a resume is refused without
    ///    `key_seed`. A new lock, and an invitation taken back, are refused at a slot where a
    ///    registration sent from another lock may still register
    ///    ([`PlatformWalletError::InvalidParameter`]): both would register the same keys. So is an
    ///    invitation taken back at a slot that has an identity, or that a registration lock is for:
    ///    that lock has no other slot to register at.
    /// 4. The keys are checked at the protocol version the network proves now and at the SDK's. A
    ///    new lock, and a resumed one that has no proof yet and would be relayed, must hold what
    ///    registering these keys is estimated to take
    ///    ([`PlatformWalletError::IdentityFundingBelowMinimum`]).
    /// 5. A new lock is refused while any registration lock of this wallet is unfinished, whatever
    ///    its slot ([`PlatformWalletError::UnfinishedAssetLocks`]): the earlier registration may
    ///    still execute, and then both pay. Platform is asked about those locks first, and
    ///    `key_seed` is read for each it proves used, to take the identity it registered into the
    ///    wallet. The locks are looked at once more where the new one is built. A new lock is paid
    ///    only when Platform proves that none of `keys` is registered: one that is refuses the call
    ///    with [`PlatformWalletError::InvalidParameter`], and one Platform gives no answer for
    ///    refuses it as well. So does a slot the wallet has an identity at.
    /// 6. For a new lock `key_seed` is read when a key needs the wallet's seed to be known as its
    ///    own (`ML_DSA_65` among them), and only then. A seed that cannot be read, or is another
    ///    wallet's, stops nothing: such a key is stored without a derivation breadcrumb, and signs
    ///    from the copy the host stored until a load by index or a discovery scan checks it. A
    ///    secp256k1-family key needs no check.
    /// 7. The lock is built or resumed, and its proof awaited: InstantSend for 300 seconds, then a
    ///    ChainLock without a bound, since a broadcast lock is pending and never failed.
    /// 8. The keys are checked again, as the wait may have taken the network across an upgrade, and
    ///    what is signed is settled: a ChainLock proof when the InstantSend one costs more to
    ///    archive than the lock can pay for, does not fit in a state transition, or was in a
    ///    registration the user gave up on; a wait, up to 210 seconds, until Platform knows the
    ///    Core height of a ChainLock proof; and a user fee increase that differs from every earlier
    ///    attempt on the lock, starting at the one in `settings`.
    /// 9. The operation is recorded, signed, sent and waited for, and its outcome is read from
    ///    proved state.
    ///
    /// The same `asset_lock_signer` signs whichever proof is used: no private key is held here.
    ///
    /// # Errors
    ///
    /// Besides those above:
    ///
    /// - [`PlatformWalletError::PendingOperationStore`]: the record could not be written, so
    ///   nothing was sent.
    /// - An error that ends the call after the lock was built or resumed and before anything was
    ///   sent, a refused signature included, names the lock as held
    ///   ([`PaymentDelivery::LockHeld`]): resume it, never fund a new one. So does a registration
    ///   that failed in a block, which the lock was charged for.
    /// - An unconfirmed result ([`dash_sdk::Error::StateTransitionResultUnconfirmed`]): the
    ///   registration was sent and no proof shows its outcome yet. Its record stays open and the
    ///   wallet keeps looking; the host hears of it when it is resolved.
    /// - A refusal by the first node the transition reached is returned as it is. It is not proved,
    ///   so the record stays open until proved reads settle it or the user gives up on it. A refusal
    ///   the result wait reports is an unconfirmed result.
    ///
    /// Deleting the wallet deletes the record with it. A registration already sent is then an
    /// unconfirmed result that nothing looks into any more: restoring the wallet finds the identity.
    ///
    /// # The slot's hold
    ///
    /// A call that leaves nothing at `identity_index` ends the hold a provisioning keeps on it
    /// ([`IdentityWallet::provision_new_identity_keys`]), so the slot can be provisioned again: a
    /// failure with nothing sent, an identity returned from another slot, an invitation taken back
    /// that is refused or whose lock turns out to be used.
    ///
    /// # The evidence
    ///
    /// The identity comes with what the wait for the identity create established
    /// ([`WriteStep::IdentityCreate`]), or with the reason there is none. An earlier attempt had
    /// registered it with the lock this call resumes, so this call sent nothing
    /// ([`AbsentWait::EarlierResultAdopted`]): only a call that resumes an existing lock can
    /// adopt, one that pays with a new lock never does. Or this
    /// call's wait returned no verified result, and proved reads made afterwards showed the
    /// registration: a proved block that holds this call's own transition
    /// ([`AbsentWait::ProvedByLaterRead`]), or only its effect, an identity at the lock's id that
    /// holds a key this call signed ([`AbsentWait::EffectProvedByLaterRead`]). The second does not
    /// tell this call's registration from another one the same lock paid for.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_identity_with_funding<S, AS>(
        &self,
        funding: AssetLockFunding,
        identity_index: u32,
        keys: BTreeMap<KeyID, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Identity>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.register_identity_with_funding_and_slot(
            funding,
            identity_index,
            keys,
            identity_signer,
            asset_lock_signer,
            key_seed,
            settings,
        )
        .await
        .map(|registered| registered.map(|registered| registered.identity))
    }

    /// [`Self::register_identity_with_funding`], returning the slot of the identity too: a resume
    /// can return one an earlier attempt registered, which the wallet holds at another slot than
    /// `identity_index` when its lock was rebuilt from the chain.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_identity_with_funding_and_slot<S, AS>(
        &self,
        funding: AssetLockFunding,
        identity_index: u32,
        keys: BTreeMap<KeyID, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<RegisteredAtSlot>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.register_identity_with_funding_from(
            self.sdk(),
            funding,
            identity_index,
            keys,
            identity_signer,
            asset_lock_signer,
            key_seed,
            settings,
        )
        .await
    }

    /// [`Self::register_identity_with_funding_and_slot`], with the lookups of an operation's
    /// outcome coming from `source`: a seam, so that a test can script them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn register_identity_with_funding_from<S, AS>(
        &self,
        source: &impl OutcomeSource,
        funding: AssetLockFunding,
        identity_index: u32,
        keys: BTreeMap<KeyID, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<RegisteredAtSlot>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        let registered = async {
            refuse_keys_without_a_master(&keys)
                .map_err(|error| funding.refused_before_funding(error))?;
            // Nothing is awaited before this: a registration that ends during a wait made earlier
            // would be neither open nor overlapped. Held until this one is recorded.
            let admitted = self
                .outbox()
                .try_admit(self.wallet_id(), identity_create_intent_key());
            if !self.core().is_current_generation().await {
                return Err(self.removed());
            }
            let admission = self
                .admission_or_refusal(admitted, &funding, key_seed)
                .await?;
            if let Some(registered) = self
                .settle_earlier_registrations(source, &admission, funding.resumed_lock())
                .await?
            {
                return Ok(adopted(registered));
            }
            let user_fee_increase = settings
                .and_then(|settings| settings.user_fee_increase)
                .unwrap_or_default();
            let funded = match Box::pin(self.identity().fund_registration(
                funding,
                identity_index,
                &keys,
                asset_lock_signer,
                key_seed,
                user_fee_increase,
            ))
            .await?
            {
                RegistrationFunding::Funded(funded) => funded,
                RegistrationFunding::Registered(registered) => return Ok(adopted(registered)),
            };
            self.outbox().reached(Stage::LockProved);
            // From here on the lock is paid for: a failure never reads as if nothing was.
            let out_point = funded.out_point;
            let submission = Box::pin(self.submit_registration(
                source,
                admission,
                funded,
                identity_index,
                keys,
                identity_signer,
                asset_lock_signer,
                user_fee_increase,
                settings,
            ));
            self.asset_locks()
                .with_funded_lock(Some(out_point), submission)
                .await
        }
        .await;
        self.identity()
            .settle_registration_slot(identity_index, &registered)
            .await;
        registered
    }

    fn removed(&self) -> PlatformWalletError {
        PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id()))
    }

    /// The admission of a registration paid as `funding` says, or its refusal when `admitted` says
    /// that another one of this wallet has not recorded its own yet, whatever its lock and its slot
    /// ([`Self::register_identity_with_funding`]).
    async fn admission_or_refusal(
        &self,
        admitted: Result<Option<Admission>, OutboxStoreError>,
        funding: &AssetLockFunding,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> WalletResult<Admission> {
        if matches!(admitted, Ok(None)) && funding.resumed_lock().is_none() {
            // Names the lock the other call pays with, once it has built one.
            Box::pin(
                self.identity()
                    .refuse_beside_an_unfinished_lock(NewLockPayment::Registration, key_seed),
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        }
        let refusal = match admitted {
            Ok(Some(admission)) => return Ok(admission),
            Ok(None) => PlatformWalletError::InvalidParameter(
                "another registration of this wallet is being prepared and is not sent yet; \
                 nothing was sent for this one. Try again once that one was sent or has ended"
                    .to_string(),
            ),
            Err(error) => store_error(error),
        };
        Err(match funding.resumed_lock() {
            // Paid for before this call, so while it can be resumed it is named.
            Some(out_point) => self.asset_locks().resume_error(refusal, &out_point).await,
            None => refusal.before_dispatch(),
        })
    }

    /// Settle the registrations this wallet sent before, and return the identity when one that the
    /// lock at `resumed` paid for executed.
    ///
    /// Before anything else is asked of that lock: its row is marked used once the outcome is
    /// applied, and it can read as a lock of another slot once another identity takes slot 0.
    async fn settle_earlier_registrations(
        &self,
        source: &impl OutcomeSource,
        admission: &Admission,
        resumed: Option<OutPoint>,
    ) -> WalletResult<Option<RegisteredAtSlot>> {
        let Some(out_point) = resumed else {
            self.settle_other_registrations(source, admission, &[])
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            return Ok(None);
        };
        let settled = async {
            if let Some(landed) = self.settle_operations_of_lock(source, &out_point).await? {
                let create = landed
                    .kind
                    .asset_lock_identity_create()
                    .ok_or(PlatformWalletError::AssetLockAlreadyConsumed(out_point))?;
                let signed = || {
                    let record = self.outbox().store().get(landed.id).map_err(store_error)?;
                    record
                        .and_then(|record| signed_keys(create, &record))
                        .ok_or_else(signed_keys_unreadable)
                };
                return self
                    .landed_registration(create, signed, landed.height, None)
                    .await
                    .map(Some);
            }
            let gates = [Gate::AssetLockOutPoint(out_point)];
            self.settle_other_registrations(source, admission, &gates)
                .await?;
            Ok(None)
        }
        .await;
        match settled {
            Ok(registered) => Ok(registered),
            // The lock was paid for before this call, so while it can be resumed it is named.
            Err(error) => Err(self.asset_locks().resume_error(error, &out_point).await),
        }
    }

    /// Settle every open registration of this wallet and every open operation that holds one of
    /// `gates` ([`Self::settle_operations_before`]), and refuse the call while one stays open,
    /// before anything is built or paid for it.
    ///
    /// One this build cannot read is not among those that can be settled, and still holds the
    /// wallet's one place for a registration. The store does not tell the intent it holds, so one
    /// of an unknown kind is taken for a registration.
    async fn settle_other_registrations(
        &self,
        source: &impl OutcomeSource,
        admission: &Admission,
        gates: &[Gate],
    ) -> WalletResult<()> {
        let is_unreadable_registration = |operation: &OperationSummary| {
            operation.open
                && !operation.readable
                && operation
                    .kind
                    .as_ref()
                    .is_none_or(|kind| kind.asset_lock_identity_create().is_some())
        };
        let recorded = self
            .outbox()
            .summaries(self.wallet_id())
            .map_err(store_error)?;
        if let Some(unreadable) = recorded.into_iter().find(is_unreadable_registration) {
            return Err(PlatformWalletError::PendingOperationInProgress {
                operation: unreadable.id.to_string(),
            });
        }
        self.settle_operations_before(source, admission, gates)
            .await
    }

    /// Sign the registration that the lock of `funded` pays for, send it as a pending operation,
    /// and tell its outcome.
    #[allow(clippy::too_many_arguments)]
    async fn submit_registration<S, AS>(
        &self,
        source: &impl OutcomeSource,
        admission: Admission,
        funded: FundedRegistration,
        identity_index: u32,
        keys: BTreeMap<KeyID, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        user_fee_increase: UserFeeIncrease,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<RegisteredAtSlot>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        let FundedRegistration {
            out_point,
            proof,
            path,
            origin,
            seed_verified,
        } = funded;
        // Nothing is signed yet, so whatever ends the call here leaves the lock to be resumed.
        let content = self
            .settle_registration_content(&out_point, proof, &keys, user_fee_increase)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let signed = IdentityPublicKeyInCreation::from_enabled_keys(keys.values())
            .map_err(|error| PlatformWalletError::from(dash_sdk::Error::Protocol(error)))
            .map_err(PlatformWalletError::before_dispatch)?;
        let create = AssetLockIdentityCreate {
            out_point,
            // The slot the keys were checked at. The lock's row may not know it.
            identity_index,
            origin,
            seed_verified,
        };
        let reservation = self.reserve_registration(admission, create.clone()).await?;
        self.outbox().reached(Stage::Reserved);
        // Nothing reached the network yet: a failure to sign, the user declining included, is a
        // refusal before dispatch, and the reservation withdraws the record as it drops.
        let raw = sign_registration(&content, keys, &path, identity_signer, asset_lock_signer)
            .await
            .map_err(|error| PlatformWalletError::Sdk(error).before_dispatch())?;
        if !self.core().is_current_generation().await {
            return Err(self.removed());
        }
        let (operation, answer) = self
            .send_recorded_and_wait(
                reservation,
                &raw,
                settings,
                "registration",
                PlatformWalletError::Sdk,
                content.version,
            )
            .await?;
        if let SpendAnswer::RefusedOnArrival(refusal) | SpendAnswer::Waited(Err(refusal)) = &answer
        {
            // A resume takes the stored proof as it is, so one Platform refused must not stay.
            self.asset_locks()
                .invalidate_rejected_chain_proof(&out_point, &content.proof, refusal)
                .await;
        }

        // The same proved reads a restart resolves the record from.
        let wait_proof = match &answer {
            SpendAnswer::Waited(Ok(waited)) => Some(WaitProof {
                result: &waited.result,
                metadata: &waited.wait.metadata,
                receipt: waited.wait.receipt,
            }),
            SpendAnswer::Waited(Err(_)) | SpendAnswer::RefusedOnArrival(_) => None,
        };
        match self
            .outbox()
            .resolve(source, self, operation, wait_proof)
            .await
        {
            // Proved executed. One the wallet's state does not hold yet is executed all the same:
            // its record stays open and stores the identity later.
            Ok(
                Resolution::Closed(OperationState::Landed { height, by })
                | Resolution::NotApplied {
                    outcome: OperationState::Landed { height, by },
                    ..
                },
            ) => {
                let (proved, evidence) = proved_by_the_wait(self.sdk(), answer, by).await;
                let value = self
                    .landed_registration(&create, || Ok(signed), height, proved)
                    .await?;
                return Ok(Written { value, evidence });
            }
            Ok(
                Resolution::Closed(OperationState::FailedPaid { height, code })
                | Resolution::NotApplied {
                    outcome: OperationState::FailedPaid { height, code },
                    ..
                },
            ) => return Err(paid_failure(&out_point, height, code, answer.into_error())),
            Ok(
                Resolution::Closed(OperationState::CannotLand { .. })
                | Resolution::NotApplied {
                    outcome: OperationState::CannotLand { .. },
                    ..
                },
            ) => return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point)),
            Ok(
                still_open @ (Resolution::Closed(
                    OperationState::Recorded
                    | OperationState::Dispatched
                    | OperationState::AttemptFailedPaid { .. }
                    | OperationState::Unattributed { .. }
                    | OperationState::Abandoned,
                )
                | Resolution::StillPossible
                | Resolution::AttemptFailedPaid { .. }
                | Resolution::NotYetAttributed { .. }
                | Resolution::NotApplied { .. }),
            ) => {
                tracing::debug!(%operation, ?still_open,
                    "a registration's outcome is not proved and stored yet");
            }
            Err(error) => {
                tracing::warn!(%operation, %error, "a registration could not be resolved yet");
            }
        }
        Err(outcome_not_known(answer))
    }

    /// Settle what the registration of `keys`, paid by the lock of `proof`, is signed over, so that
    /// a node takes it as it is: a record allows one attempt, and what a node refuses holds the
    /// lock until proved reads or the user give up on it.
    ///
    /// May wait for a ChainLock of the lock's transaction, and for Platform to know its height.
    async fn settle_registration_content(
        &self,
        out_point: &OutPoint,
        proof: AssetLockProof,
        keys: &BTreeMap<KeyID, IdentityPublicKey>,
        lowest_fee_increase: UserFeeIncrease,
    ) -> WalletResult<RegistrationContent> {
        // Again before signing, at the version the network proves now: waiting for the lock's
        // proof may have taken it across an upgrade. A refusal here, the version not being
        // provable included, leaves the lock held for a resume.
        let network = refuse_keys_the_network_refuses_now(self.sdk(), keys.values()).await?;
        let network_version = PlatformVersion::get(network).map_err(|_| {
            PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported: PlatformVersion::latest().protocol_version,
            }
        })?;
        let version = self.sdk().version();
        let before = self.signed_over_lock(out_point)?;
        let lowest_fee_increase = match before.highest_fee_increase {
            Some(signed) => signed
                .checked_add(1)
                .ok_or_else(|| no_fee_increase_left(out_point))?
                .max(lowest_fee_increase),
            None => lowest_fee_increase,
        };

        let mut lock = self.asset_locks().read_outpoint(out_point).await;
        let rest = match &lock {
            OutpointRead::Proved {
                state: StoredAssetLockInfo::PartiallyConsumed(value),
                ..
            } => Some(value.remaining_credit_value()),
            OutpointRead::Proved {
                state: StoredAssetLockInfo::NotPresent | StoredAssetLockInfo::FullyConsumed,
                ..
            }
            | OutpointRead::Failed
            | OutpointRead::NotServed => None,
        };
        let is_instant = matches!(proof, AssetLockProof::Instant(_));
        let mut proof = self
            .identity()
            .registration_proof(
                proof,
                rest,
                keys.values(),
                lowest_fee_increase,
                network_version,
            )
            .await?;
        // A node refuses an InstantSend proof for good once the quorum that signed it is gone, and
        // the lock's row still holds it when the user gives up on what was signed over it.
        let may_be_outdated =
            before.gave_up_on_an_instant_send_proof && matches!(proof, AssetLockProof::Instant(_));
        if may_be_outdated || !fits_in_a_transition(&proof, keys, lowest_fee_increase, version)? {
            proof = self
                .asset_locks()
                .upgrade_to_persisted_chain_lock_proof(out_point, None)
                .await?;
        }
        if is_instant && matches!(proof, AssetLockProof::Chain(_)) {
            // Waiting for the ChainLock can take long enough to outdate the first read.
            lock = self.read_lock_again(out_point, lock).await;
        }
        let lock = self
            .wait_for_platform_to_know(&proof, out_point, lock)
            .await?;

        let user_fee_increase = match lock {
            OutpointRead::Proved {
                state: StoredAssetLockInfo::FullyConsumed,
                ..
            } => return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point)),
            OutpointRead::Proved {
                state: StoredAssetLockInfo::PartiallyConsumed(value),
                ..
            } => unused_fee_increase(
                unsigned_registration(proof.clone(), keys, lowest_fee_increase)
                    .map_err(dash_sdk::Error::Protocol)?
                    .into(),
                &value,
                lowest_fee_increase,
            )
            .map_err(dash_sdk::Error::Protocol)?
            .ok_or_else(|| no_fee_increase_left(out_point))?,
            OutpointRead::Proved {
                state: StoredAssetLockInfo::NotPresent,
                ..
            }
            | OutpointRead::Failed
            | OutpointRead::NotServed => lowest_fee_increase,
        };
        Ok(RegistrationContent {
            proof,
            user_fee_increase,
            version,
        })
    }

    /// Wait until Platform knows the Core height of `proof`, when it is a ChainLock proof: a node
    /// behind it refuses the transition. `lock` is the last read of the lock at `out_point`; the
    /// newest one is returned.
    ///
    /// Only a proved height shows that Platform is behind. When there is none to begin with, the
    /// read having failed or not being served, nothing is waited for.
    async fn wait_for_platform_to_know(
        &self,
        proof: &AssetLockProof,
        out_point: &OutPoint,
        mut lock: OutpointRead,
    ) -> WalletResult<OutpointRead> {
        let AssetLockProof::Chain(proof) = proof else {
            return Ok(lock);
        };
        let needed = proof.core_chain_locked_height;
        let mut checks_left = CORE_HEIGHT_CHECKS;
        loop {
            let known = match &lock {
                OutpointRead::Proved {
                    core_chain_locked_height,
                    ..
                } => *core_chain_locked_height,
                OutpointRead::Failed | OutpointRead::NotServed => return Ok(lock),
            };
            if known >= needed {
                return Ok(lock);
            }
            checks_left -= 1;
            if checks_left == 0 {
                return Err(PlatformWalletError::AssetLockProofWait(format!(
                    "Platform knows Core up to height {known}, and the ChainLock proof of asset \
                     lock {out_point} needs height {needed}; nothing was signed or sent. Resume \
                     the lock once Platform has caught up"
                ))
                .before_dispatch());
            }
            tracing::info!(outpoint = %out_point, known, needed,
                "Platform does not know the Core height of a registration's ChainLock proof yet; \
                 waiting");
            tokio::time::sleep(CORE_HEIGHT_CHECK_INTERVAL).await;
            lock = self.read_lock_again(out_point, lock).await;
        }
    }

    /// Platform's record of the lock at `out_point`, read again after it gave `last`. A read that
    /// fails, or is answered from an older block, takes nothing back of what `last` proved: how far
    /// Platform's Core chain is, and which registrations the lock was charged for.
    async fn read_lock_again(&self, out_point: &OutPoint, last: OutpointRead) -> OutpointRead {
        let proved_at = |read: &OutpointRead| match read {
            OutpointRead::Proved { height, .. } => Some(*height),
            OutpointRead::Failed | OutpointRead::NotServed => None,
        };
        let read = self.asset_locks().read_outpoint(out_point).await;
        // A read that proved nothing comes before every height.
        if proved_at(&read) < proved_at(&last) {
            last
        } else {
            read
        }
    }

    /// Record the registration `create` as a pending operation, which holds its lock. The next
    /// registration is admitted from then on, and finds this one's record.
    ///
    /// The lifecycle gate is held across the liveness check and the insert, and released before
    /// the signers are asked: a removal purges the wallet's records under its teardown gate, and a
    /// record inserted after that purge would hold the registrations of a wallet re-created under
    /// the same id.
    async fn reserve_registration(
        &self,
        admission: Admission,
        create: AssetLockIdentityCreate,
    ) -> WalletResult<Reservation> {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(self.removed());
        }
        let gates = vec![Gate::AssetLockOutPoint(create.out_point)];
        Ok(self.outbox().reserve_admitted(
            admission,
            OperationKind::IdentityCreateFromAssetLock(create),
            gates,
        )?)
    }

    /// The identity the registration `create`, which executed by `height`, created, and its slot:
    /// as the wallet holds it, or else as `proved`, the wait's own proof, or a read made now shows
    /// it. `proved` is returned for one the wallet holds too when its revision is higher: another
    /// installation of the wallet can have updated the identity since the wallet stored it.
    ///
    /// The wallet may not hold it: its state is not written yet, the slot has another identity, or
    /// the wallet was deleted meanwhile. It exists all the same, so it is returned.
    ///
    /// One that holds none of the keys `signed` for the registration was created by another
    /// installation of this wallet, perhaps at another slot: a discovery scan finds which. Nothing
    /// shows that the slot is its own, so it is not returned, and the lock is reported as used
    /// ([`PlatformWalletError::AssetLockAlreadyConsumed`]).
    ///
    /// `signed` is asked only for an identity the wallet does not hold: a stored record this build
    /// cannot read hides nothing the wallet has. Its error is returned, and never taken for an
    /// identity of another installation.
    async fn landed_registration(
        &self,
        create: &AssetLockIdentityCreate,
        signed: impl FnOnce() -> WalletResult<Vec<IdentityPublicKeyInCreation>>,
        height: u64,
        proved: Option<Identity>,
    ) -> WalletResult<RegisteredAtSlot> {
        let identity_id = create.identity_id();
        let proved = proved.filter(|identity| identity.id() == identity_id);
        let held = self.core().read_info().await.ok().and_then(|info| {
            let held = info
                .identity_manager
                .wallet_identity(&self.wallet_id(), &identity_id)?;
            Some(RegisteredAtSlot {
                identity: held.identity.clone(),
                identity_index: held.identity_index?,
            })
        });
        if let Some(held) = held {
            let newer = proved.filter(|proved| proved.revision() > held.identity.revision());
            return Ok(RegisteredAtSlot {
                identity: newer.unwrap_or(held.identity),
                identity_index: held.identity_index,
            });
        }
        let signed = signed()?;
        let read = match proved {
            Some(identity) => Ok(identity),
            None => match self
                .identity()
                .registered_identity(&create.out_point, height)
                .await
            {
                RegisteredIdentity::Found(identity, _) => Ok(identity),
                RegisteredIdentity::Absent => Err(dash_sdk::Error::Generic(format!(
                    "the identity is proved absent, though its registration executed by height \
                     {height}"
                ))),
                RegisteredIdentity::Unknown(error) => Err(error),
            },
        };
        let identity = read.map_err(|source| PlatformWalletError::IdentityLookupFailed {
            identity_id,
            source,
        })?;
        tracing::warn!(outpoint = %create.out_point, %identity_id, slot = create.identity_index,
            "an asset lock registered an identity that the wallet does not hold");
        if !holds_a_signed_key(&identity, &signed) {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(
                create.out_point,
            ));
        }
        Ok(RegisteredAtSlot {
            identity,
            identity_index: create.identity_index,
        })
    }
}

/// `registered`, which an earlier attempt registered: this call sent nothing and waited for
/// nothing.
fn adopted(registered: RegisteredAtSlot) -> Written<RegisteredAtSlot> {
    Written {
        value: registered,
        evidence: WriteEvidence::absent(
            WriteStep::IdentityCreate,
            AbsentWait::EarlierResultAdopted,
        ),
    }
}

/// What `answer` tells of a registration this call sent and that is proved executed: the evidence of
/// it, and the identity it created when the proof of the wait holds the whole of it. No other read
/// has to succeed for that identity.
///
/// Where the wait returned no verified result, the evidence names why there is none by what
/// showed the registration executed, `by`, as its record keeps it
/// ([`AbsentWait::of_sent_and_landed`]): a proved block that holds the registration itself, or
/// only its effect, an identity at the lock's id that holds a signed key, which another
/// registration paid by the same lock would leave as well.
async fn proved_by_the_wait(
    sdk: &Sdk,
    answer: SpendAnswer,
    by: LandedBy,
) -> (Option<Identity>, WriteEvidence) {
    let step = WriteStep::IdentityCreate;
    let SpendAnswer::Waited(Ok(WaitedResult { result, wait })) = answer else {
        let evidence = WriteEvidence::absent(step, AbsentWait::of_sent_and_landed(by));
        return (None, evidence);
    };
    let wait = wait.map(|()| result);
    let created = wait
        .created_identity_keys()
        .filter(CreatedIdentityKeys::is_execution_proved);
    let mut identity = match created {
        Some(created) => identity_from_created_keys(sdk, created).await.ok(),
        None => None,
    };
    let wait = wait.map(|result| {
        // Before protocol version 16.
        if let StateTransitionProofResult::VerifiedIdentity(whole) = result {
            identity = Some(whole);
        }
    });
    (identity, WriteEvidence::waited(step, wait))
}

/// The error of a registration that was answered with `answer` and that no proof tells the outcome
/// of.
fn outcome_not_known(answer: SpendAnswer) -> PlatformWalletError {
    match answer {
        SpendAnswer::Waited(Ok(_)) => unconfirmed(dash_sdk::Error::Generic(
            "the node answered the registration's result, and no proof shows yet that it executed"
                .to_string(),
        )),
        // The node's word is no proof, so the record keeps its hold on the lock.
        SpendAnswer::RefusedOnArrival(refusal) => PlatformWalletError::Sdk(refusal),
        // A refusal the wait reported too: another node may hold the registration.
        SpendAnswer::Waited(Err(error)) => unconfirmed(error),
    }
}

/// The registration of `keys` paid by the lock of `proof`, unsigned.
fn unsigned_registration(
    proof: AssetLockProof,
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    user_fee_increase: UserFeeIncrease,
) -> Result<IdentityCreateTransitionV0, ProtocolError> {
    Ok(IdentityCreateTransitionV0 {
        public_keys: IdentityPublicKeyInCreation::from_enabled_keys(keys.values())?,
        identity_id: proof.create_identifier()?,
        asset_lock_proof: proof,
        user_fee_increase,
        signature: Default::default(),
    })
}

/// Whether nodes take the registration of `keys` with `proof` for its size. An InstantSend proof
/// carries the whole lock transaction, so one with many inputs may not fit; a ChainLock proof only
/// names it.
///
/// Measured before anything is signed, with blank signatures of the lengths the real ones have.
fn fits_in_a_transition(
    proof: &AssetLockProof,
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    user_fee_increase: UserFeeIncrease,
    version: &PlatformVersion,
) -> WalletResult<bool> {
    let AssetLockProof::Instant(instant) = proof else {
        return Ok(true);
    };
    if !validate_asset_lock_transaction_inputs(instant.transaction(), version).is_valid() {
        return Ok(false);
    }
    let blank = |key_type: KeyType| {
        let length =
            SignatureScheme::for_key_type(key_type).map_or(0, |scheme| scheme.signature_len());
        vec![0; length].into()
    };
    let mut registration = unsigned_registration(proof.clone(), keys, user_fee_increase)
        .map_err(dash_sdk::Error::Protocol)?;
    for (signed, key) in registration.public_keys.iter_mut().zip(keys.values()) {
        if key.key_type().is_unique_key_type() {
            signed.set_signature(blank(key.key_type()));
        }
    }
    // The key of an asset lock is a secp256k1 one.
    registration.signature = blank(KeyType::ECDSA_HASH160);
    match checked_broadcast_request(&registration.into(), version) {
        Ok(_) => Ok(true),
        Err(error) if as_state_transition_max_size_exceeded(&error).is_some() => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Build and sign the registration of `keys` over `content`: each key signs for itself through
/// `identity_signer`, and the key of the lock, at `path`, through `asset_lock_signer`.
async fn sign_registration<S, AS>(
    content: &RegistrationContent,
    keys: BTreeMap<KeyID, IdentityPublicKey>,
    path: &DerivationPath,
    identity_signer: &S,
    asset_lock_signer: &AS,
) -> Result<RawStateTransition, dash_sdk::Error>
where
    S: Signer<IdentityPublicKey> + Send + Sync,
    AS: ExtendedPubKeySigner + Send + Sync,
{
    // Only the keys are read: Platform makes the id from the lock, and the balance from its value.
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::default(),
        public_keys: keys,
        balance: 0,
        revision: 0,
    });
    let signed = IdentityCreateTransition::try_from_identity_with_signers(
        &identity,
        content.proof.clone(),
        path,
        identity_signer,
        asset_lock_signer,
        &NativeBlsModule,
        content.user_fee_increase,
        content.version,
    )
    .await?;
    let request = checked_broadcast_request(&signed, content.version)?;
    Ok(RawStateTransition {
        transaction: request.state_transition,
        witness: (!request.witness.is_empty()).then_some(request.witness),
    })
}

/// The error of a registration proved to have failed in the block at `height`, which its lock was
/// charged for. The lock keeps the rest of its value and is named as held, to be resumed.
///
/// A consensus refusal a node answered, on arrival or to the result wait, names the reason, and is
/// kept, so that a host still gets its typed error. The SDK marks one the wait reported as
/// unconfirmed, which the proof settles. `code` is [`PAID_FAILURE_CODE_NOT_KNOWN`] when the failure
/// is proved by the lock alone, which does not say why.
fn paid_failure(
    out_point: &OutPoint,
    height: u64,
    code: u32,
    answered: Option<dash_sdk::Error>,
) -> PlatformWalletError {
    let answered = answered.map(|error| match error {
        dash_sdk::Error::StateTransitionResultUnconfirmed(reported) => *reported,
        error => error,
    });
    let source = match answered {
        Some(refusal) if carries_consensus_rejection(&refusal) => refusal,
        Some(_) | None => {
            let code = match code {
                PAID_FAILURE_CODE_NOT_KNOWN => "an unknown error code".to_string(),
                code => format!("error code {code}"),
            };
            dash_sdk::Error::Generic(format!(
                "the registration was included in block {height} with {code}; its fee was taken \
                 from asset lock {out_point} and no identity was registered"
            ))
        }
    };
    PlatformWalletError::PaymentAlreadyDispatched {
        held_lock: Some(*out_point),
        source: Box::new(PlatformWalletError::Sdk(source)),
    }
}

/// Every user fee increase was tried on the lock, so nothing new can be signed over it.
fn no_fee_increase_left(out_point: &OutPoint) -> PlatformWalletError {
    PlatformWalletError::AssetLockTransaction(format!(
        "no user fee increase is left that asset lock {out_point} was not already signed over with"
    ))
}

#[cfg(test)]
mod tests;
