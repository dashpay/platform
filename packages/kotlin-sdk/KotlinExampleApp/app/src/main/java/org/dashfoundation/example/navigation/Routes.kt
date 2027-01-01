package org.dashfoundation.example.navigation

import kotlinx.serialization.Serializable

/**
 * Type-safe navigation routes. The five tab-root routes mirror `RootTab` in
 * `ContentView.swift`; detail routes accumulate per feature milestone.
 * Binary IDs travel as hex strings (nav args must be primitives).
 */

// ── Tab roots ──────────────────────────────────────────────────────────

@Serializable object SyncHome

@Serializable object WalletsHome

@Serializable object IdentitiesHome

@Serializable object ContractsHome

@Serializable object DashPayHome

@Serializable object SettingsHome

// ── Settings graph ─────────────────────────────────────────────────────

@Serializable object DataManagement

// ── Wallets graph ──────────────────────────────────────────────────────

@Serializable object CreateWallet

@Serializable data class WalletDetail(val walletIdHex: String)

/**
 * Post-create seed backup + confirmation quiz (← `SeedBackupView.swift`).
 * Only the wallet id travels as a nav arg; the phrase is re-read from
 * [org.dashfoundation.dashsdk.security.WalletStorage] on-screen so it
 * never rides navigation state.
 */
@Serializable data class SeedBackup(val walletIdHex: String)

/** One account's addresses/UTXOs (← `AccountDetailView.swift`). */
@Serializable data class AccountDetail(val walletIdHex: String, val accountId: Long)

/** One core address and its gated private-key reveal (← `CoreAddressDetailView`, `StorageRecordDetailViews.swift`). */
@Serializable data class CoreAddressDetail(val walletIdHex: String, val address: String)

/** Sign a message with the key of an address of this wallet; [address] prefills the form. */
@Serializable data class SignMessage(val walletIdHex: String, val address: String)

/**
 * Send form (← `SendTransactionView.swift` + `SendViewModel.swift`). From a
 * contact's page, [contactIdHex] is the contact of this wallet's identity
 * [identityIdHex] that is paid, called [contactName]; all null otherwise.
 */
@Serializable data class SendTransaction(
    val walletIdHex: String,
    val identityIdHex: String? = null,
    val contactIdHex: String? = null,
    val contactName: String? = null,
)

/** Per-wallet transaction timeline (← `TransactionListView.swift`). */
@Serializable data class WalletTransactions(val walletIdHex: String)

/**
 * A wallet's pending operations: the ones sent with an outcome the wallet did not see, and
 * the ones it closed lately (← `PendingOperationsView.swift`).
 */
@Serializable data class PendingOperations(val walletIdHex: String)

/**
 * One transaction as the wallet [walletIdHex] sees it
 * (← `TransactionDetailView.swift`).
 *
 * [assetLockAmountDuffs] carries the linked asset-lock burn amount from the
 * list row (← the iOS view's `assetLockAmountDuffs` init parameter) — nav
 * args don't support nullable `Long`, so [AMOUNT_ABSENT] stands in for
 * "none/unknown".
 */
@Serializable data class WalletTransactionDetail(
    val walletIdHex: String,
    val txidHex: String,
    val assetLockAmountDuffs: Long = AMOUNT_ABSENT,
) {
    companion object {
        const val AMOUNT_ABSENT: Long = Long.MIN_VALUE
    }
}

/**
 * Camera QR scanner (← `QRScannerView.swift`). Returns the raw scanned
 * string to the caller via `previousBackStackEntry.savedStateHandle`
 * under [QrScanner.RESULT_KEY].
 */
@Serializable object QrScanner {
    const val RESULT_KEY: String = "scannedQr"
}

// ── Identities graph ───────────────────────────────────────────────────

/** Create-identity flow (← `CreateIdentityView.swift`). */
@Serializable object CreateIdentity

/** Load an existing identity by id (← `LoadIdentityView.swift`). */
@Serializable object LoadIdentity

/** Re-scan a wallet's identity tree (← `SearchWalletsForIdentitiesView.swift`). */
@Serializable object SearchWalletsForIdentities

/** The masternodes the loaded wallets own (← the Masternodes segment of `IdentitiesContentView.swift`). */
@Serializable object WalletMasternodes

/**
 * One masternode of one loaded wallet (← `MasternodeDetailView.swift`).
 * [proTxHashHex] is the proTxHash in wire order, as the SDK's records carry it.
 */
@Serializable data class WalletMasternodeDetail(val walletIdHex: String, val proTxHashHex: String)

/** The masternodes followed without owning them (← `TrackedMasternodesView.swift`, dashpay/platform#7743). */
@Serializable object TrackedMasternodes

/**
 * One tracked masternode (← `TrackedMasternodeDetailView.swift`, dashpay/platform#7743).
 * [proTxHashHex] is the proTxHash in wire order, as the SDK's records carry it.
 */
@Serializable data class TrackedMasternodeDetail(val proTxHashHex: String)

/** DPNS availability tester (← `DPNSTestView.swift`). */
@Serializable object DpnsTest

/** One identity's detail (← `IdentityDetailView.swift`). */
@Serializable data class IdentityDetail(val identityIdHex: String)

/**
 * Live registration progress for a slot (← `RegistrationProgressView.swift`).
 * Resolves its controller from the coordinator by `(walletId, identityIndex)`;
 * dismissal-safe (the controller outlives this screen).
 */
@Serializable data class RegistrationProgress(val walletIdHex: String, val identityIndex: Int)

/** Register a DPNS name for an identity (← `RegisterNameView.swift`). */
@Serializable data class RegisterName(val identityIdHex: String)

/** Pick the identity's main DPNS name (← `SelectMainNameView.swift`). */
@Serializable data class SelectMainName(val identityIdHex: String)

/** Delete or tombstone one owned DPNS name (← `GiveUpNameView.swift`). */
@Serializable data class GiveUpName(val identityIdHex: String, val name: String)

/** Browse, buy and manage DPNS marketplace names for one wallet identity. */
@Serializable data class DpnsMarketplace(val identityIdHex: String)

/** All public keys of an identity (← `KeysListView.swift`). */
@Serializable data class KeysList(val identityIdHex: String)

/** One public key's detail + private-key reveal (← `KeyDetailView.swift`). */
@Serializable data class KeyDetail(val identityIdHex: String, val keyId: Int)

/**
 * Raise one key's budget or expiry (<- `UpdateKeyLimitsView.swift`). Carries the identity id
 * and the key id only, never key material.
 */
@Serializable data class UpdateKeyLimits(val identityIdHex: String, val keyId: Int)

/** Add a public key to an identity (← `AddIdentityKeyView.swift`). */
@Serializable data class AddIdentityKey(val identityIdHex: String)

// ── Credits graph (← the credit-action rows on IdentityDetailView) ─────

/** Top up an identity from Platform addresses (← `TopUpIdentityView.swift`). */
@Serializable data class TopUpIdentity(val identityIdHex: String)

/** Top up an identity from a new Core asset lock (ID-05). */
@Serializable data class TopUpIdentityFromCore(val identityIdHex: String)

/** Top up an identity no wallet here manages, from Core or from Platform addresses. */
@Serializable object TopUpExternalIdentity

/** Transfer credits identity → identity (← `TransferCreditsView.swift`). */
@Serializable data class TransferCredits(val identityIdHex: String)

/** Transfer credits identity → Platform addresses (ID-11). */
@Serializable data class TransferToAddress(val identityIdHex: String)

/** Withdraw credits identity → L1 address (← `WithdrawCreditsView.swift`). */
@Serializable data class WithdrawCredits(val identityIdHex: String)

/** Where an identity's withdrawals to Core stand (← `IdentityWithdrawalsView.swift`). */
@Serializable data class IdentityWithdrawals(val identityIdHex: String)

// ── State-transition catalog (← StateTransitions/PlatformStateTransitions) ──

/** The transition catalog root (← `StateTransitionsView.swift`). */
@Serializable object StateTransitions

/** One category's transition list (← `TransitionCategoryView.swift`). */
@Serializable data class TransitionCategoryRoute(val categoryName: String)

/** One transition's dynamic input form (← `TransitionDetailView.swift`). */
@Serializable data class TransitionDetailRoute(val transitionKey: String)

// ── Asset-lock funding graph (← FundFromAssetLockPlatformAddressView) ──

/**
 * Fund a Platform address from an asset lock (← `FundFromAssetLockPlatformAddressView.swift`).
 *
 * [resumeOutPointHex] carries the `<txid display hex>:<vout>` of an already-
 * tracked orphan lock when the screen is opened in RESUME mode (ADDR-03,
 * ← the Swift view's `resumeFromLock` parameter). Empty means fresh-fund
 * mode — nav args don't support a nullable `String`, so `""` stands in for
 * "no lock to resume".
 */
@Serializable data class FundFromAssetLock(
    val walletIdHex: String,
    val resumeOutPointHex: String = "",
)

/**
 * Wallet-signed transfer of Platform-address (DIP-17) credits
 * (← `TransferPlatformAddressView.swift`, ADDR-02). Wallet-scoped.
 */
@Serializable data class TransferPlatformAddress(val walletIdHex: String)

/**
 * Wallet-signed withdrawal of Platform-address (DIP-17) credits to a Core
 * L1 address (← `WithdrawPlatformAddressView.swift`, ADDR-04). Wallet-scoped.
 */
@Serializable data class WithdrawPlatformAddress(val walletIdHex: String)

/**
 * Balance change history of a wallet's Platform addresses
 * (← `PlatformAddressBalanceHistoryView.swift`, ADDR-10). Wallet-scoped.
 */
@Serializable data class PlatformBalanceHistory(val walletIdHex: String)

/** The wallet's own post-quantum Platform addresses (← `PostQuantumAddressesView.swift`). */
@Serializable data class PostQuantumAddresses(val walletIdHex: String)

/**
 * Live address-funding progress (← `AddressFundFromAssetLockProgressView.swift`).
 * Resolves its controller from the coordinator by
 * `(walletId, platformAccountIndex, recipientHash)`; dismissal-safe.
 *
 * [recordedLockOutPointHex] is the `<txid>:<vout>` of the lock whose recorded
 * recipients are being paid, for a payment to someone else: the wallet and
 * the lock then name the controller and the other two are unused. Empty means
 * none, as for [FundFromAssetLock.resumeOutPointHex]. [isRefund] says that the
 * attempt takes that payment back, for when its controller is gone.
 */
@Serializable data class AddressFundProgress(
    val walletIdHex: String,
    val platformAccountIndex: Int = 0,
    val recipientHashHex: String = "",
    val recordedLockOutPointHex: String = "",
    val isRefund: Boolean = false,
)

// ── Shielded funding graph (gated on Sdk.hasShielded) ──────────────────

/** Seed the shielded note pool (← `SeedShieldedPoolView.swift`). */
@Serializable data class SeedShieldedPool(val walletIdHex: String)

/**
 * Shield funds from an asset lock (← `ShieldedFundFromAssetLockView.swift`).
 *
 * [resumeOutPointHex] carries the `<txid display hex>:<vout>` of an already-
 * tracked orphan SHIELDED top-up lock (`fundingTypeRaw == 5`) when the
 * screen is opened in RESUME mode — the shielded twin of
 * [FundFromAssetLock.resumeOutPointHex], and the counterpart of the Swift
 * view's `resumeFromLock` parameter. Empty means fresh-shield mode; nav args
 * don't support a nullable `String`, so `""` stands in for "no lock to
 * resume".
 */
@Serializable data class ShieldedFund(
    val walletIdHex: String,
    val resumeOutPointHex: String = "",
)

/**
 * Live shielded-funding progress (← `ShieldedFundFromAssetLockProgressView.swift`).
 * Resolves its controller from the coordinator by `(walletId, recipientRaw43)`.
 */
@Serializable data class ShieldedFundProgress(
    val walletIdHex: String,
    val recipientRaw43Hex: String,
)

/** Shielded activity timeline for a wallet (← `ShieldedActivityView.swift`). */
@Serializable data class ShieldedActivity(val walletIdHex: String)

/**
 * The tokens a wallet holds in the token shielded pools it watches
 * (← `ShieldedTokenPoolsView.swift`).
 */
@Serializable data class ShieldedTokens(val walletIdHex: String)

/** Send one row's tokens within their shielded pool, type 26 (← `ShieldedTokenSendSheet`). */
@Serializable data class ShieldedTokenSend(
    val walletIdHex: String,
    val tokenIdHex: String,
    val account: Int,
)

/** Unshield one row's tokens to an identity, type 27 (← `ShieldedTokenUnshieldSheet`). */
@Serializable data class ShieldedTokenUnshield(
    val walletIdHex: String,
    val tokenIdHex: String,
    val account: Int,
)

/** Burn one row's tokens from their shielded pool, paid by an identity (← `ShieldedTokenBurnSheet`). */
@Serializable data class ShieldedTokenBurn(
    val walletIdHex: String,
    val tokenIdHex: String,
    val account: Int,
)

// ── DashPay graph (hosted under the DashPay tab, ← the DashPay/ views) ──

/** Established-contacts list for an identity (← `ContactsView.swift`). */
@Serializable data class DashPayContacts(val identityIdHex: String)

/** Incoming + outgoing contact requests (← `ContactRequestsView.swift`). */
@Serializable data class DashPayRequests(val identityIdHex: String)

/** Add-a-contact form (DPNS search / paste id / QR, ← `AddContactView.swift`). */
@Serializable data class DashPayAddContact(val identityIdHex: String)

/** One contact's detail + payments (← `ContactDetailView.swift`). */
@Serializable data class DashPayContactDetail(
    val identityIdHex: String,
    val contactIdHex: String,
)

/**
 * Send a shielded tip from [identityIdHex] to a DashPay username
 * ([org.dashfoundation.example.ui.dashpay.SendShieldedTipScreen]). From a
 * contact, [contactIdHex] is the contact's identity and [contactUsername]
 * its saved DPNS name (fixed); both null from the DashPay tab.
 */
@Serializable data class DashPaySendShieldedTip(
    val identityIdHex: String,
    val contactIdHex: String? = null,
    val contactUsername: String? = null,
)

/** Read-only own-profile sheet (← `DashPayProfileView.swift`). */
@Serializable data class DashPayProfile(val identityIdHex: String)

/** Ignored-senders list (← `IgnoredContactsView.swift`). */
@Serializable data class DashPayIgnored(val identityIdHex: String)

/** Hidden established-contacts list (← `HiddenContactsView.swift`). */
@Serializable data class DashPayHidden(val ownerIdentityIdHex: String)

/**
 * Sent-invitations list (← `InvitationsView.swift`); hosts create/reclaim.
 * [activeIdentityIdHex] carries the DashPay tab's active identity so the
 * create sheet funds from — and advertises — the identity the user actually
 * selected, not an arbitrary first row; null when the tab had none.
 */
@Serializable data class DashPayInvitations(val activeIdentityIdHex: String?)

// ── Contracts graph ────────────────────────────────────────────────────

/** Fetch-a-contract screen (← `LocalDataContractsView.swift`). */
@Serializable object LocalContracts

/**
 * Manual JSON-editor register-a-contract screen for an owner identity
 * (← `RegisterContractSourceView.swift`).
 */
@Serializable data class RegisterContractSource(val identityIdHex: String)

/** Saved-contract details (← `DataContractDetailsView.swift`). */
@Serializable data class ContractDetail(val contractIdHex: String)

/** Document-type schema drill-in (← `DocumentTypeDetailsView.swift`). */
@Serializable data class DocumentTypeDetail(val contractIdHex: String, val typeName: String)

/** Contract moderation and fee pots of a saved contract (← `ContractModerationView.swift`). */
@Serializable data class ContractModerationHub(val contractIdHex: String)

/** Document query builder + results (query role of `DocumentsView.swift`). */
@Serializable data class Documents(val contractIdHex: String, val typeName: String)

/**
 * Schema-driven create + broadcast form for a new document of this type
 * (← `CreateDocumentView` + `DocumentFieldsView` in `DocumentsView.swift`).
 * Reached from `DocumentTypeDetailsScreen`'s "New Document" action, so the
 * contract + document type are fixed.
 */
@Serializable data class NewDocument(val contractIdHex: String, val typeName: String)

/**
 * Single fetched document, pretty-printed key/value (viewer role of
 * `DocumentFieldsView.swift`). The document JSON travels in the route —
 * Platform documents are small JSON objects, well under the nav-args
 * transaction limit.
 */
@Serializable data class DocumentFields(val documentJson: String)

/** Count aggregate form (← `CountDocumentsView.swift`). */
@Serializable data class CountDocuments(val contractIdHex: String, val typeName: String)

/**
 * Price probe + purchase / set-price for one document
 * (← `DocumentWithPriceView.swift` + the `PurchaseDocumentView` /
 * set-price flows in `DocumentsView.swift`). [documentId] may arrive
 * empty (the transition-catalog entry lets the user type one).
 */
@Serializable data class DocumentWithPrice(
    val contractIdHex: String,
    val typeName: String,
    val documentId: String = "",
)

/**
 * Owned-document actions for one document (DOC-03 replace / DOC-04 delete /
 * DOC-05 transfer), reached from a document row's "Actions…" button and from
 * the document replace/delete/transfer transition-catalog entries.
 * [documentId] may arrive empty (the catalog entries let the user type one).
 */
@Serializable data class DocumentActions(
    val contractIdHex: String,
    val typeName: String,
    val documentId: String = "",
    /** The document as the search returned it: an index-only type is deleted by its values. */
    val documentJson: String = "",
)

/**
 * Update an existing data contract (DC-04) — merge new document / token /
 * group schemas onto the live contract. [contractIdHex] prefills the
 * contract-id field (empty ⇒ blank, entered on-screen); the owner identity
 * is picked on-screen.
 */
@Serializable data class UpdateContract(val contractIdHex: String = "")

/** Sum/average aggregate form (← `SumAverageDocumentsView.swift`). */
@Serializable data class SumAverageDocuments(val contractIdHex: String, val typeName: String)

/** List of runnable platform queries (← `PlatformQueriesView.swift` role). */
@Serializable object QueriesList

/** One query's parameters + result (← `QueryDetailView.swift`). */
@Serializable data class QueryDetail(val queryName: String)

/** Raw GroveDB path-elements query (← `GroveDBPathElementsView.swift`). */
@Serializable object GroveDbPathElements

// ── Tokens graph (hosted under the Contracts tab, ← ContractsTabView) ──

/** Identity-scoped balances + network token list (← `TokensView.swift`). */
@Serializable object TokensHome

@Serializable data class BatchTransactions(val identityIdHex: String, val walletIdHex: String, val network: Int)

/** Search + capability filter chips (← `TokenSearchView.swift`). */
@Serializable object TokenSearch

/** Streamlined single-token contract form (← `QuickBasicTokenView.swift`). */
@Serializable object QuickBasicToken

/**
 * One token's full configuration (← `TokenDetailsView.swift`).
 * [tokenIdHex] is the synthetic `contractId || position.bigEndian` row id.
 */
@Serializable data class TokenDetail(val tokenIdHex: String)

/**
 * "What can this identity do with this token?" rows + control-rule
 * viewer (← `TokenActionPermissionsView.swift`). [identityIdHex] pins the
 * acting identity; null shows the picker.
 */
@Serializable data class TokenActionPermissions(
    val tokenIdHex: String,
    val identityIdHex: String? = null,
)

/**
 * One of the token action forms (← the `TokenActions` Swift views).
 * [actionId] is a [org.dashfoundation.example.services.tokens.TokenActionKind] id.
 */
@Serializable data class TokenAction(
    val actionId: String,
    val tokenIdHex: String,
    val identityIdHex: String,
)

/**
 * A token's recorded events (← `TokenHistoryView.swift`). [identityIdHex] is
 * the identity the token was opened as; null when there is none.
 */
@Serializable data class TokenHistory(
    val tokenIdHex: String,
    val identityIdHex: String? = null,
)

/** Open group-action proposals (← `PendingGroupActionsView.swift`). */
@Serializable data class PendingGroupActions(
    val tokenIdHex: String,
    val identityIdHex: String,
)

/**
 * Review-and-sign one proposal (← `CoSignProposalView.swift`). The
 * proposal element JSON travels in the route (same pattern as
 * [DocumentFields]); [groupPosition] is the group contract position the
 * proposal was discovered under.
 */
@Serializable data class CoSignProposal(
    val tokenIdHex: String,
    val identityIdHex: String,
    val groupPosition: Int,
    val proposalJson: String,
)

// ── Diagnostics graph (← OptionsView's Data + Platform sections) ───────

/**
 * Address balance/nonce queries (← `AddressQueriesView.swift`), through
 * `Sdk.addresses.fetchInfo` / `fetchInfos` (`dash_sdk_address_fetch_info`,
 * `dash_sdk_addresses_fetch_infos`) for an address of any type, as bech32m
 * or hex, plus the locally-synced Platform addresses.
 */
@Serializable object AddressQueries

/** Recent address balance changes (← `GetRecentBalanceChangesView`, ADDR-11). */
@Serializable object AddressRecentBalanceChangesQuery

/** Compacted address balance changes (← `GetCompactedBalanceChangesView`, ADDR-11). */
@Serializable object AddressCompactedBalanceChangesQuery

/** The address tree's trunk state (← `GetTrunkStateView`, ADDR-11). */
@Serializable object AddressTrunkStateQuery

/**
 * One branch of the address tree (← `GetBranchStateView`, ADDR-11). Empty fields by
 * default; the trunk screen's "Query this branch" fills them from a leaf boundary.
 */
@Serializable data class AddressBranchStateQuery(
    val keyHex: String = "",
    val expectedHashHex: String = "",
    val checkpointHeight: String = "",
    val depth: String = "",
)

/** DAPI address ban list (← `BannedAddressesView.swift`). */
@Serializable object BannedAddresses

/**
 * DPNS contest detail (← `ContestDetailView.swift`). [identityIdHex] is
 * the viewing identity ("You" badging on iOS); empty when opened outside
 * an identity context.
 */
@Serializable data class ContestDetail(
    val contestName: String,
    val identityIdHex: String = "",
)

/**
 * Decision proposal listings: the open ones, a local identity's, the newest
 * (← `DecisionProposalsView.swift`). Reached from the Platform Queries list.
 */
@Serializable object DecisionProposalsList

/** File a new decision proposal (← `CreateDecisionProposalView`). */
@Serializable object CreateDecisionProposal

/**
 * One decision proposal: its rule, its poll's state, the edit and the
 * masternode vote (← `DecisionProposalDetailView.swift`). [proposalId] is
 * base58.
 */
@Serializable data class DecisionProposalDetail(val proposalId: String)

/**
 * Where every emergency switch stands, read-only (protocol version 16)
 * (← `EmergencySwitchesView.swift`). Reached from the Platform Queries list, beside
 * [DecisionProposalsList].
 */
@Serializable object EmergencySwitchesList

/** An evonode's vote on an emergency switch, and who flipped it. Reached from [EmergencySwitchesList]. */
@Serializable object EmergencySwitchVote

/**
 * Multiple choice proposal listings: a local identity's and the newest
 * (← `MultipleChoiceProposalsView.swift`). Reached from the Platform Queries list, beside
 * [DecisionProposalsList].
 */
@Serializable object MultipleChoiceProposalsList

/** File a new multiple choice proposal (← `CreateMultipleChoiceProposalView`). */
@Serializable object CreateMultipleChoiceProposal

/**
 * One multiple choice proposal: its choices and their tallies, how the vote ended, entering
 * a choice, the edit and the masternode vote (← `MultipleChoiceProposalDetailView.swift`).
 * [proposalId] is base58.
 */
@Serializable data class MultipleChoiceProposalDetail(val proposalId: String)

/**
 * One contract group's members + live proposals (← `GroupDetailView.swift`).
 * [position] is the group contract position inside the contract's
 * `groups` map.
 */
@Serializable data class GroupDetail(val contractIdHex: String, val position: Int)

/**
 * The entries of a private document type the device's wallets can open (protocol version 15,
 * ← `PrivateDocumentEntriesView.swift`). Reached from a private type's detail screen.
 */
@Serializable data class PrivateDocumentEntries(val contractIdHex: String, val typeName: String)

/**
 * Create one entry of a private document type, paid from the shielded pool (protocol version
 * 15, type 29, ← `PrivateDocumentEntryCreateView.swift`). Reached from a private type's detail
 * screen.
 */
@Serializable data class PrivateDocumentEntryCreate(val contractIdHex: String, val typeName: String)

/**
 * Block explorer: blocks with their state transitions, and one identity's transitions in a
 * block (← `PlatformBlocksView.swift`, protocol version 15). Reached from the Platform Queries
 * list.
 */
@Serializable object BlockExplorer

/**
 * A state transition's status by hash, proved by its block (← `TransitionStatusCheckView.swift`,
 * protocol version 15). Reached from the Platform Queries list.
 */
@Serializable object TransitionStatusCheck

/**
 * Subscribe to committed state transitions and watch them arrive, with the resume height saved
 * per filter (← `LiveEventsView.swift`, protocol version 16). Reached from the Platform Queries
 * list.
 */
@Serializable object LiveEvents

/** Query test-runner + environment snapshot (← `DiagnosticsView.swift`). */
@Serializable object Diagnostics

/** Review, sign and submit a state transition an app built (ID-44). */
@Serializable object AppTransition

/** Sign a Core payment now and broadcast or release it later: a developer screen, reached from Settings. */
@Serializable object SignedCorePayment

/** Live wallet-manager memory state (← `WalletMemoryExplorerView.swift`). */
@Serializable object WalletMemoryExplorer

/** Keystore-backed secret listing (← `KeychainExplorerView.swift`). */
@Serializable object KeystoreExplorer

// ── Storage explorer graph ─────────────────────────────────────────────

/** All tables with live counts (← `StorageExplorerView.swift`). */
@Serializable object StorageExplorer

/** Rows of one table (← `StorageModelListViews.swift`). */
@Serializable data class StorageModelList(val modelName: String)

/** All fields of one row (← `StorageRecordDetailViews.swift`). */
@Serializable data class StorageRecordDetail(val modelName: String, val rowId: Long)

/** The five bottom-bar tabs, in iOS order. */
enum class RootTab(
    val route: Any,
    val routeClass: kotlin.reflect.KClass<*>,
    val testTag: String,
) {
    SYNC(SyncHome, SyncHome::class, "rootTab.sync"),
    WALLETS(WalletsHome, WalletsHome::class, "rootTab.wallets"),
    IDENTITIES(IdentitiesHome, IdentitiesHome::class, "rootTab.identities"),
    DASHPAY(DashPayHome, DashPayHome::class, "rootTab.dashpay"),
    SETTINGS(SettingsHome, SettingsHome::class, "rootTab.settings"),
}
