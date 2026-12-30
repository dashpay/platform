//! The one classification of [`PlatformWalletError`]: every answer the wallet decides per variant
//! is read from the single match in [`PlatformWalletError::class`].

use crate::wallet::asset_lock::AssetLockCatchUpReport;

use super::{
    pending_batch_recovery_failure_payment_class, sdk_payment_delivery, PaymentDelivery,
    PlatformWalletError,
};

/// What the wallet decides about a failure from its variant and, where the variant's data decides,
/// from that data.
///
/// Built only by the constructors below. None of them makes a failure retryable unless its
/// delivery is [`PaymentDelivery::NotSent`], so a payment that may have left the wallet, or that
/// holds a lock, is never offered again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ErrorClass {
    delivery: PaymentDelivery,
    retryable: bool,
    refuses_resume: bool,
    catch_up_report: AssetLockCatchUpReport,
}

impl ErrorClass {
    /// The class of every failure with this delivery unless a builder below says otherwise: not
    /// retryable, no refusal of a resume, not reported by a catch-up pass.
    fn of_delivery(delivery: PaymentDelivery) -> Self {
        Self {
            delivery,
            retryable: false,
            refuses_resume: false,
            catch_up_report: AssetLockCatchUpReport::NotReported,
        }
    }

    fn not_sent() -> Self {
        Self::of_delivery(PaymentDelivery::NotSent)
    }

    fn maybe_sent() -> Self {
        Self::of_delivery(PaymentDelivery::MaybeSent)
    }

    fn lock_held(out_point: dashcore::OutPoint) -> Self {
        Self::of_delivery(PaymentDelivery::LockHeld(out_point))
    }

    /// Nothing was sent, and the same call may be run again.
    fn retryable() -> Self {
        Self::retryable_if(true)
    }

    /// Nothing was sent; the variant's data says whether the same call may be run again.
    fn retryable_if(retryable: bool) -> Self {
        Self {
            retryable,
            ..Self::not_sent()
        }
    }

    /// The class a boundary reports as a `(delivery, retryable)` pair.
    fn of_payment_class((delivery, retryable): (PaymentDelivery, bool)) -> Self {
        Self {
            retryable: retryable && delivery == PaymentDelivery::NotSent,
            ..Self::of_delivery(delivery)
        }
    }

    fn refusing_resume(self) -> Self {
        Self {
            refuses_resume: true,
            ..self
        }
    }

    fn reported(self, catch_up_report: AssetLockCatchUpReport) -> Self {
        Self {
            catch_up_report,
            ..self
        }
    }

    /// Whether the payment this error ended may have left the wallet.
    pub(crate) fn delivery(&self) -> PaymentDelivery {
        self.delivery
    }

    /// Whether a host may run the failed operation again.
    pub(crate) fn is_retryable(&self) -> bool {
        self.retryable
    }

    /// Whether the variant itself refuses the resume of a tracked asset lock. The reader asks the
    /// error a payment-class wrapper carries ([`PlatformWalletError::dispatched_source`]).
    pub(crate) fn refuses_resume(&self) -> bool {
        self.refuses_resume
    }

    /// How a host reports the variant itself as the failure of one asset-lock catch-up. The
    /// reader asks the error a payment-class wrapper carries
    /// ([`PlatformWalletError::dispatched_source`]).
    pub(crate) fn catch_up_report(&self) -> AssetLockCatchUpReport {
        self.catch_up_report
    }
}

impl PlatformWalletError {
    /// Every answer the wallet decides per variant: the payment's delivery
    /// ([`Self::payment_delivery`]), whether the call may be run again ([`Self::is_retryable`]),
    /// whether a resume of the tracked asset lock is refused, and how a catch-up pass reports the
    /// failure ([`AssetLockCatchUpReport::of_failure`]).
    ///
    /// The match has no wildcard arm: a new variant does not compile until it is classified here,
    /// once, for all four readers.
    pub(crate) fn class(&self) -> ErrorClass {
        use AssetLockCatchUpReport::{AfterPass, AfterPassLast, AtOnce};

        match self {
            // Nothing of this attempt left the wallet, and it is not a failure the same call gets
            // past by running again.
            Self::DocumentEraseBusy
            | Self::WalletCreation(_)
            | Self::PersisterRestore(_)
            | Self::AccountNotFound(_)
            | Self::WalletRemovedBeforeSend(_)
            | Self::PreparedPaymentAddressTaken(_)
            | Self::WalletAlreadyExists(_)
            | Self::IdentityAlreadyExists(_)
            | Self::IdentityNotFound(_)
            | Self::NoPrimaryIdentity
            | Self::NoUsableSigningKey { .. }
            | Self::InvitationNetworkMismatch { .. }
            | Self::ContactRequestNotFound(_)
            | Self::IdentityIndexNotSet(_)
            | Self::IdentityDiscoveryIncomplete { .. }
            | Self::DashpayReceivingAccountAlreadyExists { .. }
            | Self::DashpayExternalAccountAlreadyExists { .. }
            | Self::DashpayAccountBuild { .. }
            | Self::TransactionBroadcast(_)
            | Self::StaleReservation
            | Self::TransactionBuild(_)
            | Self::MessageSigningAddressInvalid { .. }
            | Self::MessageSigningMessageInvalid { .. }
            | Self::MessageSigningKeyUnavailable { .. }
            | Self::MessageSigningFailed { .. }
            | Self::CoreInsufficientFunds { .. }
            | Self::CorePooledInsufficientFunds { .. }
            | Self::CoreFundsAwaitingFinality { .. }
            | Self::NoSpendableInputs { .. }
            | Self::AssetLockInsufficientFunds { .. }
            | Self::AssetLockFeeAboveCeiling { .. }
            | Self::AddressFeeAboveLimit { .. }
            | Self::AssetLockFundsAwaitingFinality { .. }
            | Self::PrivateContactRequestNeedsPrivateReply(_)
            | Self::PublicContactRequestAlreadyDelivered(_)
            | Self::PrivateContactPaymentsNotRestored
            | Self::PrivateContactRecoveryUnsupported
            | Self::DpnsNameNotFound { .. }
            | Self::DecisionProposalNotFound { .. }
            | Self::ContractNotFound { .. }
            | Self::DocumentNotFound { .. }
            | Self::ContestedNameNotTradable { .. }
            | Self::InvalidParameter(_)
            | Self::MasternodeListUnavailable(_)
            | Self::OnlyOutputAddressesFunded { .. }
            | Self::OnlyDustInputs { .. }
            | Self::ChangeBelowMinimumOutput { .. }
            | Self::InputSumOverflow
            | Self::WithdrawalAmountOutOfRange { .. }
            | Self::AddressNotFound(_)
            // An addition to plan again from the identity as it is now.
            | Self::IdentityUpdateKeysAlreadyHeld { .. }
            | Self::WalletLocked
            | Self::SeedMismatch { .. }
            | Self::SeedBindingUnanswered { .. }
            | Self::ContactSyncUnreachable { .. }
            | Self::ContactInfoNotFullyReadable { .. }
            | Self::SpvAlreadyRunning
            | Self::NoWalletsConfigured
            | Self::SpvProcessRestartRequired(_)
            | Self::ShieldedNoUnspentNotes
            | Self::ShieldedInsufficientBalance { .. }
            // Another payment holds the notes: the same call meets the same refusal until a
            // shielded sync settles it.
            | Self::ShieldedBalanceHeld { .. }
            | Self::ShieldedPlanChanged { .. }
            | Self::ShieldedSpendTooManyNotes { .. }
            | Self::ShieldedWithdrawalAmountOutOfRange { .. }
            | Self::NetworkProtocolVersionUnsupported { .. }
            | Self::IdentityKeysNeedNewerSdkVersion { .. }
            | Self::NewIdentityKeysRefused(_)
            // The contract closes the type: the same create meets the same refusal.
            | Self::DocumentTypeClosedToNewDocuments { .. }
            // The same keys or limits meet the same refusal.
            | Self::IdentityKeysUpdateRefused(_)
            | Self::IdentityKeyDisableRefused(_)
            | Self::NewIdentityClassicalDashPayKeys { .. }
            | Self::IdentityFundingBelowMinimum { .. }
            // The same keys meet the same refusal.
            | Self::IdentityKeysNotDerivedAtSlot { .. }
            | Self::WalletRemovedBeforeKeysStored(_)
            // A storage backend to change.
            | Self::P2pqkhAddressStorageUnsupported
            | Self::PendingOperationStore(_)
            // Another payment blocks it: running it again now meets the same refusal, or would
            // pay twice.
            | Self::PendingOperationInProgress { .. }
            | Self::EarlierOperationExecuted { .. }
            // The earlier payment may have executed: the same request made again is not refused,
            // so the user checks the balance first, and a host does not run it again by itself.
            | Self::EarlierOperationUnattributed { .. }
            // The host's own refusal: the host knows whether it would refuse the call again.
            | Self::ShieldedDispatchRefused { .. }
            // Giving up on an operation is asked for once, by the user.
            | Self::PendingOperationNotAbandoned { .. }
            | Self::PlatformShieldCapacityExceeded { .. }
            | Self::ShieldedTipRecipientMismatch { .. }
            | Self::ContactCodeRecipientMismatch { .. }
            // The same tip meets the same refusal until the name, its profile
            // or the reviewed recipient changes.
            | Self::ShieldedTipNameNotFound { .. }
            | Self::ShieldedTipNoShieldedAddress { .. }
            | Self::ShieldedTipRecipientChanged
            | Self::ShieldedSyncFailed(_)
            | Self::ShieldedTreeUpdateFailed(_)
            | Self::ShieldedKeyDerivation(_)
            | Self::ShieldedNotBound
            // Another keyset to pass: the same one meets the same refusal.
            | Self::ShieldedKeysetMismatch { .. }
            | Self::PendingBatchStoreUnavailable
            | Self::ShieldedTooManyNotes { .. }
            | Self::ShieldedProtocolVersionMismatch { .. }
            | Self::TokenShieldedPoolDisabled { .. }
            | Self::TokenMintToPoolNotPermitted { .. }
            | Self::TokenBurnFromPoolNotPermitted { .. }
            | Self::TokenShieldedInsufficientBalance { .. }
            | Self::MasternodeVotingKeyNotInWallet { .. }
            | Self::KeyExchangeNoShieldedFunds { .. }
            // A key to add, an identity that does not exist, an exchange to use, a wallet
            // fault.
            | Self::KeyExchangeSecretNotReopened { .. }
            | Self::KeyExchangeSigningKeyMissing { .. }
            | Self::KeyExchangeRecipientKeyMissing { .. }
            | Self::KeyExchangeRecipientNotFound { .. }
            | Self::KeyExchangeSameIdentity
            | Self::KeyExchangeAlreadyEstablished { .. }
            | Self::KeyExchangeNotSealed(_)
            | Self::KeyExchangeSigningKeyNotHeld { .. }
            | Self::KeyExchangeSigningTurnedOff { .. }
            // No version is left for another request to the contact.
            | Self::KeyExchangeRequestsUsedUp { .. } => ErrorClass::not_sent(),
            // A request another payment blocks: nothing was sent, but running it again meets the
            // same refusal, so the host waits for the earlier payment to settle.
            Self::InputMidBroadcast { .. }
            | Self::PrivateContactRequestPending(_)
            | Self::ShieldedIdentityDebitPending { .. }
            | Self::ShieldedTipPending
            | Self::ShieldedRecoveryCorrupted { .. }
            | Self::ShieldedRecoveryKeysRequired { .. }
            | Self::TokenShieldedPoolSpendPending { .. }
            | Self::KeyExchangePending { .. } => ErrorClass::not_sent(),
            // Nothing was sent, and the same call can get past the failure by running again.
            Self::IdentityBalanceUnavailable(_)
            | Self::InvitationNotReady(_)
            | Self::IdentityLookupFailed { .. }
            | Self::PrivateContactStoreNotRead(_)
            | Self::BalanceHistoryInconsistentHeights { .. }
            | Self::ShieldedBroadcastFailed(_)
            | Self::ShieldedBalanceBusy
            | Self::PlatformAddressStateBusy
            | Self::ShieldedSpendNotExecuted { .. }
            | Self::ShutdownIncomplete(_)
            | Self::ShieldedMerkleWitnessUnavailable(_)
            | Self::ShieldedNoRecordedAnchor(_)
            | Self::TokenConfigurationUnavailable { .. }
            | Self::KeyExchangeSecretNotYetReopened { .. }
            | Self::KeyExchangeNotKept { .. }
            | Self::KeyExchangeProofStale { .. }
            | Self::KeyExchangeScanBehind { .. }
            | Self::KeyExchangeShieldedBalanceNotKnown { .. }
            | Self::KeyExchangeKeyNoLongerInForce { .. }
            | Self::KeyExchangeSigningCutOffRefreshFailed { .. }
            | Self::KeyExchangeSigningCutOffStale { .. } => ErrorClass::retryable(),
            // The payment may have left the wallet, or not every producer of the variant proves it
            // did not.
            Self::WalletNotFound(_)
            | Self::InvalidIdentityData(_)
            | Self::InvitationClaimedByThisWallet { .. }
            | Self::InvitationAlreadyClaimed { .. }
            | Self::InvitationVoucherTooSmall { .. }
            | Self::Persistence(_)
            | Self::AssetLockTransaction(_)
            | Self::AssetLockProofWait(_)
            | Self::PublicContactRequestUnconfirmed(_)
            | Self::DocumentNotForSale { .. }
            | Self::DocumentPriceChanged { .. }
            | Self::InsufficientIdentityCredits { .. }
            | Self::AddressNonceMismatch { .. }
            | Self::AddressSync(_)
            | Self::AddressOperation(_)
            | Self::KeyDerivation(_)
            | Self::SpvError(_)
            | Self::QuorumHistoryNotCovered(_)
            | Self::QuorumNotVerified { .. }
            | Self::TokenError(_)
            | Self::AssetLockExpired(_)
            | Self::ShieldedBuildError(_)
            | Self::ShieldedBroadcastMaybeDelivered(_)
            | Self::ShieldedBroadcastUnconfirmed { .. }
            | Self::ShieldedIdentityCreateInputsConsumed { .. }
            | Self::ShieldedSpendUnconfirmed { .. }
            | Self::MasternodeWithdrawalUnconfirmed { .. }
            | Self::ShieldedStoreError(_) => ErrorClass::maybe_sent(),
            // A lock no resume pays, refused before anything was sent.
            Self::AssetLockNotTracked(_)
            // The assignment of a recipient to a lock Platform may already have used, refused
            // without the caller's acknowledgement: an assignment sends nothing, and the same
            // one meets the same refusal (the one made with the acknowledgement is another
            // request).
            | Self::AssetLockConsumptionUnknown(_)
            | Self::AssetLockFundingMismatch { .. }
            // An unbound top-up lock that records no recipient: no resume pays it until one is
            // assigned, and nothing was submitted.
            | Self::AssetLockRecipientUnknown(_)
            // A registration lock resumed for another slot: the role check's refusal, as for
            // another funding family. The same slot meets the same refusal.
            | Self::AssetLockRegistrationSlotMismatch { .. } => {
                ErrorClass::not_sent().refusing_resume()
            }
            Self::AssetLockAlreadyConsumed(_) => ErrorClass::maybe_sent().refusing_resume(),
            // A build whose row could not be made durable: removed, inputs released, never sent,
            // so no resume pays it. A new call builds another and cannot pay twice, but gets past
            // the store's refusal only when that was transient.
            Self::AssetLockAbandonedBeforeSend { retryable, .. } => {
                ErrorClass::retryable_if(*retryable).refusing_resume()
            }
            // A double-spend verdict: the reason the lock is stuck, shown as soon as it arrives.
            Self::AssetLockInputConflict { .. } => {
                ErrorClass::not_sent().refusing_resume().reported(AtOnce)
            }
            Self::AssetLockInputContested { out_point, .. } => {
                ErrorClass::lock_held(*out_point).reported(AtOnce)
            }
            // The lock is over the input cap and is never re-sent: the row will not complete, and
            // the report is how the host learns it.
            Self::AssetLockTooManyInputs { resumed: false, .. } => {
                ErrorClass::not_sent().refusing_resume().reported(AfterPass)
            }
            Self::AssetLockTooManyInputs { resumed: true, .. } => {
                ErrorClass::maybe_sent().refusing_resume().reported(AfterPass)
            }
            // The lock could not be sent again, or was sent with no answer (no peers after the
            // readiness wait, a re-broadcast refused before dispatch); an earlier attempt may be
            // on the network.
            Self::TransactionBroadcastUnconfirmed(_) => {
                ErrorClass::maybe_sent().reported(AfterPassLast)
            }
            // The payment holds this tracked asset lock and goes on by resuming it.
            // `FinalityTimeout` is the ordinary end of a catch-up (the proof wait reached its
            // deadline: SPV has not reached the funding block, the chain lock has not fired), so
            // it is not reported.
            Self::FinalityTimeout(out_point)
            | Self::AssetLockRecipientMismatch { out_point, .. }
            | Self::AssetLockIdentityRecipientMismatch { out_point, .. }
            | Self::AssetLockPlatformAddressRecipientMismatch { out_point, .. }
            // A bound top-up whose identity the wallet has not loaded yet: nothing was
            // submitted, and the resume goes on once it is.
            | Self::AssetLockIdentityNotLoaded { out_point, .. } => {
                ErrorClass::lock_held(*out_point)
            }
            // Resuming the earlier top-up pays the same identity. Without one to resume the caller
            // acknowledges the locks first, so the same call meets the same refusal.
            Self::UnfinishedAssetLocks {
                top_up_to_resume: Some(out_point),
                ..
            } => ErrorClass::lock_held(*out_point),
            Self::UnfinishedAssetLocks {
                top_up_to_resume: None,
                ..
            }
            // Only the acknowledgement is refused: the lock itself can still be resumed.
            | Self::UnfinishedAssetLockNotNamed(_) => ErrorClass::not_sent(),
            Self::AssetLockNotChainLocked {
                after_broadcast: false,
                ..
            } => ErrorClass::retryable(),
            Self::AssetLockNotChainLocked {
                after_broadcast: true,
                ..
            } => ErrorClass::maybe_sent(),
            Self::InvitationKeysAlreadyRegistered {
                rejection: None, ..
            } => ErrorClass::not_sent(),
            Self::InvitationKeysAlreadyRegistered {
                rejection: Some(_), ..
            } => ErrorClass::maybe_sent(),
            // A recipient with keys left unread at the wallet's bound reads the same again.
            Self::KeyExchangeRecipientKeysUnsettled { more_keys, .. } => {
                ErrorClass::retryable_if(!more_keys)
            }
            // Retryable only when the store allows the same call again.
            Self::PersisterLoad(source) | Self::PersisterStore(source) => {
                ErrorClass::retryable_if(source.is_reissuable())
            }
            Self::Sdk(source) | Self::TokenOperationFailed { source, .. } => {
                ErrorClass::of_delivery(sdk_payment_delivery(source))
            }
            Self::PendingBatchResolution(_) => {
                ErrorClass::of_payment_class(pending_batch_recovery_failure_payment_class())
            }
            Self::PaymentAlreadyDispatched {
                held_lock: Some(out_point),
                ..
            } => ErrorClass::lock_held(*out_point),
            Self::PaymentAlreadyDispatched {
                held_lock: None, ..
            } => ErrorClass::maybe_sent(),
            Self::RefusedBeforeDispatch { .. } => ErrorClass::not_sent(),
        }
    }
}
