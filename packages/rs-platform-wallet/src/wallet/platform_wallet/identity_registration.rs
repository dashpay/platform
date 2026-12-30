//! The registration of an identity paid by an asset lock: the call a host makes. It is on the whole
//! wallet, which reaches the pending operations too.

use dash_sdk::platform::transition::put_identity::PutIdentityWithWaitResult;
use dpp::identity::v0::IdentityV0;
use dpp::identity::KeyID;
use dpp::version::PlatformVersion;
use key_wallet::signer::ExtendedPubKeySigner;

use super::*;
use crate::wallet::asset_lock::AssetLockFunding;
use crate::wallet::identity::network::{
    refuse_keys_the_network_refuses_now, refuse_keys_without_a_master, FundedRegistration,
    IdentityKeySeedResolver, RegisteredAtSlot, RegistrationFunding,
};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep, Written};
use crate::WalletResult;

impl PlatformWallet {
    /// Register a new asset-lock-funded identity on Platform.
    ///
    /// Single entry point for every register-with-asset-lock case:
    ///
    /// 1. Pre-flight — validate `keys[0]` is a MASTER +
    ///    AUTHENTICATION key (the IdentityCreate transition itself
    ///    must be signed by a MASTER-level identity key, and we pin
    ///    that role on id=0 by convention); check the keys at the
    ///    network's proved protocol version and at the SDK's; and, for a
    ///    new lock, refuse an amount below the wallet's estimate of what an
    ///    identity create with these keys, submitted with the user fee
    ///    increase of `settings`, takes from it at the network's version
    ///    ([`PlatformWalletError::IdentityFundingBelowMinimum`], before
    ///    anything is built). A resumed lock that this resume would relay with
    ///    no finality proof (`Built` or `Broadcast`, its record not proving it
    ///    final) has its keys checked and is refused the same way for its
    ///    recorded amount, before it is relayed, whatever its recorded status;
    ///    it stays tracked and held, and an earlier send may still confirm. A
    ///    resumed lock with a proof goes on without a relay and is not refused
    ///    for its amount. Before those checks a resume
    ///    (`AssetLockFunding::FromExistingAssetLock`) is refused, with nothing
    ///    relayed or signed, when `identity_index` is not the slot the tracked
    ///    registration lock was built for
    ///    ([`PlatformWalletError::AssetLockRegistrationSlotMismatch`]; an
    ///    invitation lock reclaimed with `consume_invitation_voucher` registers
    ///    at any slot, and a lock rebuilt from the chain, whose slot is not
    ///    known, at any slot neither the wallet nor Platform has an identity
    ///    at: the resume records that slot on the lock before it relays or
    ///    signs anything), and when a key of `keys` is not the key the wallet
    ///    derives at `identity_index` for its key id and type
    ///    ([`PlatformWalletError::IdentityKeysNotDerivedAtSlot`], the lock held).
    ///    A resume reads the seed through `key_seed` for that check, before
    ///    submitting, and is refused without one. Between the slot check and
    ///    the key check the lock is reconciled with what Platform proves about
    ///    it: when an earlier attempt already registered the identity, that
    ///    identity is taken into the wallet and returned, with nothing signed or
    ///    sent (its keys are the ones registered then, not `keys`), and a
    ///    lock used up otherwise is
    ///    [`PlatformWalletError::AssetLockAlreadyConsumed`]. When the lock is
    ///    proved used but its identity could not be read, the resume ends with
    ///    [`PlatformWalletError::IdentityLookupFailed`] and holds the lock, so
    ///    resuming it again asks for the identity again. A read of the lock that
    ///    fails, or that the network does not serve, changes nothing.
    ///
    ///    A new lock, last of these checks, is refused while any registration lock of this wallet
    ///    is unfinished, whatever its slot
    ///    ([`PlatformWalletError::UnfinishedAssetLocks`]): the earlier registration may still
    ///    execute, and then both pay. Platform is asked about those locks first, and `key_seed` is
    ///    read for each it proves used, to take the identity it registered into the wallet. The
    ///    lock is checked for once more where it is built, so of two registrations started at once
    ///    one is refused.
    /// 2. Resolve the [`AssetLockFunding`] to an asset-lock proof +
    ///    derivation path.
    /// 3. Switch to a ChainLock proof first if its estimate fits the lock
    ///    and the actual InstantSend proof would cost too much to archive. Submit via
    ///    `Identity::put_to_platform_and_wait_for_response_with_signer`
    ///    inside `submit_with_cl_height_retry`, with IS→CL fallback
    ///    on **both** Core-side timeout (`FinalityTimeout`) and
    ///    Platform-side rejection
    ///    (`InvalidInstantAssetLockProofSignatureError`).
    /// 4. On success, add the confirmed identity to the local
    ///    `IdentityManager` and record each key's derivation breadcrumb.
    ///    Best-effort: Platform has already accepted, so a local
    ///    bookkeeping failure is logged, not propagated. A secp256k1-family
    ///    key takes its breadcrumb by type. A key of another type the wallet
    ///    derives (`ML_DSA_65` among them) takes one only when `key_seed` is
    ///    given, the seed it gives is this wallet's, and the key the wallet
    ///    derives from that seed at `(identity_index, key_id)` is the
    ///    registered key; for a new lock `key_seed` is asked for here, after
    ///    Platform accepted, and only when such a key is registered (a resume
    ///    asked for it once in step 1, and its check stands). A seed of another
    ///    wallet counts as no seed. Without one such a key signs from the
    ///    copy the host stored until a load by index or a discovery scan
    ///    finds the identity by its post-quantum master key and checks its
    ///    keys against the seed, which gives them their breadcrumbs.
    /// 5. Remove the tracked asset lock (if any) — the credit output
    ///    has been consumed, so the entry is no longer needed.
    ///
    /// # The IS→CL fallback path
    ///
    /// The Core-side timeout fallback is the architectural fix this iter introduces. Before,
    /// `create_funded_asset_lock_proof`'s 300s IS-lock timeout was terminal: a chain-locked but
    /// IS-unlocked asset-lock would leave the funded DASH stranded. The fix uses the **same**
    /// asset-lock signer for the CL retry — no priv-key materialisation Rust-side — so the "no
    /// private keys outside Swift, even briefly between operations" architectural invariant is
    /// preserved.
    ///
    /// # Idempotency note
    ///
    /// The IS→CL retry waits for the ChainLock without a bound (a broadcast lock is pending, never
    /// failed). If the CL retry itself fails, the asset-lock stays tracked (cleanup only runs on
    /// Platform success), carrying the ChainLock proof, so subsequent registration attempts can
    /// resume via `FromExistingAssetLock`.
    ///
    /// # The slot's hold
    ///
    /// A failure with nothing sent ends the hold a provisioning keeps on `identity_index`
    /// ([`IdentityWallet::provision_new_identity_keys`]), so the slot can be provisioned again.
    ///
    /// # The evidence
    ///
    /// The identity comes with what the wait for the identity create established
    /// ([`WriteStep::IdentityCreate`]). A resume that takes in the identity an earlier attempt
    /// registered sent nothing and waited for nothing, and says so
    /// ([`AbsentWait::EarlierResultAdopted`]).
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
        let registered = async {
            // Refused before the funding is resolved: for a new lock nothing was built or sent
            // (`NotSent`, which also ends a provisioning's hold on the slot); a resumed lock keeps
            // its conservative class.
            refuse_keys_without_a_master(&keys)
                .map_err(|error| funding.refused_before_funding(error))?;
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
                RegistrationFunding::Registered(registered) => {
                    return Ok(Written {
                        value: registered,
                        evidence: WriteEvidence::absent(
                            WriteStep::IdentityCreate,
                            AbsentWait::EarlierResultAdopted,
                        ),
                    })
                }
            };
            self.outbox().reached(Stage::LockProved);

            let FundedRegistration {
                out_point,
                proof,
                path,
                seed_verified,
            } = funded;
            let placeholder = Identity::V0(IdentityV0 {
                id: Identifier::default(),
                public_keys: keys,
                balance: 0,
                revision: 0,
            });
            let waited = self
                .asset_locks()
                .with_funded_lock(Some(out_point), async {
                    // Again before submitting, at the version the network proves now: waiting for
                    // the lock's proof may have taken it across an upgrade. A refusal here, the
                    // version not being provable included, leaves the lock held for a resume.
                    let keys = placeholder.public_keys().values();
                    let network =
                        refuse_keys_the_network_refuses_now(self.sdk(), keys.clone()).await?;
                    let version = PlatformVersion::get(network).map_err(|_| {
                        PlatformWalletError::NetworkProtocolVersionUnsupported {
                            network,
                            latest_supported: PlatformVersion::latest().protocol_version,
                        }
                    })?;
                    let proof = self
                        .identity()
                        .registration_proof(proof, keys, user_fee_increase, version)
                        .await?;
                    let (submit_result, effective_proof) = self
                        .asset_locks()
                        .submit_with_chain_lock_fallback(
                            proof,
                            settings,
                            None,
                            "identity registration",
                            asset_lock_signer,
                            |proof, s, asset_lock_signer| {
                                let (placeholder, path) = (&placeholder, &path);
                                async move {
                                    placeholder
                                        .put_to_platform_and_wait_for_response_with_signer_with_wait_result(
                                            self.sdk(),
                                            proof,
                                            path,
                                            &*asset_lock_signer,
                                            identity_signer,
                                            s,
                                        )
                                        .await
                                }
                            },
                        )
                        .await?;
                    self.asset_locks()
                        .reconcile_asset_lock_submit_result(
                            submit_result,
                            &out_point,
                            &effective_proof,
                            None,
                        )
                        .await
                })
                .await?;

            Ok(self
                .identity()
                .settle_accepted_registration(
                    waited,
                    identity_index,
                    Some(out_point),
                    key_seed,
                    seed_verified,
                )
                .await)
        }
        .await;
        self.identity()
            .settle_identity_slot(identity_index, &registered);
        registered
    }
}

#[cfg(test)]
mod tests;
