//! Orchestrated platform-address funding from a Core asset lock.

use crate::changeset::{AssetLockRecipient, PlatformAddressRecipients};
use crate::outbox::record::Gate;
use crate::wallet::asset_lock::orchestration::{
    credits_a_deprecated_address, out_point_from_proof, verified_network_version, AssetLockFunding,
    ExistingLockAuthority, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::unfinished::NewLockPayment;
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::platform_addresses::DEFAULT_P2PQKH_KEY_TYPE;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::{PlatformAddressWallet, PlatformWallet};
use crate::write_evidence::{split_typed_wait, WaitResult, WriteEvidence, WriteStep, Written};
use crate::WalletResult;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::asset_lock_submission::highest_cl_height_retry_fee_increase;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_address::TopUpAddressWithWaitResult;
use dash_sdk::query_types::AddressInfos;
use dashcore::OutPoint;
use dpp::address_funds::fee_strategy::AddressFundsFeeStrategyStep;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressWitness, PlatformAddress};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::min_fee_with_user_fee_increase::min_fee_with_user_fee_increase;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::{AddressNonce, AssetLockProof, UserFeeIncrease};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funding_from_asset_lock_transition::calculate_address_funding_from_asset_lock_min_required_fee;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::{
    StateTransition, StateTransitionStructureValidation, StateTransitionType,
};
use dpp::util::witness_signature::SignatureScheme;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::PlatformP2PKHAddress;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

const ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT: usize = 0;

impl PlatformAddressWallet {
    /// Fund this wallet's Platform addresses from a new or tracked Core asset lock.
    ///
    /// `FromWalletBalance` builds and broadcasts a lock from Core UTXOs. The optional
    /// [`AssetLockBuiltObserver`] sees its outpoint before persistence or broadcast.
    /// `FromExistingAssetLock` resumes a tracked outpoint without calling the observer. Both paths
    /// acquire a proof, submit and consume the lock on success.
    ///
    /// All outputs must be P2PKH or P2PQKH addresses belonging to `platform_account_index`. Specify
    /// amounts in credits, leaving exactly one `None` to receive the remainder after fees. The
    /// wallet derives the fee index from consensus map order. `_fee_strategy` is ignored for
    /// compatibility; `vec![]` is fine. To pay someone else use
    /// [`Self::fund_from_asset_lock_external`].
    ///
    /// `asset_lock_signer` derives and signs for the credit output without exposing the private key
    /// to the wallet. `address_signer` covers additional Platform inputs (currently none).
    /// Submission starts at `settings.user_fee_increase` and bumps it on consensus error 10506 to
    /// avoid reusing a rejected transaction hash.
    ///
    /// The wallet checks address types at the SDK version. When a new lock or a `Built` or
    /// `Broadcast` resume could send on Core, it also obtains a proved network version for
    /// version-dependent addresses. From version 16, P2PKH and P2SH credits are refused;
    /// post-quantum addresses require at least 16. An invalid type or failed version query returns
    /// [`PlatformWalletError::Sdk`] before funding.
    ///
    /// For a fresh lock, a preflight refusal is `NotSent` via
    /// [`PlatformWalletError::RefusedBeforeDispatch`]. A resume may already have sent the lock and
    /// does not get that guarantee. Inspect [`PlatformWalletError::dispatched_source`] for
    /// diagnostics, the outer error for delivery and retry.
    ///
    /// # Latency budget
    ///
    /// Run off the UI thread and let the call finish. The resolver prefers InstantSend for 300
    /// seconds; ChainLock fallback can wait indefinitely. Each submission has a 210-second
    /// ChainLock-height retry budget. Rejection of an InstantSend proof can trigger a second
    /// submission with a ChainLock proof.
    ///
    /// # Cancellation
    ///
    /// This operation is **not cancellation-safe**. Dropping the future loses fee bumps but does
    /// not cancel a submitted transition. The tracked lock retains its last observed status. Resume
    /// that outpoint rather than building a replacement.
    ///
    /// # The evidence
    ///
    /// A funding is one state transition, and it succeeds only once its wait returned: what
    /// changed comes with what that wait established
    /// ([`WriteStep::AddressFundingFromAssetLock`]). When the transition was submitted again
    /// with a ChainLock proof, the evidence is of the submission whose wait returned. So it is
    /// for a resume, an external funding and a refund, which are the same transition.
    #[allow(clippy::too_many_arguments)]
    pub async fn fund_from_asset_lock<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        _fee_strategy: AddressFundsFeeStrategy,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            funding,
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::AllOwned,
            on_asset_lock_built,
            ExistingLockAuthority::RoleMatch,
        )
        .await
    }

    /// Pay external recipients from an asset lock, keeping change in this wallet.
    ///
    /// Unlike [`Self::fund_from_asset_lock`], explicit amounts (`Some(credits)`) can go to any
    /// P2PKH or P2PQKH address accepted at the network version. Verify those recipients: a typo can
    /// irreversibly pay a stranger. The single `None` must belong to `platform_account_index`; it
    /// receives the entire remainder after fees. Only owned outputs update wallet balances.
    ///
    /// The same signing, submission, unbounded ChainLock wait and cancellation rules apply. Both
    /// methods derive the fee strategy from the remainder; this one takes no legacy strategy
    /// argument.
    ///
    /// A new lock is refused, with nothing built, while an unfinished lock of this wallet was built
    /// to pay one of the same external recipients, whatever the amounts: the earlier payment may
    /// still execute ([`PlatformWalletError::UnfinishedAssetLocks`], and once
    /// [`PlatformWalletError::EarlierAssetLocksUsed`] when this look finds that lock used).
    ///
    /// # Recovery
    ///
    /// The recipient map is recorded on the tracked lock
    /// ([`TrackedAssetLock::platform_address_recipients`]) and made durable before the lock is
    /// sent, so the caller does not have to associate the outpoint with its recipients itself, and
    /// `on_asset_lock_built` is informational only. A backend that does not declare
    /// [`EXTERNAL_PLATFORM_ADDRESS_FUNDING`](crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING)
    /// is refused before anything is built. A lock left behind by a failed or interrupted call is
    /// resumed with [`Self::resume_platform_address_funding_to_recorded_recipients`], or with
    /// `AssetLockFunding::FromExistingAssetLock` through this entry point and the recorded
    /// recipients. Any other resume of it, through [`Self::fund_from_asset_lock`] or to other
    /// recipients, is refused before anything is submitted
    /// ([`PlatformWalletError::AssetLockPlatformAddressRecipientMismatch`]), so the payment is made
    /// or not at all. The lock is consumed back into the wallet only by
    /// [`Self::refund_unpayable_external_funding`], once Platform no longer credits a recorded address.
    /// Resuming an external funding needs a backend that writes the lock's row
    /// ([`TRACKED_ASSET_LOCKS`](crate::changeset::PersistenceCapabilities::TRACKED_ASSET_LOCKS)).
    ///
    /// [`TrackedAssetLock::platform_address_recipients`]: crate::wallet::asset_lock::tracked::TrackedAssetLock::platform_address_recipients
    #[allow(clippy::too_many_arguments)]
    pub async fn fund_from_asset_lock_external<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            funding,
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::ExternalExplicitOutputs,
            on_asset_lock_built,
            ExistingLockAuthority::RoleMatch,
        )
        .await
    }

    /// Resume an interrupted external Platform-address funding to the recipients its lock
    /// recorded. The caller names no recipients, so a host's recovery cannot redirect someone
    /// else's payment, or consume it into the wallet, and needs no outpoint to recipients
    /// association of its own.
    ///
    /// The remainder (change) recipient is the wallet's own address; the platform payment account
    /// that holds it is the one whose balances the funding updates, as `platform_account_index`
    /// does for [`Self::fund_from_asset_lock_external`], which this resumes through with
    /// `AssetLockFunding::FromExistingAssetLock`.
    ///
    /// Refused before anything is submitted: a lock that is not tracked
    /// ([`PlatformWalletError::AssetLockNotTracked`]), one of another funding type
    /// ([`PlatformWalletError::AssetLockFundingMismatch`]), a consumed one
    /// ([`PlatformWalletError::AssetLockAlreadyConsumed`]), a Platform-address lock that records no
    /// recipients ([`PlatformWalletError::InvalidParameter`]: an owned funding, or an external
    /// payment tracked before recipients were recorded, which the wallet cannot tell apart; the
    /// host resumes the latter to the payees it saved with the payment, and only a lock it knows
    /// funds the wallet's own addresses with [`Self::fund_from_asset_lock`]), and one whose
    /// remainder address no platform payment account of the wallet holds
    /// ([`PlatformWalletError::AddressNotFound`]). From the recipient check on, the lock is a
    /// tracked, unconsumed Platform-address lock, so a refusal names it as held while a resume
    /// can take it on and is never `NotSent`.
    pub async fn resume_platform_address_funding_to_recorded_recipients<S, AS>(
        &self,
        out_point: OutPoint,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let recipients = self.recorded_external_recipients(out_point).await?;
        let platform_account_index = match self
            .account_holding_remainder(&out_point, &recipients)
            .await
        {
            Ok(index) => index,
            Err(error) => return Err(self.refused_before_resume(error, out_point).await),
        };
        // The row the resume claims must still record these recipients
        // (`RecordedPlatformAddressRecipients`): one recreated at the outpoint by an owned
        // funding records none and is refused before anything is sent.
        self.fund_from_asset_lock_inner(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            platform_account_index,
            recipients.as_map().clone(),
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::ExternalExplicitOutputs,
            None,
            ExistingLockAuthority::RecordedPlatformAddressRecipients,
        )
        .await
    }

    /// The recorded recipients of the external funding at `out_point`, when the network can no
    /// longer make that payment: at the protocol version it is proved to run now, Platform no
    /// longer credits the type of a recorded address. `None` while the payment can still be made,
    /// so the lock is to be resumed
    /// ([`Self::resume_platform_address_funding_to_recorded_recipients`]).
    ///
    /// An app shows these payees and asks the user to confirm that they will not be paid before
    /// it calls [`Self::refund_unpayable_external_funding`] with them. Nothing is submitted.
    ///
    /// The remainder counts too: a resume credits exactly the recorded map. An address type the
    /// network does not have *yet* does not count: that payment can be made later.
    ///
    /// Refused as the resume is for a lock that is not tracked, of another funding type,
    /// consumed, or recording no recipients, and with the SDK's error when the network's version
    /// could not be asked.
    pub async fn unpayable_external_funding_recipients(
        &self,
        out_point: OutPoint,
    ) -> WalletResult<Option<PlatformAddressRecipients>> {
        let (recipients, payable) = self.recorded_recipients_and_payable(out_point).await?;
        Ok((!payable).then_some(recipients))
    }

    /// The recorded recipients of the external funding at `out_point`, and whether Platform
    /// still credits, or will credit, every one of them.
    async fn recorded_recipients_and_payable(
        &self,
        out_point: OutPoint,
    ) -> WalletResult<(PlatformAddressRecipients, bool)> {
        let recipients = self.recorded_external_recipients(out_point).await?;
        let credited: Vec<&PlatformAddress> = recipients.as_map().keys().collect();
        let deprecated = verified_network_version(|| self.sdk.network_protocol_version_now())
            .await
            .and_then(|version| credits_a_deprecated_address(&credited, version));
        match deprecated {
            Ok(deprecated) => Ok((recipients, !deprecated)),
            Err(error) => Err(self.refused_before_resume(error, out_point).await),
        }
    }

    /// Take back an interrupted external funding whose payment the network can no longer make
    /// ([`Self::unpayable_external_funding_recipients`]): credit the whole value of its lock,
    /// less the fee, to an address of this wallet. **The recorded payees are not paid.**
    ///
    /// `confirmed_recipients` are the recorded recipients the user was shown and confirmed will
    /// not be paid. A caller must ask: the wallet cannot know that they did.
    ///
    /// The wallet picks the address: the next unused post-quantum receive address
    /// ([`Self::p2pqkh_receive_address`]) of the platform payment account that holds the recorded
    /// remainder, whose balances the refund updates. Which address is credited is not the
    /// caller's choice, so a refund cannot redirect the payment to a third one.
    ///
    /// Platform takes each lock once. When an earlier attempt did pay the recorded payees, the
    /// refund is refused with [`PlatformWalletError::AssetLockAlreadyConsumed`] and nothing is
    /// credited twice.
    ///
    /// The refunded lock keeps its recorded recipients and becomes
    /// [`Refunded`](crate::AssetLockStatus::Refunded), which a paid one never does: after a
    /// restart its row still says that those recipients were not paid.
    ///
    /// The lock is given up only on evidence that this refund executed. The proof of an address
    /// funding shows balances, which another payment to the same address could have made, so a
    /// verified receipt has to show the transition executed. Without one the call fails as maybe
    /// sent ([`dash_sdk::Error::ExecutionNotProved`]) and the lock stays as it was: a retry
    /// either refunds it or learns that Platform already used it.
    ///
    /// A refund that executed and could not be stored fails with
    /// [`PlatformWalletError::Persistence`], also as maybe sent. The lock is final in memory;
    /// calling again in this session stores the record and submits nothing. That second call
    /// sent no state transition and waited for none, so its evidence has no step
    /// ([`WriteEvidence::none`]): the refund's wait was the first call's.
    ///
    /// A lock whose Core transaction was never sent (`Built`) is sent by the refund, as by a
    /// resume: an earlier attempt may have sent it without the wallet learning so.
    ///
    /// # Errors
    ///
    /// Refused before anything is submitted, and named as held while a resume can take the lock
    /// on:
    /// - [`PlatformWalletError::AssetLockPlatformAddressRecipientMismatch`] while the payment can
    ///   still be made, or when the lock records other recipients than `confirmed_recipients`;
    /// - [`PlatformWalletError::AddressNotFound`] when the wallet holds no unused post-quantum
    ///   address in that account: hand it its seed ([`Self::derive_p2pqkh_addresses`]) and call
    ///   again;
    /// - [`PlatformWalletError::P2pqkhAddressStorageUnsupported`] when the backend stores no such
    ///   addresses, so the seed would not help;
    /// - every refusal of [`Self::unpayable_external_funding_recipients`], and of a backend that
    ///   does not write the lock's row, as for a resume.
    ///
    /// The submission, ChainLock wait and cancellation rules are those of
    /// [`Self::fund_from_asset_lock`].
    pub async fn refund_unpayable_external_funding<S, AS>(
        &self,
        out_point: OutPoint,
        confirmed_recipients: &PlatformAddressRecipients,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        if self.asset_locks.refund_awaits_storage(&out_point) {
            self.asset_locks
                .record_asset_lock_refund(&out_point)
                .await
                .map_err(PlatformWalletError::after_dispatch)?;
            // This call sent nothing: an earlier one of this session sent the refund and
            // proved it executed, and only its record was left to store.
            return Ok(Written {
                value: PlatformAddressChangeSet::default(),
                evidence: WriteEvidence::none(),
            });
        }
        let (recorded, payable) = self.recorded_recipients_and_payable(out_point).await?;
        if payable || recorded != *confirmed_recipients {
            let error = PlatformWalletError::AssetLockPlatformAddressRecipientMismatch {
                out_point,
                recorded: Box::new(recorded),
            };
            return Err(self.refused_before_resume(error, out_point).await);
        }
        let (platform_account_index, refund_address) = match self
            .refund_destination(&out_point, confirmed_recipients)
            .await
        {
            Ok(destination) => destination,
            Err(error) => return Err(self.refused_before_resume(error, out_point).await),
        };
        self.fund_from_asset_lock_inner(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            platform_account_index,
            BTreeMap::from([(refund_address, None)]),
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::RefundOf(confirmed_recipients),
            None,
            ExistingLockAuthority::RecordedPlatformAddressRecipients,
        )
        .await
    }

    /// Where a refund of the lock at `out_point` goes: the platform payment account holding the
    /// recorded remainder, and its next unused post-quantum address.
    async fn refund_destination(
        &self,
        out_point: &OutPoint,
        recipients: &PlatformAddressRecipients,
    ) -> WalletResult<(u32, PlatformAddress)> {
        let account_index = self
            .account_holding_remainder(out_point, recipients)
            .await?;
        self.require_p2pqkh_address_storage()?;
        let address = self
            .p2pqkh_receive_address(account_index, DEFAULT_P2PQKH_KEY_TYPE)
            .await?;
        Ok((account_index, address))
    }

    /// The recipients the unconsumed external funding tracked at `out_point` recorded.
    async fn recorded_external_recipients(
        &self,
        out_point: OutPoint,
    ) -> WalletResult<PlatformAddressRecipients> {
        let lock = self
            .asset_locks
            .tracked_resume_metadata(&out_point)
            .await
            .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
        if lock.funding_type != AssetLockFundingType::AssetLockAddressTopUp {
            return Err(PlatformWalletError::AssetLockFundingMismatch {
                out_point,
                expected_funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                expected_identity_index: 0,
                actual_funding_type: lock.funding_type,
                actual_identity_index: lock.identity_index,
            });
        }
        if lock.status.is_consumed() {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
        }
        match lock.platform_address_recipients {
            Some(recipients) => Ok(recipients),
            None => {
                let error = PlatformWalletError::InvalidParameter(format!(
                    "asset lock {out_point} records no recipients: resume it to the payees \
                     saved with the payment if it was an external payment tracked before \
                     recipients were recorded, and as an owned funding only if it is known \
                     to fund the wallet's own Platform addresses"
                ));
                Err(self.refused_before_resume(error, out_point).await)
            }
        }
    }

    /// The index of the platform payment account holding the remainder address of
    /// `recipients`, recorded by the lock at `out_point`.
    async fn account_holding_remainder(
        &self,
        out_point: &OutPoint,
        recipients: &PlatformAddressRecipients,
    ) -> WalletResult<u32> {
        let info = self.ledger.read().await?;
        recipients
            .remainder()
            .and_then(|remainder| self.account_holding(&info, remainder))
            .ok_or_else(|| {
                PlatformWalletError::AddressNotFound(format!(
                    "the remainder address asset lock {out_point} recorded is in no platform \
                     payment account of this wallet"
                ))
            })
    }

    /// The index of the platform payment account holding `address`, `None` for an address that is
    /// not the wallet's.
    fn account_holding(&self, info: &PlatformWalletInfo, address: &PlatformAddress) -> Option<u32> {
        match address {
            PlatformAddress::P2pkh(hash) => {
                let address = PlatformP2PKHAddress::new(*hash);
                info.core_wallet
                    .accounts
                    .platform_payment_accounts
                    .iter()
                    .filter(|(key, _)| key.key_class == ChildIndex::ZERO)
                    .find(|(_, account)| account.contains_platform_address(&address))
                    .map(|(key, _)| key.account.get())
            }
            PlatformAddress::P2pqkh(hash) => self
                .p2pqkh_book()
                .slot_of(hash)
                .map(|slot| slot.branch.account_index),
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => None,
        }
    }

    /// The class of an external funding's resume refused before its lock is resolved (no
    /// recipients recorded, the remainder's account, no row writer), as the identity top-up's is. This call
    /// dispatched nothing, but the lock went out before it: it is named as held while a resume
    /// can take it on, whatever the refusal's own class, and is otherwise `MaybeSent`, never a
    /// `NotSent` that invites funding another lock.
    async fn refused_before_resume(
        &self,
        error: PlatformWalletError,
        out_point: OutPoint,
    ) -> PlatformWalletError {
        self.asset_locks
            .funded_lock_error(error.before_dispatch(), Some(out_point))
            .await
    }

    /// Fund this wallet's platform addresses from the remaining credit
    /// value of a tracked `AssetLockShieldedAddressTopUp` lock.
    ///
    /// Platform can refuse a shield transfer after charging a penalty, leaving the lock with a
    /// remaining credit value. Drive records that value against the outpoint alone, with no funding
    /// type, so an `AddressFundingFromAssetLockTransition` signed by the same credit-output key
    /// spends it.
    ///
    /// | tracked funding type | `fund_from_asset_lock` resume | `fund_from_shielded_remainder_asset_lock` |
    /// |---|---|---|
    /// | `AssetLockShieldedAddressTopUp` | refused (`AssetLockFundingMismatch`) | **accepted** |
    /// | `AssetLockAddressTopUp` | accepted | accepted |
    /// | any other (including `IdentityInvitation`) | refused | refused |
    ///
    /// A consumed lock (`Consumed`, `DrainCompleted` or `Refunded`) is refused with `AssetLockAlreadyConsumed`.
    /// A lock that belongs to a wallet drain (it carries an operation id) is refused with
    /// `AssetLockFundingMismatch`: only the drain's own flow settles it. So is a lock this wallet
    /// did not build itself (its row records no shielded recipient: one reconstructed from the
    /// chain, or built before recipients were recorded or on a backend that cannot record them):
    /// the operation id lives only in the wallet that built the lock, so such a row cannot show it
    /// is no drain's. Any other shielded lock qualifies, including one never submitted to Platform
    /// (a `Built` lock is broadcast by the resume); spending it here moves its value to transparent
    /// addresses and gives up the shielding. The wallet cannot see Drive's remaining value, so a
    /// lock whose remaining value is below the address-funding fee is refused by Platform rather
    /// than locally. No local amount is checked against the L1 output value; Platform spends the
    /// lock's stored remaining value, and the `None` remainder bucket receives it after fees and
    /// any explicit outputs. On success the tracked lock is consumed exactly as on the generic
    /// path.
    ///
    /// While a shield paid by the lock is a pending operation of unknown outcome it may still
    /// execute, and the lock is not spent here beside it
    /// ([`PlatformWalletError::PendingOperationInProgress`]). One that failed and paid for it is
    /// closed, and leaves the rest of the lock to this.
    ///
    /// The recipient rules are those of [`PlatformAddressWallet::fund_from_asset_lock`], the check
    /// of what Platform may credit included. Every refusal is classed as that method's resume of a
    /// tracked lock is: a lock this wallet does not track, or tracks for another role, is refused
    /// at the resume's entry with its own class (this call dispatched nothing for it), and no other
    /// refusal is `NotSent`, as an earlier attempt may have sent the lock.
    ///
    /// See [`PlatformAddressWallet::fund_from_asset_lock`] for the argument-by-argument reference,
    /// the latency budget and the cancellation contract — all of which apply verbatim.
    pub async fn fund_from_shielded_remainder_asset_lock<S, AS>(
        &self,
        out_point: OutPoint,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::AllOwned,
            None,
            ExistingLockAuthority::ShieldedRemainderToAddresses,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn fund_from_asset_lock_inner<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        ownership: RecipientOwnership<'_>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
        authority: ExistingLockAuthority,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let resumed = matches!(funding, AssetLockFunding::FromExistingAssetLock { .. });
        // A resumed external payment, or its refund, can succeed on Platform only to have its
        // `Consumed` status dropped by a backend with no asset-lock row writer: after a restart
        // the used lock would load as pending again. Its row must be one the backend can advance.
        // The refusal names the lock as held while a resume can take it on, and is never
        // `NotSent`.
        if let (
            AssetLockFunding::FromExistingAssetLock { out_point, .. },
            RecipientOwnership::ExternalExplicitOutputs | RecipientOwnership::RefundOf(_),
        ) = (&funding, ownership)
        {
            if let Err(error) = self.asset_locks.require_tracked_asset_lock_persistence() {
                return Err(self.refused_before_resume(error, *out_point).await);
            }
        }

        // A new lock's refusal here sent nothing, whatever its variant alone would read as (a
        // malformed recipient map, an account the wallet does not have); a resumed lock's is
        // never `NotSent`.
        validate_recipient_addresses(self, platform_account_index, &addresses, ownership)
            .await
            .map_err(|error| funding.refused_before_funding(error))?;

        self.asset_locks
            .refuse_uncreditable_addresses_before_funding(
                &funding,
                StateTransitionType::AddressFundingFromAssetLock,
                addresses.keys(),
            )
            .await?;

        let fee_strategy = remainder_fee_strategy(&addresses)
            .map_err(|error| funding.refused_before_funding(error))?;

        // DPP's structure rules for the transition this map becomes, before any lock is
        // resolved. The SDK runs them only after the lock is broadcast; a map refused there
        // would strand Core funds in a lock, one that recorded recipients pin to this map.
        validate_funding_structure(&addresses, &fee_strategy, self.sdk.version())
            .map_err(|error| funding.refused_before_funding(error))?;

        let user_fee_increase = PutSettings::effective_user_fee_increase(settings.as_ref());
        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            &addresses,
            user_fee_increase,
            self.sdk.version(),
        )?;

        // An external funding records its recipients with the lock before the lock is sent, and
        // a resume must name the same ones. The resolver refuses any other resume of such a
        // lock, the owned path included, so a lock built to pay a third party pays it or no one.
        // Only a refund consumes it back into the wallet, and it names the recorded recipients
        // too: the ones the user confirmed will not be paid. An owned funding records nothing.
        let requested = match ownership {
            RecipientOwnership::AllOwned => None,
            RecipientOwnership::RefundOf(recorded) => Some(recorded.clone()),
            RecipientOwnership::ExternalExplicitOutputs => Some(
                PlatformAddressRecipients::new(addresses.clone()).map_err(|error| {
                    funding.refused_before_funding(PlatformWalletError::AddressOperation(format!(
                        "the recipients cannot be recorded with the asset lock: {error}"
                    )))
                })?,
            ),
        };
        // Last of the checks: a host warns its user about this refusal, so the payment has to be
        // one that can go through. An owned funding pays nobody twice, nor does an amount for an
        // address of the wallet itself, and a resume or a refund pays with the lock it names.
        let new_payment = match &requested {
            Some(recipients) if funding.funds_a_new_lock() => {
                let info = self
                    .ledger
                    .read()
                    .await
                    .map_err(|error| error.before_dispatch())?;
                let to_others = recipients
                    .with_payees_only(|payee| self.account_holding(&info, payee).is_none());
                Some((self.owner()?, to_others))
            }
            _ => None,
        };
        let admission = match &new_payment {
            Some((owner, recipients)) => Some(
                Box::pin(owner.identity().refuse_beside_an_unfinished_lock(
                    NewLockPayment::ToPlatformAddresses { recipients },
                    None,
                ))
                .await
                .map_err(PlatformWalletError::before_dispatch)?,
            ),
            None => None,
        };
        let recipient = requested.clone().map(AssetLockRecipient::PlatformAddresses);
        // The ChainLock fallback checks the row again. A lock this call builds for an external
        // funding records its payees, so its row must still do so there, as one resumed to its
        // recorded recipients must.
        let recipients_must_be_recorded = authority
            == ExistingLockAuthority::RecordedPlatformAddressRecipients
            || (requested.is_some() && !resumed);

        // A new lock reports its outpoint before its row is stored or anything is sent, so a
        // failure before the report sent nothing: it is `NotSent` even when its variant alone
        // would read as maybe sent (a missing persister capability, a wallet gone during the
        // build). A resume keeps the resolver's own class.
        let built = AtomicBool::new(false);
        let observe_built = |out_point| {
            built.store(true, Ordering::Relaxed);
            if let Some(on_built) = on_asset_lock_built {
                on_built(out_point);
            }
        };
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match self
            .asset_locks
            .resolve_funding_with_authority(
                funding,
                AssetLockFundingType::AssetLockAddressTopUp,
                /* destination_index */ 0,
                recipient,
                authority,
                admission.as_ref(),
                asset_lock_signer,
                Some(&observe_built),
                |_| {},
            )
            .await
            .map_err(|error| {
                if !resumed && !built.load(Ordering::Relaxed) {
                    error.before_dispatch()
                } else {
                    error
                }
            })? {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for funded platform-address top-up \
                     (tx {}), falling back to ChainLock proof",
                    out_point.txid
                );
                let (chain_proof, path) = match authority {
                    // A shielded lock's remainder: its row is a shielded funding's and
                    // records no Platform addresses.
                    ExistingLockAuthority::ShieldedRemainderToAddresses => {
                        self.asset_locks
                            .resolve_chain_proof_after_is_timeout(&out_point, None)
                            .await?
                    }
                    ExistingLockAuthority::RoleMatch
                    | ExistingLockAuthority::RecordedPlatformAddressRecipients => {
                        self.asset_locks
                            .resolve_platform_address_chain_proof_after_is_timeout(
                                &out_point,
                                None,
                                requested.as_ref(),
                                recipients_must_be_recorded,
                            )
                            .await?
                    }
                };
                ResolvedFunding {
                    proof: chain_proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };

        let proof_out_point = out_point_from_proof(&proof);
        let waited = self
            .asset_locks
            .with_funded_lock(tracked_out_point, async {
                // A large InstantSend proof can eat into the explicit outputs.
                // Switch before submission so a paid refusal cannot consume funds.
                let proof = if needs_compact_funding_proof(
                    &proof,
                    &addresses,
                    user_fee_increase,
                    self.sdk.version(),
                )? {
                    self.asset_locks
                        .upgrade_to_persisted_chain_lock_proof(&proof_out_point, None)
                        .await?
                } else {
                    proof
                };
                // Only a lock built for a shield can be held by one. Asked last, as this funding
                // is no pending operation and a shield does not see it.
                if authority == ExistingLockAuthority::ShieldedRemainderToAddresses {
                    self.asset_locks
                        .core
                        .outbox
                        .ensure_gates_free(
                            self.wallet_id,
                            &[Gate::AssetLockOutPoint(proof_out_point)],
                        )
                        .map_err(|held| PlatformWalletError::from(held).before_dispatch())?;
                }
                let (submit_result, effective_proof) = self
                    .asset_locks
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        None,
                        "platform-address top-up",
                        asset_lock_signer,
                        |proof, s, asset_lock_signer| {
                            let (addresses, path) = (&addresses, &path);
                            let fee_strategy = fee_strategy.clone();
                            async move {
                                addresses
                                    .top_up_with_signers_with_wait_result(
                                        &self.sdk,
                                        proof,
                                        path,
                                        fee_strategy,
                                        address_signer,
                                        &*asset_lock_signer,
                                        s,
                                    )
                                    .await
                            }
                        },
                    )
                    .await?;
                self.asset_locks
                    .reconcile_asset_lock_submit_result(
                        submit_result,
                        &proof_out_point,
                        &effective_proof,
                        None,
                    )
                    .await
            })
            .await?;

        self.settle_address_funding(ownership, tracked_out_point, &addresses, waited)
            .await
    }

    /// Records what an accepted address funding established: the proved balances, then the end
    /// of the lock that paid for it, `Consumed` or, for a refund, `Refunded`. A refund that no
    /// evidence shows executed keeps its lock and fails as maybe sent. What changed comes back
    /// with what the funding's wait established ([`WriteStep::AddressFundingFromAssetLock`]),
    /// on every path that succeeds.
    async fn settle_address_funding(
        &self,
        ownership: RecipientOwnership<'_>,
        tracked_out_point: Option<OutPoint>,
        addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
        waited: TypedWaitResult<AddressInfos>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let (address_infos, wait) = split_typed_wait(waited);
        validate_address_infos_complete(addresses, &address_infos)
            .map_err(PlatformWalletError::after_dispatch)?;

        let (cs, persisted) = self
            .reconcile_address_infos_with_persistence(
                &address_infos,
                wait.metadata.height,
                "fund from asset lock",
            )
            .await;

        if matches!(ownership, RecipientOwnership::RefundOf(_)) {
            if !wait.is_execution_proved() {
                return Err(
                    PlatformWalletError::Sdk(dash_sdk::Error::ExecutionNotProved(
                        "the balance of the refund address is proved, and nothing shows that the \
                     refund itself executed; the asset lock is kept"
                            .to_string(),
                    ))
                    .after_dispatch(),
                );
            }
            // Recorded also when the balance was not stored. A sync reads the balance again;
            // nothing shows a second time what the lock was used for.
            if let Some(out_point) = tracked_out_point {
                self.asset_locks
                    .record_asset_lock_refund(&out_point)
                    .await
                    .map_err(PlatformWalletError::after_dispatch)?;
            }
            return Ok(funded(cs, wait));
        }

        if let Some(out_point) = tracked_out_point {
            if !persisted {
                tracing::error!(
                    outpoint = %out_point,
                    "skipping consume_asset_lock: the reconciled balance changeset \
                     was not durably stored; the lock is not marked Consumed \
                     rather than pairing a Consumed lock with stale balance rows on disk"
                );
                return Ok(funded(cs, wait));
            }
            // Platform accepted the top-up. A local write failure must not suggest the caller
            // can safely send another payment.
            if let Err(e) = self.asset_locks.consume_asset_lock(&out_point).await {
                match &e {
                    PlatformWalletError::WalletNotFound(_) => {
                        tracing::warn!(
                            outpoint = %out_point,
                            error = %e,
                            "consume_asset_lock: wallet handle vanished after successful Platform submit"
                        );
                    }
                    _ => {
                        tracing::error!(
                            outpoint = %out_point,
                            error = %e,
                            "consume_asset_lock failed unexpectedly after successful Platform submit; \
                             the lock row stays non-Consumed and will surface as Resumable. \
                             A user Resume on it will be rejected by Platform with 'lock already consumed'."
                        );
                    }
                }
            }
        }

        Ok(funded(cs, wait))
    }
}

/// What an address funding changed, with what the wait for its transition established.
fn funded(
    changed: PlatformAddressChangeSet,
    wait: WaitResult,
) -> Written<PlatformAddressChangeSet> {
    Written {
        value: changed,
        evidence: WriteEvidence::waited(WriteStep::AddressFundingFromAssetLock, wait),
    }
}

/// Which recipient outputs must belong to the sender's own managed
/// platform account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecipientOwnership<'a> {
    /// Every recipient — explicit-amount outputs and the remainder alike — must be a member of the
    /// platform-payment account. This is the legacy "fund my own addresses" behaviour.
    AllOwned,
    /// Explicit-amount (`Some(credits)`) outputs may be any valid P2PKH or P2PQKH address,
    /// including addresses this wallet knows nothing about. The single remainder (`None`) output
    /// must still be owned, because it is the change.
    ExternalExplicitOutputs,
    /// Every recipient must be the wallet's own, as for [`Self::AllOwned`], and the lock is an
    /// external funding that recorded these recipients, none of whom is paid: the refund of a
    /// payment the network can no longer make.
    RefundOf(&'a PlatformAddressRecipients),
}

fn remainder_fee_strategy(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> WalletResult<AddressFundsFeeStrategy> {
    let index = addresses
        .values()
        .position(|amount| amount.is_none())
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation(
                "fund_from_asset_lock requires exactly one remainder (None-amount) recipient to absorb the fee, found none"
                    .to_string(),
            )
        })?;

    let index: u16 = index.try_into().map_err(|_| {
        PlatformWalletError::AddressOperation(format!(
            "Too many funding recipients: remainder index {} exceeds u16::MAX",
            index
        ))
    })?;

    Ok(vec![AddressFundsFeeStrategyStep::ReduceOutput(index)])
}

/// Checks the address-funding transition that [`TopUpAddress::top_up_with_signers`] will build
/// from `addresses` (no inputs, `fee_strategy` as derived) against DPP's structure validation
/// before the asset lock exists. The asset-lock proof and witnesses are placeholders: the rules
/// do not read them. The transition generation is the one the submission's conversion
/// (`AddressFundingFromAssetLockTransition::try_from_asset_lock_with_signers`) selects for
/// `platform_version`, and a generation this wallet cannot build is refused here, before the
/// lock, as that conversion would refuse it after. A structure rejection is the same
/// [`dash_sdk::Error`] the SDK's own pre-broadcast check produces.
fn validate_funding_structure(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    fee_strategy: &AddressFundsFeeStrategy,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let transition = match platform_version
        .dpp
        .state_transition_conversion_versions
        .address_funding_from_asset_lock_transition
    {
        0 => AddressFundingFromAssetLockTransition::V0(AddressFundingFromAssetLockTransitionV0 {
            outputs: addresses.clone(),
            fee_strategy: fee_strategy.clone(),
            ..Default::default()
        }),
        version => {
            return Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                ProtocolError::UnknownVersionMismatch {
                    method: "validate_funding_structure".to_string(),
                    known_versions: vec![0],
                    received: version,
                },
            )))
        }
    };
    let result = transition.validate_structure(platform_version);
    if result.is_valid() {
        Ok(())
    } else {
        Err(PlatformWalletError::Sdk(dash_sdk::Error::from(result)))
    }
}

fn needs_compact_funding_proof(
    proof: &AssetLockProof,
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> WalletResult<bool> {
    let AssetLockProof::Instant(instant) = proof else {
        return Ok(false);
    };
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(false);
    }
    let available = instant
        .output()
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation("missing asset lock credit output".into())
        })?
        .value;
    let fee = address_funding_fee(proof, outputs, 0, user_fee_increase, platform_version)?;
    if available >= required_lock_duffs(outputs, fee)? {
        return Ok(false);
    }
    // Waiting only helps if the compact proof brings the lock within budget.
    let compact = address_funding_fee(
        &PlatformWallet::fallback_proof(),
        outputs,
        0,
        user_fee_increase,
        platform_version,
    )?;
    Ok(available >= required_lock_duffs(outputs, compact)?)
}

fn required_lock_duffs(
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    fee: Credits,
) -> WalletResult<u64> {
    super::checked_sum_credits(outputs.values().flatten().copied().chain([fee]))
        .map(ceil_credits_to_duffs)
}

fn enforce_asset_lock_amount_covers_address_funding_floor(
    funding: AssetLockFunding,
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> WalletResult<AssetLockFunding> {
    let fee = address_funding_fee_reserve(0, outputs.len(), user_fee_increase, platform_version)
        .map_err(|error| funding.refused_before_funding(error))?;
    let required =
        required_lock_duffs(outputs, fee).map_err(|error| funding.refused_before_funding(error))?;
    match funding {
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index,
            max_fee_duffs,
        } => {
            if amount_duffs < required {
                return Err(PlatformWalletError::AssetLockInsufficientFunds {
                    available: amount_duffs,
                    required,
                });
            }
            Ok(AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index,
                max_fee_duffs,
            })
        }
        AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs,
        } => Ok(AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs: Some(
                minimum_lock_duffs.map_or(required, |floor| floor.max(required)),
            ),
        }),
        AssetLockFunding::DrainWalletBalance { .. } => {
            Err(PlatformWalletError::AssetLockTransaction(
                "pooled wallet drain is available only for shielded funding".into(),
            ))
        }
        funding @ AssetLockFunding::FromExistingAssetLock { .. } => Ok(funding),
    }
}

/// Reserve for a lock before the Core transaction exists. A ChainLock can
/// prove even a large transaction without carrying it. Use the widest output
/// amounts and key-hash addresses, and full SLH witnesses for optional inputs.
///
/// `user_fee_increase` is the one the funding is submitted with. Platform raises its minimum by it
/// from protocol version 16, and so does this, with room for the percent each ChainLock retry adds
/// ([`highest_cl_height_retry_fee_increase`]).
pub fn address_funding_fee_reserve(
    input_count: usize,
    output_count: usize,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    let user_fee_increase = highest_cl_height_retry_fee_increase(user_fee_increase);
    if platform_version.dpp.methods.archive_fee.is_none() {
        return address_funding_minimum(
            input_count,
            output_count,
            user_fee_increase,
            platform_version,
        );
    }
    let limits = &platform_version.dpp.state_transitions;
    if input_count > usize::from(limits.max_address_inputs)
        || output_count > usize::from(limits.max_address_outputs)
    {
        return Err(PlatformWalletError::InvalidParameter(
            "address funding count exceeds the protocol limit".into(),
        ));
    }
    let outputs = (0..output_count.max(1))
        .map(|i| {
            (
                PlatformAddress::P2pqkh([i as u8; 32]),
                (i != 0).then_some(Credits::MAX),
            )
        })
        .collect();
    address_funding_fee(
        &PlatformWallet::fallback_proof(),
        &outputs,
        input_count,
        user_fee_increase,
        platform_version,
    )
}

/// What Platform requires the lock to hold before it processes a funding submitted with
/// `user_fee_increase`.
fn address_funding_minimum(
    input_count: usize,
    output_count: usize,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    let minimum = calculate_address_funding_from_asset_lock_min_required_fee(
        input_count,
        output_count,
        platform_version,
    );
    Ok(
        min_fee_with_user_fee_increase(minimum, user_fee_increase, platform_version)
            .map_err(dash_sdk::Error::Protocol)?,
    )
}

/// The fee a funding proved by `proof` and submitted with `user_fee_increase` has to leave the
/// lock: the minimum and the archive fee.
fn address_funding_fee(
    proof: &AssetLockProof,
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    input_count: usize,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    let floor = address_funding_minimum(
        input_count,
        outputs.len(),
        user_fee_increase,
        platform_version,
    )?;
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(floor);
    }
    let mut transition = AddressFundingFromAssetLockTransitionV0 {
        asset_lock_proof: proof.clone(),
        outputs: outputs.clone(),
        fee_strategy: remainder_fee_strategy(outputs)?,
        // The widest encoding: a higher increase takes more bytes.
        user_fee_increase: UserFeeIncrease::MAX,
        signature: vec![0; SignatureScheme::Secp256k1.signature_len()].into(),
        ..Default::default()
    };
    for i in 0..input_count {
        let address = PlatformAddress::P2pqkh([i as u8; 32]);
        transition
            .inputs
            .insert(address, (AddressNonce::MAX, Credits::MAX));
        transition.input_witnesses.push(
            AddressWitness::unsigned_placeholder(&address, Some(KeyType::SLH_DSA_SHA2_128S))
                .ok_or_else(|| {
                    PlatformWalletError::AddressOperation("unknown funding witness size".into())
                })?,
        );
    }
    let bytes = StateTransition::from(transition)
        .serialize_to_bytes()
        .map_err(|e| PlatformWalletError::AddressOperation(e.to_string()))?;
    let archive = archive_fee(ArchiveBytes::legacy(bytes.len() as u64), platform_version)
        .map_err(dash_sdk::Error::Protocol)?;
    floor
        .checked_add(archive)
        .ok_or(PlatformWalletError::InputSumOverflow)
}

/// The smallest lock for a funding submitted without a chosen fee increase.
pub(crate) fn minimum_address_funding_asset_lock_duffs(
    output_count: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<u64> {
    address_funding_fee_reserve(
        ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT,
        output_count,
        0,
        platform_version,
    )
    .map(ceil_credits_to_duffs)
}

fn ceil_credits_to_duffs(credits: Credits) -> u64 {
    credits / CREDITS_PER_DUFF + u64::from(!credits.is_multiple_of(CREDITS_PER_DUFF))
}

async fn validate_recipient_addresses(
    wallet: &PlatformAddressWallet,
    platform_account_index: u32,
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership<'_>,
) -> WalletResult<()> {
    validate_recipient_shape(addresses)?;

    let info = wallet.ledger.read().await.map_err(|_| {
        PlatformWalletError::WalletNotFound(format!(
            "Wallet {:?} not found in wallet manager",
            hex::encode(wallet.wallet_id)
        ))
    })?;
    let account = ChildIndex::new(platform_account_index)
        .ok()
        .and_then(|index| {
            info.core_wallet
                .platform_payment_managed_account_at_index(index)
        })
        .ok_or_else(|| {
            PlatformWalletError::AddressSync(format!(
                "No platform payment account at index {}",
                platform_account_index
            ))
        })?;

    let p2pqkh_book = wallet.p2pqkh_book();
    validate_recipient_map(
        addresses,
        ownership,
        platform_account_index,
        |address| match address {
            PlatformAddress::P2pkh(hash) => {
                account.contains_platform_address(&PlatformP2PKHAddress::new(*hash))
            }
            PlatformAddress::P2pqkh(hash) => p2pqkh_book
                .slot_of(hash)
                .is_some_and(|slot| slot.branch.account_index == platform_account_index),
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
        },
    )
}

fn validate_recipient_shape(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> WalletResult<()> {
    if addresses.is_empty() {
        return Err(PlatformWalletError::AddressOperation(
            "fund_from_asset_lock requires at least one recipient address".to_string(),
        ));
    }

    let none_count = addresses.values().filter(|v| v.is_none()).count();
    if none_count != 1 {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Exactly one address must have None balance (the funding recipient), found {}",
            none_count
        )));
    }

    for addr in addresses.keys() {
        if !funds_address_type(addr) {
            return Err(PlatformWalletError::AddressOperation(
                "Only P2PKH and P2PQKH addresses are supported".to_string(),
            ));
        }
    }

    Ok(())
}

/// Whether an asset lock funding pays addresses of the type of `address`.
pub(crate) fn funds_address_type(address: &PlatformAddress) -> bool {
    match address {
        PlatformAddress::P2pkh(_) | PlatformAddress::P2pqkh(_) => true,
        PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
    }
}

fn validate_recipient_map<F>(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership<'_>,
    platform_account_index: u32,
    is_owned: F,
) -> WalletResult<()>
where
    F: Fn(&PlatformAddress) -> bool,
{
    validate_recipient_shape(addresses)?;

    for (addr, amount) in addresses {
        let is_remainder = amount.is_none();
        let must_be_owned = is_remainder
            || match ownership {
                RecipientOwnership::AllOwned | RecipientOwnership::RefundOf(_) => true,
                RecipientOwnership::ExternalExplicitOutputs => false,
            };
        if must_be_owned && !is_owned(addr) {
            return Err(PlatformWalletError::AddressNotFound(if is_remainder {
                format!(
                    "Remainder (change) address {} does not belong to platform account index {}; \
                     the remainder output absorbs the asset lock's leftover value and must be \
                     owned by the sender",
                    addr, platform_account_index
                )
            } else {
                format!(
                    "Address {} does not belong to platform account index {}",
                    addr, platform_account_index
                )
            }));
        }
    }
    Ok(())
}

fn validate_address_infos_complete(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    address_infos: &AddressInfos,
) -> WalletResult<()> {
    let expected_recipient_count = addresses.len();
    if address_infos.is_empty() {
        return Err(PlatformWalletError::AddressSync(format!(
            "Address-funding ST succeeded but the proof returned no address infos \
             (expected {} recipient(s)); refusing to consume the asset lock with \
             no recorded credits",
            expected_recipient_count
        )));
    }

    let missing_recipients: Vec<String> = addresses
        .keys()
        .filter_map(|address| match address_infos.get(address) {
            Some(Some(_)) => None,
            _ => Some(format!("{address:?}")),
        })
        .collect();

    if !missing_recipients.is_empty() {
        return Err(PlatformWalletError::AddressSync(format!(
            "Address-funding ST succeeded but the proof omitted usable AddressInfo \
             for recipient(s): {}",
            missing_recipients.join(", ")
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests;
