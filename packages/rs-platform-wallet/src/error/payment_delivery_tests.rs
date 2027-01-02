use super::*;

use crate::changeset::PlatformAddressRecipients;
use crate::test_support::prelude::*;

use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationSkipStatus;

fn out_point() -> dashcore::OutPoint {
    dashcore::OutPoint::new(dashcore::Txid::from_byte_array([3; 32]), 1)
}

fn id() -> Identifier {
    Identifier::from([1; 32])
}

fn persistence() -> PersistenceError {
    PersistenceError::LockPoisoned
}

fn sdk_generic() -> dash_sdk::Error {
    dash_sdk::Error::Generic("transport".into())
}

const VARIANT_COUNT: usize = 201;

fn ordinal(error: &PlatformWalletError) -> usize {
    use PlatformWalletError as E;
    match error {
        E::WalletCreation(_) => 0,
        E::PersisterLoad(_) => 1,
        E::PersisterStore(_) => 2,
        E::PersisterRestore(_) => 4,
        E::WalletNotFound(_) => 5,
        E::AccountNotFound(_) => 6,
        E::WalletRemovedBeforeSend(_) => 7,
        E::PreparedPaymentAddressTaken(_) => 8,
        E::WalletAlreadyExists(_) => 9,
        E::IdentityAlreadyExists(_) => 10,
        E::IdentityNotFound(_) => 11,
        E::IdentityBalanceUnavailable(_) => 12,
        E::NoPrimaryIdentity => 13,
        E::InvalidIdentityData(_) => 14,
        E::InvitationNetworkMismatch { .. } => 15,
        E::Persistence(_) => 16,
        E::ContactRequestNotFound(_) => 17,
        E::IdentityIndexNotSet(_) => 18,
        E::IdentityDiscoveryIncomplete { .. } => 19,
        E::DashpayReceivingAccountAlreadyExists { .. } => 20,
        E::DashpayExternalAccountAlreadyExists { .. } => 21,
        E::AssetLockTransaction(_) => 22,
        E::TransactionBroadcast(_) => 23,
        E::TransactionBroadcastUnconfirmed(_) => 24,
        E::StaleReservation => 25,
        E::TransactionBuild(_) => 26,
        E::InputMidBroadcast { .. } => 27,
        E::MessageSigningAddressInvalid { .. } => 28,
        E::MessageSigningMessageInvalid { .. } => 29,
        E::MessageSigningKeyUnavailable { .. } => 30,
        E::MessageSigningFailed { .. } => 31,
        E::CoreInsufficientFunds { .. } => 32,
        E::CorePooledInsufficientFunds { .. } => 33,
        E::NoSpendableInputs { .. } => 34,
        E::AssetLockProofWait(_) => 35,
        E::AssetLockNotTracked(_) => 36,
        E::AssetLockAlreadyConsumed(_) => 37,
        E::AssetLockFundingMismatch { .. } => 38,
        E::AssetLockInputConflict { .. } => 39,
        E::AssetLockInputContested { .. } => 40,
        E::AssetLockInsufficientFunds { .. } => 41,
        E::AssetLockFundsAwaitingFinality { .. } => 42,
        E::AssetLockTooManyInputs { .. } => 43,
        E::AssetLockRecipientMismatch { .. } => 44,
        E::Sdk(_) => 45,
        E::PrivateContactRequestNeedsPrivateReply(_) => 46,
        E::PrivateContactRequestPending(_) => 47,
        E::PublicContactRequestUnconfirmed(_) => 48,
        E::PrivateContactStoreNotRead(_) => 49,
        E::PrivateContactPaymentsNotRestored => 50,
        E::PrivateContactRecoveryUnsupported => 51,
        E::DpnsNameNotFound { .. } => 52,
        E::DecisionProposalNotFound { .. } => 53,
        E::DocumentNotForSale { .. } => 54,
        E::DocumentPriceChanged { .. } => 55,
        E::InsufficientIdentityCredits { .. } => 56,
        E::ContestedNameNotTradable { .. } => 57,
        E::AddressNonceMismatch { .. } => 58,
        E::AddressSync(_) => 59,
        E::AddressOperation(_) => 60,
        E::InvalidParameter(_) => 61,
        E::MasternodeListUnavailable(_) => 62,
        E::OnlyOutputAddressesFunded { .. } => 63,
        E::OnlyDustInputs { .. } => 64,
        E::ChangeBelowMinimumOutput { .. } => 65,
        E::InputSumOverflow => 66,
        E::AddressNotFound(_) => 67,
        E::KeyDerivation(_) => 68,
        E::WalletLocked => 69,
        E::SeedMismatch { .. } => 70,
        E::SeedBindingUnanswered { .. } => 71,
        E::ContactSyncUnreachable { .. } => 72,
        E::SpvAlreadyRunning => 73,
        E::NoWalletsConfigured => 74,
        E::SpvError(_) => 75,
        E::QuorumNotVerified { .. } => 76,
        E::SpvProcessRestartRequired(_) => 77,
        E::TokenError(_) => 78,
        E::TokenOperationFailed { .. } => 79,
        E::FinalityTimeout(_) => 80,
        E::AssetLockExpired(_) => 81,
        E::AssetLockNotChainLocked { .. } => 82,
        E::ShieldedNoUnspentNotes => 83,
        E::ShieldedInsufficientBalance { .. } => 84,
        E::PlatformShieldCapacityExceeded { .. } => 85,
        E::ShieldedBuildError(_) => 86,
        E::ShieldedBroadcastFailed(_) => 87,
        E::ShieldedBroadcastMaybeDelivered(_) => 88,
        E::ShieldedBroadcastUnconfirmed { .. } => 89,
        E::ShieldedIdentityDebitPending { .. } => 90,
        E::ShieldedRecoveryCorrupted { .. } => 91,
        E::ShieldedRecoveryKeysRequired { .. } => 92,
        E::ShieldedSpendUnconfirmed { .. } => 93,
        E::MasternodeWithdrawalUnconfirmed { .. } => 94,
        E::ShieldedSyncFailed(_) => 95,
        E::ShutdownIncomplete(_) => 96,
        E::ShieldedTreeUpdateFailed(_) => 97,
        E::ShieldedStoreError(_) => 98,
        E::ShieldedMerkleWitnessUnavailable(_) => 99,
        E::ShieldedNoRecordedAnchor(_) => 100,
        E::ShieldedKeyDerivation(_) => 101,
        E::ShieldedNotBound => 102,
        E::DocumentEraseBusy => 103,
        E::PaymentAlreadyDispatched { .. } => 104,
        E::IdentityLookupFailed { .. } => 105,
        E::RefusedBeforeDispatch { .. } => 106,
        E::DashpayAccountBuild { .. } => 107,
        E::ContractNotFound { .. } => 108,
        E::DocumentNotFound { .. } => 109,
        E::BalanceHistoryInconsistentHeights { .. } => 110,
        E::ShieldedTipPending => 111,
        E::ShieldedBalanceBusy => 112,
        E::ShieldedTipRecipientMismatch { .. } => 113,
        E::ShieldedSpendNotExecuted { .. } => 114,
        E::ShieldedTooManyNotes { .. } => 115,
        E::ShieldedProtocolVersionMismatch { .. } => 116,
        E::TokenShieldedPoolDisabled { .. } => 117,
        E::TokenConfigurationUnavailable { .. } => 118,
        E::TokenShieldedInsufficientBalance { .. } => 119,
        E::TokenShieldedPoolSpendPending { .. } => 120,
        E::KeyExchangeSigningCutOffStale { .. } => 121,
        E::InvitationClaimedByThisWallet { .. } => 122,
        E::InvitationAlreadyClaimed { .. } => 123,
        E::InvitationKeysAlreadyRegistered { .. } => 124,
        E::InvitationNotReady(_) => 125,
        E::ShieldedPlanChanged { .. } => 126,
        E::ShieldedSpendTooManyNotes { .. } => 127,
        E::ShieldedWithdrawalAmountOutOfRange { .. } => 128,
        E::NetworkProtocolVersionUnsupported { .. } => 129,
        E::MasternodeVotingKeyNotInWallet { .. } => 130,
        E::WithdrawalAmountOutOfRange { .. } => 131,
        E::ShieldedIdentityCreateInputsConsumed { .. } => 132,
        E::NoUsableSigningKey { .. } => 133,
        E::AssetLockFeeAboveCeiling { .. } => 134,
        E::PlatformAddressStateBusy => 135,
        E::TokenMintToPoolNotPermitted { .. } => 136,
        E::IdentityKeysNeedNewerSdkVersion { .. } => 137,
        E::IdentityFundingBelowMinimum { .. } => 138,
        E::WalletRemovedBeforeKeysStored(_) => 139,
        E::CoreFundsAwaitingFinality { .. } => 140,
        E::TokenBurnFromPoolNotPermitted { .. } => 141,
        E::P2pqkhAddressStorageUnsupported => 142,
        E::KeyExchangeNoShieldedFunds { .. } => 143,
        E::KeyExchangeSigningKeyMissing { .. } => 144,
        E::IdentityUpdateKeysAlreadyHeld { .. } => 145,
        E::NewIdentityClassicalDashPayKeys { .. } => 146,
        E::KeyExchangeSecretNotReopened { .. } => 147,
        E::KeyExchangeSecretNotYetReopened { .. } => 148,
        E::KeyExchangeNotKept { .. } => 149,
        E::KeyExchangeRecipientKeyMissing { .. } => 150,
        E::KeyExchangeRecipientNotFound { .. } => 151,
        E::KeyExchangeRecipientKeysUnsettled { .. } => 152,
        E::KeyExchangeProofStale { .. } => 153,
        E::KeyExchangeSameIdentity => 154,
        E::KeyExchangePending { .. } => 155,
        E::KeyExchangeAlreadyEstablished { .. } => 156,
        E::KeyExchangeScanBehind { .. } => 157,
        E::KeyExchangeNotSealed(_) => 158,
        E::KeyExchangeSigningKeyNotHeld { .. } => 159,
        E::KeyExchangeShieldedBalanceNotKnown { .. } => 160,
        E::KeyExchangeKeyNoLongerInForce { .. } => 161,
        E::AssetLockAbandonedBeforeSend { .. } => 162,
        E::AssetLockIdentityRecipientMismatch { .. } => 163,
        E::AssetLockRecipientUnknown(_) => 164,
        E::AssetLockConsumptionUnknown(_) => 165,
        E::AssetLockIdentityNotLoaded { .. } => 166,
        E::PendingBatchStoreUnavailable => 167,
        E::PendingOperationStore(_) => 168,
        E::PendingBatchResolution(_) => 169,
        E::PendingOperationInProgress { .. } => 170,
        E::EarlierOperationExecuted { .. } => 171,
        E::AssetLockRegistrationSlotMismatch { .. } => 172,
        E::IdentityKeysNotDerivedAtSlot { .. } => 173,
        E::PendingOperationNotAbandoned { .. } => 174,
        E::AddressFeeAboveLimit { .. } => 175,
        E::KeyExchangeSigningTurnedOff { .. } => 176,
        E::InvitationVoucherTooSmall { .. } => 177,
        E::NewIdentityKeysRefused(_) => 178,
        E::DocumentTypeClosedToNewDocuments { .. } => 179,
        E::IdentityKeysUpdateRefused(_) => 180,
        E::ShieldedTipNameNotFound { .. } => 181,
        E::ShieldedTipNoShieldedAddress { .. } => 182,
        E::ShieldedTipRecipientChanged => 3,
        E::AssetLockPlatformAddressRecipientMismatch { .. } => 183,
        E::KeyExchangeSigningCutOffRefreshFailed { .. } => 184,
        E::QuorumHistoryNotCovered(_) => 185,
        E::KeyExchangeRequestsUsedUp { .. } => 186,
        E::ContactInfoNotFullyReadable { .. } => 187,
        E::ContactCodeRecipientMismatch { .. } => 188,
        E::IdentityKeyDisableRefused(_) => 189,
        E::ShieldedBalanceHeld { .. } => 190,
        E::ShieldedDispatchRefused { .. } => 191,
        E::ShieldedKeysetMismatch { .. } => 192,
        E::PublicContactRequestAlreadyDelivered(_) => 193,
        E::UnfinishedAssetLocks { .. } => 194,
        E::EarlierOperationUnattributed { .. } => 195,
        E::UnfinishedAssetLockNotNamed(_) => 196,
        E::TransactionSuperseded { .. } => 197,
        E::ShieldedTransferUnresolved => 198,
        E::FinalityWaitCancelled(_) => 199,
        E::EarlierAssetLocksUsed { .. } => 200,
    }
}

/// One row at least for every variant, with the delivery class it has. The tests of the other
/// per-variant answers (resume refusal, stuck lock reason) run over the same rows.
pub(crate) fn table() -> Vec<(PlatformWalletError, PaymentDelivery)> {
    use PaymentDelivery::{LockHeld, MaybeSent, NotSent};
    use PlatformWalletError as E;

    let s = || "x".to_string();
    vec![
        (E::WalletCreation(s()), NotSent),
        (E::PersisterLoad(persistence()), NotSent),
        (E::PersisterStore(persistence()), NotSent),
        (E::PersisterRestore(Box::new(E::WalletLocked)), NotSent),
        (E::WalletNotFound(s()), MaybeSent),
        (E::AccountNotFound(s()), NotSent),
        (
            E::DashpayAccountBuild {
                account_type: key_wallet::AccountType::CoinJoin {
                    index: key_wallet::ChildIndex::ZERO,
                },
                source: key_wallet::Error::KeyError(s()),
            },
            NotSent,
        ),
        (E::WalletRemovedBeforeSend(s()), NotSent),
        (E::WalletRemovedBeforeKeysStored(s()), NotSent),
        (E::P2pqkhAddressStorageUnsupported, NotSent),
        (E::PendingOperationStore(s()), NotSent),
        (E::PendingOperationInProgress { operation: s() }, NotSent),
        (E::EarlierOperationExecuted { operation: s() }, NotSent),
        (E::EarlierOperationUnattributed { operation: s() }, NotSent),
        (
            E::PendingOperationNotAbandoned {
                operation: s(),
                reason: s(),
            },
            NotSent,
        ),
        (
            E::IdentityUpdateKeysAlreadyHeld {
                identity_id: Identifier::default(),
                key_ids: vec![4],
            },
            NotSent,
        ),
        (
            E::IdentityKeysNeedNewerSdkVersion {
                sdk_version: 15,
                network_version: 16,
                active_from: 16,
            },
            NotSent,
        ),
        (E::NewIdentityKeysRefused(s()), NotSent),
        (E::IdentityKeysUpdateRefused(s()), NotSent),
        (
            E::IdentityKeyDisableRefused(KeyDisableRefusal::LastTransferKey { key_id: 3 }),
            NotSent,
        ),
        (
            E::DocumentTypeClosedToNewDocuments {
                contract_id: id(),
                document_type_name: s(),
            },
            NotSent,
        ),
        (
            E::NewIdentityClassicalDashPayKeys {
                key_ids: vec![4, 5],
                network_version: 16,
            },
            NotSent,
        ),
        (
            E::IdentityFundingBelowMinimum {
                funding_duffs: 1,
                minimum_duffs: 2,
            },
            NotSent,
        ),
        (
            E::AssetLockRegistrationSlotMismatch {
                out_point: out_point(),
                recorded_identity_index: 0,
                requested_identity_index: 1,
            },
            NotSent,
        ),
        (
            E::IdentityKeysNotDerivedAtSlot {
                out_point: out_point(),
                identity_index: 0,
                key_ids: vec![1],
            },
            NotSent,
        ),
        (E::PreparedPaymentAddressTaken(s()), NotSent),
        (E::WalletAlreadyExists(s()), NotSent),
        (E::IdentityAlreadyExists(id()), NotSent),
        (E::IdentityNotFound(id()), NotSent),
        (E::IdentityBalanceUnavailable(id()), NotSent),
        (
            E::IdentityLookupFailed {
                identity_id: id(),
                source: dash_sdk::Error::Generic("lookup".into()),
            },
            NotSent,
        ),
        (E::NoPrimaryIdentity, NotSent),
        (E::InvalidIdentityData(s()), MaybeSent),
        (
            E::NoUsableSigningKey {
                identity_id: id(),
                purposes: vec![Purpose::AUTHENTICATION],
                security_levels: vec![SecurityLevel::CRITICAL],
                key_types: vec![KeyType::ECDSA_SECP256K1],
                transition: s(),
            },
            NotSent,
        ),
        (
            E::InvitationNetworkMismatch {
                invitation: Network::Testnet,
                wallet: Network::Mainnet,
            },
            NotSent,
        ),
        (E::Persistence(s()), MaybeSent),
        (E::ContactRequestNotFound(id()), NotSent),
        (E::IdentityIndexNotSet(id()), NotSent),
        (
            E::IdentityDiscoveryIncomplete {
                start_index: 0,
                probed: 1,
                failed_probes: 1,
                source: Box::new(sdk_generic()),
            },
            NotSent,
        ),
        (
            E::DashpayReceivingAccountAlreadyExists {
                identity: id(),
                contact: id(),
                network: Network::Testnet,
                account_index: 0,
            },
            NotSent,
        ),
        (
            E::DashpayExternalAccountAlreadyExists {
                identity: id(),
                contact: id(),
                network: Network::Testnet,
                account_index: 0,
            },
            NotSent,
        ),
        (E::AssetLockTransaction(s()), MaybeSent),
        (E::TransactionBroadcast(s()), NotSent),
        (
            E::TransactionSuperseded {
                txid: dashcore::Txid::from_byte_array([3; 32]),
                by: dashcore::Txid::from_byte_array([4; 32]),
            },
            NotSent,
        ),
        (E::TransactionBroadcastUnconfirmed(s()), MaybeSent),
        (E::StaleReservation, NotSent),
        (E::TransactionBuild(s()), NotSent),
        (
            E::InputMidBroadcast {
                outpoint: out_point(),
            },
            NotSent,
        ),
        (
            E::MessageSigningAddressInvalid {
                address: s(),
                reason: s(),
            },
            NotSent,
        ),
        (
            E::MessageSigningMessageInvalid {
                address: s(),
                reason: s(),
            },
            NotSent,
        ),
        (E::MessageSigningKeyUnavailable { address: s() }, NotSent),
        (
            E::MessageSigningFailed {
                address: s(),
                reason: s(),
            },
            NotSent,
        ),
        (
            E::CoreInsufficientFunds {
                account_type: AccountTypePreference::BIP44,
                account_index: 0,
                available: Some(1),
                required: Some(2),
            },
            NotSent,
        ),
        (
            E::CorePooledInsufficientFunds {
                sources: vec![AccountTypePreference::BIP44],
                available: None,
                required: None,
            },
            NotSent,
        ),
        (E::CoreFundsAwaitingFinality { waiting: 1 }, NotSent),
        (
            E::NoSpendableInputs {
                account_type: StandardAccountType::BIP44Account,
                account_index: 0,
                context: s(),
            },
            NotSent,
        ),
        (E::AssetLockProofWait(s()), MaybeSent),
        (E::AssetLockNotTracked(out_point()), NotSent),
        (E::AssetLockAlreadyConsumed(out_point()), MaybeSent),
        (
            E::AssetLockFundingMismatch {
                out_point: out_point(),
                expected_funding_type: AssetLockFundingType::IdentityRegistration,
                expected_identity_index: 0,
                actual_funding_type: AssetLockFundingType::IdentityTopUp,
                actual_identity_index: 1,
            },
            NotSent,
        ),
        (
            E::AssetLockInputConflict {
                out_point: out_point(),
                input: out_point(),
                spent_by: dashcore::Txid::from_byte_array([4; 32]),
                height: Some(5),
            },
            NotSent,
        ),
        (
            E::AssetLockInputContested {
                out_point: out_point(),
                input: out_point(),
                spent_by: dashcore::Txid::from_byte_array([4; 32]),
                height: None,
            },
            LockHeld(out_point()),
        ),
        (
            E::AssetLockInsufficientFunds {
                available: 1,
                required: 2,
            },
            NotSent,
        ),
        (E::AssetLockFundsAwaitingFinality { waiting: 1 }, NotSent),
        (
            E::AssetLockFeeAboveCeiling {
                fee_duffs: 2,
                max_fee_duffs: 1,
            },
            NotSent,
        ),
        (
            E::AddressFeeAboveLimit {
                fee_credits: 2,
                max_fee_credits: 1,
            },
            NotSent,
        ),
        (
            E::AssetLockTooManyInputs {
                count: 101,
                max: 100,
                resumed: false,
            },
            NotSent,
        ),
        (
            E::AssetLockTooManyInputs {
                count: 101,
                max: 100,
                resumed: true,
            },
            MaybeSent,
        ),
        (
            E::PaymentAlreadyDispatched {
                held_lock: Some(out_point()),
                source: Box::new(E::Sdk(sdk_generic())),
            },
            LockHeld(out_point()),
        ),
        (
            E::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(E::AssetLockInsufficientFunds {
                    available: 1,
                    required: 2,
                }),
            },
            MaybeSent,
        ),
        (
            E::AssetLockRecipientMismatch {
                out_point: out_point(),
                recorded: [1; 43],
                requested: [2; 43],
            },
            LockHeld(out_point()),
        ),
        (
            E::AssetLockAbandonedBeforeSend {
                out_point: out_point(),
                reason: s(),
                retryable: false,
            },
            NotSent,
        ),
        (
            E::AssetLockIdentityRecipientMismatch {
                out_point: out_point(),
                recorded: Identifier::from([1; 32]),
                requested: Identifier::from([2; 32]),
            },
            LockHeld(out_point()),
        ),
        (
            E::AssetLockPlatformAddressRecipientMismatch {
                out_point: out_point(),
                recorded: Box::new(
                    PlatformAddressRecipients::new(
                        [(PlatformAddress::P2pkh([3; 20]), None)].into(),
                    )
                    .expect("one remainder recipient"),
                ),
            },
            LockHeld(out_point()),
        ),
        (
            E::UnfinishedAssetLocks {
                out_points: vec![out_point()],
                top_up_to_resume: Some(out_point()),
            },
            LockHeld(out_point()),
        ),
        (
            E::UnfinishedAssetLocks {
                out_points: vec![out_point()],
                top_up_to_resume: None,
            },
            NotSent,
        ),
        (E::UnfinishedAssetLockNotNamed(out_point()), NotSent),
        (
            E::EarlierAssetLocksUsed {
                out_points: vec![out_point()],
            },
            NotSent,
        ),
        (E::AssetLockRecipientUnknown(out_point()), NotSent),
        (E::AssetLockConsumptionUnknown(out_point()), NotSent),
        (
            E::AssetLockIdentityNotLoaded {
                out_point: out_point(),
                identity_index: 0,
            },
            LockHeld(out_point()),
        ),
        (
            E::RefusedBeforeDispatch {
                source: Box::new(E::Sdk(sdk_generic())),
            },
            NotSent,
        ),
        (E::Sdk(sdk_generic()), MaybeSent),
        (
            E::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                sdk_generic(),
            ))),
            MaybeSent,
        ),
        (
            E::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(
                format!("{SIGNER_KEY_UNAVAILABLE_PREFIX}no key"),
            ))),
            NotSent,
        ),
        (
            E::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                method: "get_contract_fee_pots",
                required: 15,
                feature: None,
                network: 14,
                pinned: false,
                cause: None,
            }),
            NotSent,
        ),
        (E::PrivateContactRequestNeedsPrivateReply(id()), NotSent),
        (E::PrivateContactRequestPending(id()), NotSent),
        (E::PublicContactRequestUnconfirmed(id()), MaybeSent),
        (E::PublicContactRequestAlreadyDelivered(id()), NotSent),
        (E::PrivateContactStoreNotRead(id()), NotSent),
        (E::PrivateContactPaymentsNotRestored, NotSent),
        (E::PrivateContactRecoveryUnsupported, NotSent),
        (E::DpnsNameNotFound { name: s() }, NotSent),
        (E::DecisionProposalNotFound { proposal_id: id() }, NotSent),
        (E::DocumentNotForSale { document_id: id() }, MaybeSent),
        (
            E::DocumentPriceChanged {
                document_id: id(),
                expected: 1,
                actual: 2,
            },
            MaybeSent,
        ),
        (
            E::InsufficientIdentityCredits {
                identity_id: id(),
                required: 2,
                available: 1,
            },
            MaybeSent,
        ),
        (
            E::ContestedNameNotTradable {
                label: s(),
                ends_at_ms: 0,
            },
            NotSent,
        ),
        (
            E::AddressNonceMismatch {
                address: PlatformAddress::P2pkh([7; 20]),
                provided_nonce: 1,
                expected_nonce: 2,
            },
            MaybeSent,
        ),
        (E::AddressSync(s()), MaybeSent),
        (E::AddressOperation(s()), MaybeSent),
        (E::InvalidParameter(s()), NotSent),
        (
            E::MasternodeListUnavailable(MasternodeListNotCurrentError::Syncing),
            NotSent,
        ),
        (
            E::OnlyOutputAddressesFunded {
                funded_outputs: vec![PlatformAddress::P2pkh([7; 20])],
                sub_min_count: 1,
                sub_min_aggregate: 1,
                min_input_amount: 2,
            },
            NotSent,
        ),
        (
            E::OnlyDustInputs {
                sub_min_count: 1,
                sub_min_aggregate: 1,
                min_input_amount: 2,
            },
            NotSent,
        ),
        (
            E::ChangeBelowMinimumOutput {
                change_amount: 1,
                min_output_amount: 2,
            },
            NotSent,
        ),
        (E::InputSumOverflow, NotSent),
        (E::AddressNotFound(s()), NotSent),
        (E::KeyDerivation(s()), MaybeSent),
        (E::WalletLocked, NotSent),
        (E::SeedMismatch { wallet_id: s() }, NotSent),
        (E::SeedBindingUnanswered { wallet_id: s() }, NotSent),
        (E::ContactSyncUnreachable { identities: 1 }, NotSent),
        (
            E::ContactInfoNotFullyReadable {
                contact_id: id(),
                reason:
                    crate::wallet::identity::crypto::contact_info::UnreadableContactInfo::Malformed,
            },
            NotSent,
        ),
        (E::SpvAlreadyRunning, NotSent),
        (E::NoWalletsConfigured, NotSent),
        (E::SpvError(s()), MaybeSent),
        (E::QuorumHistoryNotCovered(1), MaybeSent),
        (
            E::QuorumNotVerified {
                quorum_type: 6,
                quorum_hash: [0xab; 32],
                status: LLMQEntryVerificationStatus::Skipped(
                    LLMQEntryVerificationSkipStatus::NotMarkedForVerification,
                ),
            },
            MaybeSent,
        ),
        (E::SpvProcessRestartRequired(s()), NotSent),
        (E::TokenError(s()), MaybeSent),
        (
            E::TokenOperationFailed {
                operation: "claim",
                source: sdk_generic(),
            },
            MaybeSent,
        ),
        (
            E::TokenOperationFailed {
                operation: "claim",
                source: dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
                    "{SIGNER_KEY_UNAVAILABLE_PREFIX}no key"
                ))),
            },
            NotSent,
        ),
        (E::FinalityTimeout(out_point()), LockHeld(out_point())),
        (E::FinalityWaitCancelled(out_point()), LockHeld(out_point())),
        (E::AssetLockExpired(s()), MaybeSent),
        (
            E::AssetLockNotChainLocked {
                message: s(),
                after_broadcast: false,
            },
            NotSent,
        ),
        (
            E::AssetLockNotChainLocked {
                message: s(),
                after_broadcast: true,
            },
            MaybeSent,
        ),
        (E::ShieldedNoUnspentNotes, NotSent),
        (
            E::ShieldedPlanChanged {
                fresh_selection: None,
            },
            NotSent,
        ),
        (E::ShieldedSpendTooManyNotes { needed: 20, max: 6 }, NotSent),
        (
            E::ShieldedWithdrawalAmountOutOfRange {
                amount: 1,
                min: 2,
                max: 3,
            },
            NotSent,
        ),
        (
            E::WithdrawalAmountOutOfRange {
                requested: 1,
                min: 2,
                max: 3,
            },
            NotSent,
        ),
        (
            E::NetworkProtocolVersionUnsupported {
                network: 99,
                latest_supported: 15,
            },
            NotSent,
        ),
        (
            E::ShieldedInsufficientBalance {
                available: 1,
                required: 2,
            },
            NotSent,
        ),
        (
            E::ShieldedBalanceHeld {
                available: 1,
                held: 3,
                required: Some(2),
            },
            NotSent,
        ),
        (
            E::PlatformShieldCapacityExceeded {
                available: 1,
                required: 2,
            },
            NotSent,
        ),
        (E::ShieldedBuildError(s()), MaybeSent),
        (E::ShieldedBroadcastFailed(s()), NotSent),
        (E::ShieldedDispatchRefused { reason: s() }, NotSent),
        (E::ShieldedKeysetMismatch { account: 1 }, NotSent),
        (E::ShieldedBroadcastMaybeDelivered(s()), MaybeSent),
        (
            E::ShieldedBroadcastUnconfirmed {
                identity_id: id(),
                reason: s(),
                refusal: None,
            },
            MaybeSent,
        ),
        (
            E::ShieldedIdentityDebitPending {
                identity_id: [1; 32],
            },
            NotSent,
        ),
        (
            E::ShieldedRecoveryCorrupted {
                account_index: None,
                reason: s(),
            },
            NotSent,
        ),
        (
            E::ShieldedRecoveryKeysRequired {
                account_index: 0,
                reason: s(),
            },
            NotSent,
        ),
        (
            E::ShieldedIdentityCreateInputsConsumed {
                identity_id: id(),
                consumed_by_height: 12,
                reason: s(),
            },
            MaybeSent,
        ),
        (
            E::ShieldedSpendUnconfirmed {
                operation: "transfer",
                reason: s(),
                refusal: None,
            },
            MaybeSent,
        ),
        (
            E::MasternodeWithdrawalUnconfirmed {
                identity_id: id(),
                amount_credits: 5,
                reason: s(),
            },
            MaybeSent,
        ),
        (E::ShieldedSyncFailed(s()), NotSent),
        (E::ShutdownIncomplete(s()), NotSent),
        (E::ShieldedTreeUpdateFailed(s()), NotSent),
        (E::ShieldedStoreError(s()), MaybeSent),
        (E::ShieldedMerkleWitnessUnavailable(s()), NotSent),
        (E::ShieldedNoRecordedAnchor(s()), NotSent),
        (E::ShieldedKeyDerivation(s()), NotSent),
        (E::ShieldedNotBound, NotSent),
        (E::PendingBatchStoreUnavailable, NotSent),
        (
            E::PendingBatchResolution(Box::new(E::PendingBatchStoreUnavailable)),
            MaybeSent,
        ),
        (E::DocumentEraseBusy, NotSent),
        (E::ContractNotFound { contract_id: id() }, NotSent),
        (
            E::DocumentNotFound {
                contract_id: id(),
                document_type_name: s(),
                document_id: id(),
            },
            NotSent,
        ),
        (
            E::BalanceHistoryInconsistentHeights {
                attempts: 3,
                required_height: 10,
                proved_height: 9,
            },
            NotSent,
        ),
        (E::ShieldedTipPending, NotSent),
        (E::ShieldedTransferUnresolved, NotSent),
        (E::ShieldedBalanceBusy, NotSent),
        (E::PlatformAddressStateBusy, NotSent),
        (
            E::ShieldedTipRecipientMismatch {
                expected: id(),
                resolved: Identifier::from([2; 32]),
            },
            NotSent,
        ),
        (
            E::ContactCodeRecipientMismatch {
                expected: id(),
                resolved: Identifier::from([2; 32]),
            },
            NotSent,
        ),
        (E::ShieldedTipNameNotFound { username: s() }, NotSent),
        (E::ShieldedTipNoShieldedAddress { username: s() }, NotSent),
        (E::ShieldedTipRecipientChanged, NotSent),
        (
            E::ShieldedSpendNotExecuted {
                operation: "top-up",
            },
            NotSent,
        ),
        (
            E::ShieldedTooManyNotes {
                required_notes: 7,
                max_notes: 6,
            },
            NotSent,
        ),
        (
            E::ShieldedProtocolVersionMismatch {
                sdk_version: 12,
                network_version: 11,
            },
            NotSent,
        ),
        (E::TokenShieldedPoolDisabled { token_id: id() }, NotSent),
        (
            E::TokenConfigurationUnavailable {
                token_id: id(),
                reason: s(),
            },
            NotSent,
        ),
        (
            E::TokenMintToPoolNotPermitted {
                token_id: id(),
                identity_id: id(),
                reason: "its manual minting rule does not authorize this identity alone",
            },
            NotSent,
        ),
        (
            E::TokenBurnFromPoolNotPermitted {
                token_id: id(),
                identity_id: id(),
                reason: "its manual burning rule does not authorize this identity alone",
            },
            NotSent,
        ),
        (
            E::TokenShieldedInsufficientBalance {
                token_id: id(),
                available: 1,
                required: 2,
            },
            NotSent,
        ),
        (E::TokenShieldedPoolSpendPending { token_id: id() }, NotSent),
        (
            E::InvitationClaimedByThisWallet { identity_id: id() },
            MaybeSent,
        ),
        (E::InvitationAlreadyClaimed { identity_id: id() }, MaybeSent),
        (
            E::InvitationKeysAlreadyRegistered {
                identity_id: Some(id()),
                rejection: None,
            },
            NotSent,
        ),
        (
            E::InvitationKeysAlreadyRegistered {
                identity_id: None,
                rejection: Some(dash_sdk::Error::Generic(s())),
            },
            MaybeSent,
        ),
        (
            E::InvitationVoucherTooSmall {
                amount_duffs: 1,
                required_duffs: 2,
                rejection: dash_sdk::Error::Generic(s()),
            },
            MaybeSent,
        ),
        (
            E::InvitationNotReady(dash_sdk::Error::Generic(s())),
            NotSent,
        ),
        (
            E::MasternodeVotingKeyNotInWallet {
                voting_key_hash: [1; 20],
            },
            NotSent,
        ),
        // The key exchange send refuses before anything is paid.
        (E::KeyExchangeNoShieldedFunds { account: 0 }, NotSent),
        (E::KeyExchangeSigningKeyMissing { identity: id() }, NotSent),
        (
            E::KeyExchangeRecipientKeyMissing { recipient: id() },
            NotSent,
        ),
        (E::KeyExchangeRecipientNotFound { recipient: id() }, NotSent),
        (
            E::KeyExchangeRecipientKeysUnsettled {
                recipient: id(),
                keys_read: 200,
                more_keys: true,
            },
            NotSent,
        ),
        (
            E::KeyExchangeRecipientKeysUnsettled {
                recipient: id(),
                keys_read: 101,
                more_keys: false,
            },
            NotSent,
        ),
        (
            E::KeyExchangeProofStale {
                identity: id(),
                proved_at_height: 7,
            },
            NotSent,
        ),
        (E::KeyExchangeSameIdentity, NotSent),
        (E::KeyExchangePending { recipient: id() }, NotSent),
        (
            E::KeyExchangeAlreadyEstablished { counterparty: id() },
            NotSent,
        ),
        (E::KeyExchangeScanBehind { entries_left: 1 }, NotSent),
        (E::KeyExchangeNotSealed("no".into()), NotSent),
        (E::KeyExchangeSigningKeyNotHeld { identity: id() }, NotSent),
        (E::KeyExchangeSigningTurnedOff { off_since_ms: 1 }, NotSent),
        (
            E::KeyExchangeRequestsUsedUp {
                sender: id(),
                recipient: id(),
            },
            NotSent,
        ),
        (
            E::KeyExchangeSigningCutOffRefreshFailed {
                source: sdk_generic(),
            },
            NotSent,
        ),
        (
            E::KeyExchangeSigningCutOffStale {
                proved_at_height: 1,
                needed_height: 2,
            },
            NotSent,
        ),
        (
            E::KeyExchangeShieldedBalanceNotKnown { account: 0 },
            NotSent,
        ),
        (
            E::KeyExchangeKeyNoLongerInForce {
                identity: id(),
                key_id: 5,
            },
            NotSent,
        ),
        // A kept exchange's secret that did not open, before anything is sealed.
        (
            E::KeyExchangeSecretNotReopened {
                owner_id: Identifier::new([1; 32]),
                bucket: 2,
                position: 3,
            },
            NotSent,
        ),
        // A kept exchange's entry that cannot be read again yet, before anything is sealed.
        (
            E::KeyExchangeSecretNotYetReopened {
                owner_id: Identifier::new([1; 32]),
                bucket: 2,
                position: 3,
                block_height: 4,
                proved_at_height: None,
            },
            NotSent,
        ),
        // A key exchange the owner's book does not keep, before the store or the network is asked.
        (
            E::KeyExchangeNotKept {
                owner_id: Identifier::new([1; 32]),
                bucket: 2,
                position: 3,
            },
            NotSent,
        ),
    ]
}

#[test]
fn should_classify_every_variant() {
    let rows = table();
    let covered: BTreeSet<usize> = rows.iter().map(|(error, _)| ordinal(error)).collect();
    let missing: Vec<usize> = (0..VARIANT_COUNT)
        .filter(|ordinal| !covered.contains(ordinal))
        .collect();
    assert!(missing.is_empty(), "variants without a row: {missing:?}");
    assert!(covered.iter().all(|ordinal| *ordinal < VARIANT_COUNT));
    for (error, expected) in rows {
        assert_eq!(error.payment_delivery(), expected);
    }
}

#[test]
fn should_name_the_held_asset_lock_exactly_where_the_class_holds_one() {
    for (error, delivery) in table() {
        let expected = match delivery {
            PaymentDelivery::LockHeld(out_point) => Some(out_point),
            PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => None,
        };
        assert_eq!(error.held_asset_lock(), expected);
    }
}

fn retryable_when_not_sent(error: &PlatformWalletError) -> bool {
    if let PlatformWalletError::RefusedBeforeDispatch { source } = error {
        return source.is_retryable();
    }
    matches!(
        error,
        PlatformWalletError::ShieldedNoRecordedAnchor(_)
            | PlatformWalletError::ShieldedMerkleWitnessUnavailable(_)
            | PlatformWalletError::ShieldedBroadcastFailed(_)
            | PlatformWalletError::ShutdownIncomplete(_)
            | PlatformWalletError::PrivateContactStoreNotRead(_)
            | PlatformWalletError::IdentityBalanceUnavailable(_)
            | PlatformWalletError::IdentityLookupFailed { .. }
            | PlatformWalletError::InvitationNotReady(_)
            | PlatformWalletError::AssetLockNotChainLocked { .. }
            | PlatformWalletError::BalanceHistoryInconsistentHeights { .. }
            | PlatformWalletError::ShieldedBalanceBusy
            | PlatformWalletError::PlatformAddressStateBusy
            | PlatformWalletError::TokenConfigurationUnavailable { .. }
            | PlatformWalletError::ShieldedSpendNotExecuted { .. }
            // A key exchange's reads: a node that was behind, buckets not
            // read to their end, and pages of the recipient's keys that were
            // of different blocks. Not a recipient with keys left unread at
            // the wallet's bound, which reads the same again.
            | PlatformWalletError::KeyExchangeProofStale { .. }
            | PlatformWalletError::KeyExchangeScanBehind { .. }
            // A paying account no scan of this process has read yet.
            | PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { .. }
            | PlatformWalletError::KeyExchangeKeyNoLongerInForce { .. }
            // A failed or stale switch refresh: the next send reads it again.
            | PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed { .. }
            | PlatformWalletError::KeyExchangeSigningCutOffStale { .. }
            | PlatformWalletError::KeyExchangeRecipientKeysUnsettled {
                more_keys: false,
                ..
            }
            | PlatformWalletError::KeyExchangeSecretNotYetReopened { .. }
            | PlatformWalletError::KeyExchangeNotKept { .. }
            | PlatformWalletError::AssetLockAbandonedBeforeSend {
                retryable: true,
                ..
            }
    )
}

#[test]
fn should_allow_a_retry_only_where_nothing_left() {
    for (error, delivery) in table() {
        let expected = match delivery {
            PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => false,
            PaymentDelivery::NotSent => retryable_when_not_sent(&error),
        };
        assert_eq!(error.is_retryable(), expected);
    }
}

/// A lock abandoned before its send is retryable exactly when the store's
/// failure was transient: a permanent refusal meets the same refusal.
#[test]
fn should_retry_an_abandoned_lock_only_after_a_transient_store_failure() {
    for retryable in [false, true] {
        let error = PlatformWalletError::AssetLockAbandonedBeforeSend {
            out_point: out_point(),
            reason: "row not durable".into(),
            retryable,
        };
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(error.is_retryable(), retryable);
    }
}

#[test]
fn should_not_allow_a_retry_for_a_held_asset_lock() {
    let held: Vec<_> = table()
        .into_iter()
        .filter(|(_, delivery)| matches!(delivery, PaymentDelivery::LockHeld(_)))
        .collect();
    assert_eq!(held.len(), 9);
    for (error, _) in held {
        assert!(!error.is_retryable(), "{error:?}");
        assert_eq!(error.held_asset_lock(), Some(out_point()));
    }
}

#[test]
fn should_class_a_request_blocked_by_another_payment_as_not_sent_and_not_retryable() {
    use PlatformWalletError as E;
    let blocked = [
        E::InputMidBroadcast {
            outpoint: out_point(),
        },
        E::PrivateContactRequestPending(id()),
        E::KeyExchangePending { recipient: id() },
        E::ShieldedIdentityDebitPending {
            identity_id: [1; 32],
        },
        E::ShieldedRecoveryCorrupted {
            account_index: None,
            reason: "x".into(),
        },
        E::ShieldedRecoveryKeysRequired {
            account_index: 0,
            reason: "x".into(),
        },
    ];
    for error in blocked {
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!error.is_retryable(), "{error:?}");
        assert_eq!(error.held_asset_lock(), None);
    }
}

/// An earlier request closed with nothing to show whether it executed: nothing was sent for the
/// new one, so a payment screen releases its slot, and it is not run again by itself, since the
/// same request made again is not refused a second time. Raised before dispatch, it keeps its
/// own message instead of a wrapper's.
#[test]
fn should_class_an_unattributed_earlier_request_as_not_sent_and_not_retryable() {
    let error = PlatformWalletError::EarlierOperationUnattributed {
        operation: "0a".into(),
    }
    .before_dispatch();

    assert_matches!(
        &error,
        PlatformWalletError::EarlierOperationUnattributed { operation } if operation == "0a"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!error.is_retryable());
    assert_eq!(error.held_asset_lock(), None);
    let message = error.to_string();
    for part in [
        "(0a)",
        "may have executed",
        "Nothing new was signed or sent",
        "Check the balance",
    ] {
        assert!(message.contains(part), "{message}");
    }
}

#[test]
fn should_never_leave_a_refusal_after_a_dispatch_not_sent() {
    let refusal = || PlatformWalletError::AssetLockNotTracked(out_point());
    let after = refusal().after_dispatch();
    assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(after.held_asset_lock(), None);
    assert!(!after.is_retryable());
    assert_eq!(after.to_string(), refusal().to_string());
    assert_matches!(
        after.dispatched_source(),
        PlatformWalletError::AssetLockNotTracked(_)
    );

    let held = PlatformWalletError::FinalityTimeout(out_point()).after_dispatch();
    assert_matches!(held, PlatformWalletError::FinalityTimeout(_));
    let maybe = PlatformWalletError::TransactionBroadcastUnconfirmed("x".into()).after_dispatch();
    assert_matches!(
        maybe,
        PlatformWalletError::TransactionBroadcastUnconfirmed(_)
    );
}

#[test]
fn should_find_a_finality_timeout_through_the_class_wrappers() {
    let timeout = || PlatformWalletError::FinalityTimeout(out_point());
    for error in [
        timeout(),
        timeout().without_held_lock(),
        PlatformWalletError::RefusedBeforeDispatch {
            source: Box::new(timeout()),
        },
    ] {
        assert_eq!(error.instant_lock_timeout(), Some(out_point()));
        assert!(is_instant_lock_timeout(&error), "{error:?}");
    }
    assert_matches!(
        timeout().without_held_lock(),
        PlatformWalletError::PaymentAlreadyDispatched { .. }
    );
    let other = PlatformWalletError::AssetLockNotTracked(out_point()).after_dispatch();
    assert_eq!(other.instant_lock_timeout(), None);
    assert!(!is_instant_lock_timeout(&other));
}

#[test]
fn should_report_a_refusal_proven_before_dispatch_as_not_sent() {
    use PlatformWalletError as E;
    let verdicts = [
        E::Sdk(sdk_generic()),
        E::InvalidIdentityData("x".into()),
        E::DocumentNotForSale { document_id: id() },
        E::DocumentPriceChanged {
            document_id: id(),
            expected: 1,
            actual: 2,
        },
        E::InsufficientIdentityCredits {
            identity_id: id(),
            required: 2,
            available: 1,
        },
        E::PublicContactRequestUnconfirmed(id()),
    ];
    for verdict in verdicts {
        let text = verdict.to_string();
        let refused = verdict.before_dispatch();
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refused.is_retryable(), "{refused:?}");
        assert_eq!(refused.held_asset_lock(), None);
        assert_eq!(refused.to_string(), text);
        assert!(
            !matches!(refused.dispatched_source(), E::RefusedBeforeDispatch { .. }),
            "{refused:?}"
        );
        let carried = refused.after_dispatch();
        assert_eq!(carried.payment_delivery(), PaymentDelivery::MaybeSent);
    }

    assert_matches!(E::WalletLocked.before_dispatch(), E::WalletLocked);
    assert_matches!(
        E::FinalityTimeout(out_point()).before_dispatch(),
        E::FinalityTimeout(_)
    );
    let dispatched = E::AssetLockNotTracked(out_point()).after_dispatch();
    assert_eq!(
        dispatched.before_dispatch().payment_delivery(),
        PaymentDelivery::MaybeSent
    );
}

/// The errors whose retry answer comes from their data, in the shape that allows the retry.
fn retryable_by_data() -> Vec<PlatformWalletError> {
    use crate::changeset::PersistenceErrorKind as Kind;
    use PlatformWalletError as E;

    let transient =
        || PersistenceError::backend_with_kind(Kind::Transient, std::io::Error::other("db"));
    vec![
        E::PersisterLoad(transient()),
        E::PersisterStore(transient()),
        E::AssetLockAbandonedBeforeSend {
            out_point: out_point(),
            reason: "row not durable".into(),
            retryable: true,
        },
    ]
}

/// A retry is offered only where the payment never left the wallet: no variant, no data in one,
/// and no payment-class wrapper around one makes a possibly sent or lock-holding failure
/// retryable.
#[test]
fn should_never_allow_a_retry_unless_the_payment_was_not_sent() {
    type Wrap = fn(PlatformWalletError) -> PlatformWalletError;
    let wraps: [Wrap; 4] = [
        |error| error,
        PlatformWalletError::before_dispatch,
        PlatformWalletError::after_dispatch,
        PlatformWalletError::without_held_lock,
    ];
    let mut retryable = 0;
    for wrap in wraps {
        let errors = table()
            .into_iter()
            .map(|(error, _)| error)
            .chain(retryable_by_data());
        for error in errors.map(wrap) {
            if error.is_retryable() {
                retryable += 1;
                assert_eq!(
                    error.payment_delivery(),
                    PaymentDelivery::NotSent,
                    "{error:?}"
                );
            }
        }
    }
    assert!(retryable > 0);
}

#[test]
fn should_retry_a_persister_failure_only_when_the_store_calls_it_transient() {
    use crate::changeset::PersistenceErrorKind as Kind;

    let backend = |kind| PersistenceError::backend_with_kind(kind, std::io::Error::other("db"));
    for (kind, expected) in [
        (Kind::Transient, true),
        (Kind::Fatal, false),
        (Kind::Constraint, false),
    ] {
        assert_eq!(
            PlatformWalletError::PersisterLoad(backend(kind)).is_retryable(),
            expected
        );
        assert_eq!(
            PlatformWalletError::PersisterStore(backend(kind)).is_retryable(),
            expected
        );
    }
    assert!(!PlatformWalletError::PersisterLoad(persistence()).is_retryable());
}

#[test]
fn should_class_a_panicked_payment_as_maybe_sent_and_not_retryable() {
    let unconfirmed = PlatformWalletError::TransactionBroadcastUnconfirmed("panic".into());
    assert_eq!(
        panicked_payment_class(),
        (PaymentDelivery::MaybeSent, false)
    );
    assert_eq!(
        panicked_payment_class(),
        (unconfirmed.payment_delivery(), unconfirmed.is_retryable())
    );
}

#[test]
fn should_class_every_failed_pending_batch_recovery_as_maybe_sent() {
    assert_eq!(
        pending_batch_recovery_failure_payment_class(),
        (PaymentDelivery::MaybeSent, false)
    );
}

/// A mnemonic the host cannot read now may be read later, and one that is no mnemonic never becomes
/// one. Neither call reached the wallet, so nothing was sent.
#[test]
fn should_retry_a_payment_only_when_its_signing_material_may_be_had_later() {
    for (failure, retryable) in [
        (SigningMaterialFailure::UnavailableNow, true),
        (SigningMaterialFailure::PermanentlyInvalid, false),
    ] {
        assert_eq!(
            signing_material_failure_payment_class(failure),
            (PaymentDelivery::NotSent, retryable),
            "{failure:?}"
        );
    }
}
