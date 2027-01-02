# SwiftExampleApp → KotlinExampleApp Parity Checklist

> Executable capability status and authoritative totals live in
> [`docs/sdk/sdk-parity-manifest.json`](../../docs/sdk/sdk-parity-manifest.json).
> The rendered summary is not committed: read it in the job summary of the
> "Build and test Kotlin SDK" CI run, or print it locally with
> `python3 scripts/check_sdk_parity_manifest.py --print-summary`.
> This checklist remains the detailed view-by-view mapping.

One row per Swift view in
`packages/swift-sdk/SwiftExampleApp/SwiftExampleApp/Views/**` and
`.../Core/Views/`. Android paths are relative to
`packages/kotlin-sdk/KotlinExampleApp/app/src/main/java/org/dashfoundation/example/`.

Status legend:

- **ported** — feature-equivalent on Android (UI shape may be Material,
  testTags reuse the iOS accessibility identifiers).
- **partial** — screen exists and is navigable; the noted piece is
  missing (usually a submit path surfacing the named-missing-export
  dialog).
- **deferred** — not built (or built as a stub) because the backing FFI
  is not bridged into `rs-unified-sdk-jni`; the missing export is named.

## Views/

| Swift file | Android file / route | Status |
| --- | --- | --- |
| AddIdentityKeyView.swift | ui/identity/AddIdentityKeyScreen.kt · `AddIdentityKey` | ported — full form (locked purpose/level/type combos, contract-bounds picker, auto-assigned slot) + submit over `IdentityUpdates.update`; slot derive by key type via `IdentityNative.deriveIdentityKeyOfTypeWithResolver` (private key Keystore-persisted, Rust's key data in the update row). The key type picker lists the types the wallet derives, as `platform_wallet_addable_identity_key_types` is not bridged, and there are no expiry and budget fields |
| AddressFundFromAssetLockProgressView.swift | ui/funding/AddressFundProgressScreen.kt · `AddressFundProgress` | ported (controller/coordinator dismissal-safe like iOS) |
| AddressQueriesView.swift | ui/diagnostics/AddressQueriesScreen.kt · `AddressQueries` | ported — single + batch execution wired over the now-bridged `Sdk.addresses.fetchInfo` / `fetchInfos` (`dash_sdk_address_fetch_info` / `dash_sdk_addresses_fetch_infos`), plus the local Platform-address browser |
| BannedAddressesView.swift | ui/diagnostics/BannedAddressesScreen.kt · `BannedAddresses` | ported — live ban list from `PlatformWalletManager.addressBanInfo()` (the now-bridged `platform_wallet_manager_address_ban_info`), keeping the iOS empty-state semantics |
| ContestDetailView.swift | ui/identity/ContestDetailScreen.kt · `ContestDetail` | ported — live contenders/tallies/winner via the bridged `Voting.contestedResourceVoteState` (`dash_sdk_contested_resource_get_vote_state`, DocumentsAndVoteTally); masternode vote casting (TowardsIdentity / Abstain / Lock + pro_tx_hash / voting-key form) via `VoteCasting.castVote` (`dash_sdk_contested_resource_cast_vote`). The bridged read carries no poll end time (iOS's wallet path does), so the status row derives from winner presence and the countdown bar is omitted |
| ContractsTabView.swift | ui/contracts/ContractsHomeScreen.kt · `ContractsHome` | ported |
| CountDocumentsView.swift | ui/contracts/CountDocumentsScreen.kt · `CountDocuments` | ported |
| CreateIdentityView.swift | ui/identity/CreateIdentityScreen.kt · `CreateIdentity` | partial — fresh Core, Platform-address, and shielded funding are wired. Existing-lock registration recovery selects the exact Rust-tracked outpoint, guards its identity/key index, and reaches compiled JNI tracked-lock list/free and registration/top-up resume bridges. Remaining gates are external-function/device execution across process death, resolver teardown, and foreign-wallet error mapping |
| DPNSTestView.swift | ui/identity/DpnsTestScreen.kt · `DpnsTest` | ported |
| DataContractDetailsView.swift | ui/contracts/DataContractDetailsScreen.kt · `ContractDetail` | ported (incl. group drill-in) |
| DiagnosticsView.swift | ui/diagnostics/DiagnosticsScreen.kt · `Diagnostics` | ported — "Run All Queries" executes every bridged registry query against the shared testnet fixtures (the registry now covers the iOS catalog); adds environment / sync-state / DB-count sections |
| DocumentFieldsView.swift | ui/contracts/DocumentFieldsScreen.kt · `DocumentFields` | ported |
| DocumentTypeDetailsView.swift | ui/contracts/DocumentTypeDetailsScreen.kt · `DocumentTypeDetail` | ported |
| DocumentWithPriceView.swift | ui/contracts/DocumentWithPriceScreen.kt · `DocumentWithPrice` | ported — debounced document-id probe (price / owner / ownership badging via `Documents.fetch`), plus the purchase (`DocumentTransactions.purchase` → `platform_wallet_document_purchase`) and owner set-price (`DocumentTransactions.setPrice` → `platform_wallet_document_set_price`) submit flows that live in `PurchaseDocumentView` / the set-price sheet on iOS, hosted as one screen; entries from DocumentsScreen rows ("Price…") and the transition catalog |
| DocumentsView.swift | ui/contracts/DocumentsScreen.kt · `Documents` | ported (query role; viewer role in DocumentFieldsScreen; row-level Purchase… / Set Price… actions drill into DocumentWithPriceScreen; create routes to CreateDocumentScreen and replace / delete / transfer route to DocumentActionsScreen through the transition catalog) |
| ~~FriendsView.swift~~ (deleted upstream) | — (retired) | retired — deleted by PR #3841 and superseded by the first-class DashPay tab; `FriendsScreen.kt` and its `Friends` route were removed in milestone K3. See the **Views/DashPay/** section below |
| FundFromAssetLockPlatformAddressView.swift | ui/funding/FundFromAssetLockScreen.kt · `FundFromAssetLock` | ported — submit picks a fresh unused Platform address and funds via the now-bridged `platform_address_wallet_fund_from_asset_lock_signer` (+ resume variant on `ManagedPlatformWallet`); coordinator/progress/pending list drive the flow. Third-party payee: `ManagedPlatformWallet.fundFromAssetLockExternal` / `resumeFundFromAssetLockExternal` bind `platform_address_wallet_[resume_]fund_from_asset_lock_external_signer` (SDK only, no UI — Swift's example app has none either); the external fund takes a required `onAssetLockBuilt` callback reporting the lock's outpoint before broadcast (informational: the wallet records the recipients with the lock; the owned fund still passes none). An interrupted one is read with `assetLockPlatformAddressRecipients` and resumed with `resumeFundFromAssetLockToRecordedRecipients`, which the form's resume mode calls for a lock that records its recipients. When the network can no longer make that payment (`externalFundingIsUnpayable`), the form offers, after a confirmation, to take the money back with `refundUnpayableExternalFunding`. Deliberate divergence: Kotlin has no recipient preflight (Swift's `fundFromAssetLockExternalPreflight`); `platform-wallet` owns those rules, so Kotlin accepts what Rust accepts |
| TransferPlatformAddressView.swift (ADDR-02, #3923) | ui/credits/TransferPlatformAddressScreen.kt · `TransferPlatformAddress` | ported — wallet-signed DIP-17 credit transfer via the now-bridged `platform_address_wallet_transfer` (`ManagedPlatformWallet.transferCredits`, AUTO selection, null inputs/fee-strategy); source account + destination (own-wallet / external P2PKH hash) + amount only; gate reads version-locked `minInput`/`minOutput` via `walletPlatformAddressMinAmounts`. Launched from WalletDetailScreen's Platform Credits section |
| WithdrawPlatformAddressView.swift (ADDR-04, #3923) | ui/credits/WithdrawPlatformAddressScreen.kt · `WithdrawPlatformAddress` | ported — wallet-signed full-balance DIP-17 withdrawal to a Core L1 address via the now-bridged `platform_address_wallet_withdraw_to_address` (`ManagedPlatformWallet.withdrawCredits`); submit gated on `platform_address_wallet_preflight_withdrawal` (`preflightWithdrawal`, off the main thread on `Dispatchers.IO`), and when the gate refuses, the advisory "why not" from `preflightWithdrawalReason` (`platform_address_wallet_preflight_withdrawal_reason`) renders under the status row; Fibonacci fee-rate picker mirrors `WithdrawalCoreFeeRates`. Launched from WalletDetailScreen's Platform Credits section. The SDK also bridges Swift's partial-amount `withdraw(accountIndex:coreAddress:inputs:…)` as the list-based `withdrawCredits(coreAddress, inputs, …)` overload (EXPLICIT input selection, JNI `walletPlatformAddressWithdrawExplicit`); like SwiftExampleApp, the screen does not call it, and its caller is the Android wallet (dashwallet-ios uses the Swift overload) |
| GroupDetailView.swift | ui/contracts/GroupDetailScreen.kt · `GroupDetail` | ported — members resolved against local identities; adds live open-proposals via bridged `Groups.pendingActions` |
| GroveDBPathElementsView.swift | ui/contracts/GroveDBPathElementsScreen.kt · `GroveDbPathElements` | ported — path/keys JSON form + DPNS-contract preset over the bridged `SystemQueries.groveDbPathElements` (`dash_sdk_system_get_path_elements`); entry from the Platform Queries list, mirroring the iOS placement |
| IdentitiesView.swift | ui/identity/IdentitiesHomeScreen.kt · `IdentitiesHome` | ported |
| IdentityDetailView.swift | ui/identity/IdentityDetailScreen.kt · `IdentityDetail` | partial — Android reaches the compiled shared one-fetch `platform_wallet_sync_contested_dpns_names` + full cached `managed_identity_get_contested_dpns_names` JNI path, removes the eight-label probe cap, preserves loading/error/unavailable state with retry, and frees cached arrays through an RAII guard. Android identity persistence still drops contested snapshots on restore with no schema slot before reserved v8 invitations; allocation-failure/device and restart gates remain |
| PrivateBalanceSection.swift (https://github.com/dashpay/platform/pull/7999) | ui/identity/PrivateBalanceSection.kt | ported — an identity's private balance and the move to the wallet's shielded balance (`shieldedPlanSpend` → confirm → `shieldedTransfer` against the plan). Adapted: the transfer runs in `ShieldedTransferCoordinator` with the Send form's; one that may have been sent holds the wallet by the wallet's own hold (`shieldedTransferHold`), shown above the section with its release; the confirmation is a dialog |
| IdentityKeyAddition.swift | services/IdentityKeyAdditionFlow.kt | ported — derive → Keystore-persist → `IdentityPubkey` flow with the real keypair deriver injected (`PlatformWalletManager.deriveIdentityKeyPair`); slot assignment, Drive-combination validation, scalar scrubbing |
| KeyDetailView.swift | ui/identity/KeyDetailScreen.kt · `KeyDetail` | ported — incl. **Add Private Key** (`PlatformWalletManager.importIdentityPrivateKey`) and the Key Status section: destructive Disable Key, offered as the wallet answers (`IdentityUpdates.keyDisableRefusal`, `platform_wallet_identity_key_disable_refusal`), with confirm dialog, submitting through the bridged `IdentityUpdates.disableKeys` (`platform_wallet_update_identity_with_signer`) |
| KeychainExplorerView.swift | ui/diagnostics/KeystoreExplorerScreen.kt · `KeystoreExplorer` | ported (adapted: WalletStorage entries masked + AndroidKeyStore aliases; adds biometric-gated mnemonic reveal) |
| KeysListView.swift | ui/identity/KeysListScreen.kt · `KeysList` | ported — toolbar Add action opens AddIdentityKeyScreen (← the AddIdentityKeyView sheet) |
| LiveEventsView.swift | ui/diagnostics/LiveEventsScreen.kt · `LiveEvents` | ported: one filter at a time, documents on a contract id with an optional document type or the active wallet's platform addresses (the smallest wallet id, as the sync services pick it); Start, Stop and "Resume from saved height"; each event's kind, height, hash and matched filters, newest first; the resume height Rust reports, saved per filter and network in DataStore. `LiveEventsViewModel` owns the subscription (`Sdk.subscribeToEvents`), so no screen holds the native handle. Reached from the Platform Queries list (`systemQueries.liveEventsLink`). The controls shared with the Swift view carry its accessibility identifiers as testTags; `liveEvents.filter.documents`, `liveEvents.filter.addresses` and `liveEvents.savedHeight` are Android's own. JVM-tested view model; not run against a network at protocol version 16 |
| LoadIdentityView.swift | ui/identity/LoadIdentityScreen.kt · `LoadIdentity` | ported |
| LocalDataContractsView.swift | ui/contracts/LocalDataContractsScreen.kt · `LocalContracts` | ported |
| OptionsView.swift | ui/settings/SettingsScreen.kt · `SettingsHome` (+ AboutSheet.kt) | ported — Network/SPV/Data/Platform/About sections incl. About bottom sheet |
| PendingPlatformFundFromAssetLocksList.swift | ui/funding/AddressFundProgressScreen.kt (`PendingAssetLocksList`) | ported (embedded in IdentitiesHome, matching iOS) |
| PendingRegistrationsList.swift | ui/identity/RegistrationProgressScreen.kt (`PendingRegistrationRow`) | ported (embedded in IdentitiesHome) |
| PlatformQueriesView.swift | ui/contracts/QueryDetailScreen.kt (`QueriesListScreen`) · `QueriesList` | ported — the Decision Proposals link (`votingQueries.decisionProposalsLink`) opens `DecisionProposalsList` and the Multiple Choice Proposals link (`votingQueries.multipleChoiceProposalsLink`) opens `MultipleChoiceProposalsList`; the seven decision proposal reads and the eight multiple choice proposal reads have registry rows kept out of Run All Queries; the registry now spans the iOS query catalog (adapted: one flat Material list instead of 12 category groups) plus the dedicated GroveDB Path Elements / Address Queries / Run All Queries entries |
| PlatformStateTransitionsView.swift | ui/transitions/StateTransitionsScreen.kt · `StateTransitions` | ported (iOS file is a trivial wrapper around StateTransitionsView) |
| QueryDetailView.swift | ui/contracts/QueryDetailScreen.kt · `QueryDetail` | ported for the bridged registry |
| QuickBasicTokenView.swift | ui/tokens/QuickBasicTokenScreen.kt · `QuickBasicToken` | ported — contract-registration submit wired via `ManagedPlatformWallet.dataContracts.create` (`platform_wallet_create_data_contract_with_signer`) |
| RecoverWalletsSheet.swift | ui/wallet/RecoverWalletsFlow.kt | ported |
| RegisterContractSourceView.swift | ui/contracts/RegisterContractSourceScreen.kt · `RegisterContractSource` | ported — the manual JSON-editor source path broadcasting via `ManagedPlatformWallet.dataContracts.create` (`platform_wallet_create_data_contract_with_signer`); the quick-token source lives in QuickBasicTokenScreen |
| RegisterNameView.swift | ui/identity/RegisterNameScreen.kt · `RegisterName` | ported — availability check + registration live; contest-status badge deferred (`dash_sdk_dpns_is_contested_username`), drill-in to ContestDetail wired |
| RegistrationProgressView.swift | ui/identity/RegistrationProgressScreen.kt · `RegistrationProgress` | ported |
| SearchWalletsForIdentitiesView.swift | ui/identity/SearchWalletsForIdentitiesScreen.kt · `SearchWalletsForIdentities` | ported |
| SeedShieldedPoolView.swift | ui/shielded/SeedShieldedPoolScreen.kt · `SeedShieldedPool` | ported — submit wired to `platform_wallet_manager_shielded_seed_pool_notes` (via `PlatformWalletManager.seedShieldedPoolNotes`) with the per-batch progress callback; idle→in-flight→completed/failed phase machine + dismissal gate mirror Swift |
| SelectMainNameView.swift | ui/identity/SelectMainNameScreen.kt · `SelectMainName` | ported |
| ShieldedFundFromAssetLockProgressView.swift | ui/shielded/ShieldedFundProgressScreen.kt · `ShieldedFundProgress` | ported |
| ShieldedFundFromAssetLockView.swift | ui/shielded/ShieldedFundScreen.kt · `ShieldedFund` | ported — submit wired to `platform_wallet_manager_shielded_fund_from_asset_lock` (via `PlatformWalletManager.shieldedFundFromAssetLock`); recipient defaults to the wallet's bound shielded address (`platform_wallet_manager_shielded_default_address`) or a pasted 43-byte override; runs through the coordinator/controller/progress flow (resume variant on `shieldedResumeFundFromAssetLock` also bridged) |
| StateTransitionsView.swift | ui/transitions/StateTransitionsScreen.kt · `StateTransitions` | ported |
| StorageExplorerView.swift | ui/storage/StorageExplorerScreen.kt · `StorageExplorer` | ported |
| StorageModelListViews.swift | ui/storage/StorageModelListScreen.kt · `StorageModelList` | ported |
| StorageRecordDetailViews.swift | ui/storage/StorageRecordDetailScreen.kt · `StorageRecordDetail` | ported |
| SumAverageDocumentsView.swift | ui/contracts/SumAverageDocumentsScreen.kt · `SumAverageDocuments` | ported |
| TokenActionPermissionsView.swift | ui/tokens/TokenActionPermissionsScreen.kt · `TokenActionPermissions` | ported — live balance (`calculateTokenId` + `getIdentityTokenBalances`) + on-chain pause reconciliation (`getTokenStatuses`) now bridged and wired, with persisted fallback |
| TokenDetailsView.swift | ui/tokens/TokenDetailsScreen.kt · `TokenDetail` | ported |
| TokenSearchView.swift | ui/tokens/TokenSearchScreen.kt · `TokenSearch` | ported |
| TokensView.swift | ui/tokens/TokensScreen.kt · `TokensHome` | ported |
| TopUpIdentityView.swift | ui/credits/TopUpIdentityScreen.kt · `TopUpIdentity` | ported — funding-input enumeration now bridged (`walletAddressesWithBalances` → `platform_address_wallet_addresses_with_balances`); submit greedily packs balance-carrying addresses and credits via the top-up FFI |
| TransferCreditsView.swift | ui/credits/TransferCreditsScreen.kt · `TransferCredits` | ported |
| TransitionCategoryView.swift | ui/transitions/TransitionCategoryScreen.kt · `TransitionCategoryRoute` | ported |
| TransitionDetailView.swift | ui/transitions/TransitionDetailScreen.kt · `TransitionDetailRoute` | partial — all 23 catalog definitions now execute through inline actions or dedicated routes, including data-contract update and document create / replace / delete / transfer. The remaining adaptation is `identityUpdate`'s add-keys sub-path, which stays on the dedicated AddIdentityKey flow because the catalog form only exposes the disable-key path |
| TransitionInputView.swift | ui/transitions/TransitionDetailScreen.kt (input rows) | ported (component folded into the detail screen) |
| WalletMemoryExplorerView.swift | ui/diagnostics/WalletMemoryExplorerScreen.kt · `WalletMemoryExplorer` | partial — wallets map, balances, SPV progress/tip, `is*SyncRunning` liveness live; per-wallet drill-downs deferred on `platform_wallet_manager_*` snapshot exports |
| WithdrawCreditsView.swift | ui/credits/WithdrawCreditsScreen.kt · `WithdrawCredits` | ported |

## Views/DashPay/

The first-class DashPay tab added by PR #3841 (replacing the old
`FriendsView`), ported in milestone K3. All screens live under
`ui/dashpay/`; testTags reuse the iOS `dashpay.*` accessibility identifiers
verbatim. Documented deviations from iOS are listed after the table.

| Swift file | Android file / route | Status |
| --- | --- | --- |
| DashPayTabView.swift | ui/dashpay/DashPayTabScreen.kt · `DashPayHome` | ported — wallet-backed identity picker (`observeWalletOwnedByNetwork`), received-from-contacts balance (`accountBalances` typeTag 12, re-read after each sweep) and the private payments from contacts below it (`receivedShieldedPayments`), the seedless-unlock banner off `dashPayUnlockStatus` (seed-mismatch / draining / pending-account-builds → `unlockWalletFromKeystore`), pull-to-refresh + toolbar refresh (`dashPaySyncNow`), and the card that offers the keys an identity lacks for contact requests (DashPayKeysCard.swift · ui/dashpay/MissingDashPayKeysCard.kt: the classical DashPay keys and the key exchange keys, one update at a time). Adapted: the Contacts/Requests **segmented control is replaced by nav-section rows** (`dashpay.openContacts` / `dashpay.openRequests` / …), so `dashpay.segment` / `dashpay.profileHeader` / `dashpay.usernamePrompt` are not reproduced |
| ContactsView.swift | ui/dashpay/ContactsScreen.kt · `DashPayContacts` | ported — established-contacts both-direction grouping over Room `observeContactRequests`, hidden excluded, cached name/avatar via `observeContactProfiles` + the meta store, search, Hidden recovery link, pull-to-refresh, which reads the contact requests too; "No contacts yet" stands only after a read that went to the end (ContactRequestReads.swift · ui/dashpay/ContactRequestReads.kt) |
| ContactRequestsView.swift | ui/dashpay/ContactRequestsScreen.kt · `DashPayRequests` | ported — incoming (Accept via `acceptIncomingContactRequest`, on the route Rust names with `Dashpay.contactRequestRoute`: `acceptContactRequestReplyingInKind`, or `acceptContactRequestThroughKeyExchange` after "Accept privately?"; what a row offers follows the wallet's answer (ContactRequestAnswers.swift · ui/dashpay/ContactRequestAnswers.kt), and a row that waits for an earlier request has the sync that settles it) / Ignore via `ignoreContactSender`, per-row in-flight + inline error + optimistic-removal overlay) and outgoing pending; incoming avatars are never loaded (IP-leak avoidance). Adapted: the cross-screen optimistic-**sent** overlay is dropped (AddContact is a separate route, not a shared `@Binding`); every reply runs on the application scope (`ContactRequestCoordinator`), and its row shows that it runs when the screen is opened again; "No pending requests" stands only after a read that went to the end (ContactRequestReads.swift · ui/dashpay/ContactRequestReads.kt) |
| AddContactView.swift | ui/dashpay/AddContactScreen.kt · `DashPayAddContact` | ported — 300 ms-debounced DPNS search (`searchDpnsNames`), paste-id (32-byte base58 gate), preview card, optional account label, collision dialog (Accept vs Continue anyway), and scan-to-send via `sendContactRequestFromQr` (`dashpay.addViaQR` toolbar → the shared QR scanner). Follows the route Rust names for the recipient (ContactRequestRoutes.swift · ui/dashpay/ContactRequestRoutes.kt): a request through a key exchange goes out with `sendKeyExchangeContactRequest`, and from a scanned code, after asking, with `sendKeyExchangeContactRequestFromCode` (AddViaQRSheet.swift). What it offers follows the wallet's answer about the recipient, or the owner of a scanned code (ContactRequestAnswers.swift). Adapted: the scan has no sheet of its own, so its questions and errors show on this screen; every request runs on the application scope (`ContactRequestCoordinator`) and the form is kept (`AddContactForm`), as an activity rotation recreates the screen. Records the DPNS hint into the meta store on success |
| ContactDetailView.swift | ui/dashpay/ContactDetailScreen.kt · `DashPayContactDetail` | ported — header (cached profile + account label), Send Dash (opens the payment sheet, disabled on broken channel; a line in its place for a contact whose request came through a key exchange, ui/dashpay/SendDashEntry.kt), payment history (Core: `refreshDashPayPayments`, for which Rust stores the rows again → `observePayments`; private: `receivedShieldedPayments`, sorted newest-first client-side), and alias/note editors (AlertDialogs, same `dashpay.detail.{alias,note}.{field,save,cancel}` tags as the Swift sheets) + hide toggle via `setContactInfo` **surfacing the DIP-15 deferred / watch-only publish notices**, and the button that sends a contact a new private address (KeyExchangeRotationSection.swift · ui/dashpay/KeyExchangeRotationSection.kt), and **Pay privately** at the private address the contact's latest request carries (ui/dashpay/PayPrivatelySection.kt), which opens the Send form with that contact fixed as the recipient. Adapted: the payment runs on the application scope (`ContactRequestCoordinator`), as an activity rotation recreates the screen |
| SendDashPayPaymentSheet.swift | ui/dashpay/SendDashPayPaymentSheet.kt | ported — hosted as a `ModalBottomSheet` from ContactDetail; amount (decimal DASH → duffs) + balance check, `sendPayment` → txid (reversed-hex via `txidDisplayHex`), then always `refreshDashPayPayments` (Rust stored the payment when it sent it). No memo field (matches iOS — DashPay payments have no on-chain memo slot). Uses `Balance.confirmed` as spendable (Kotlin `Balance` has no `spendable`) |
| DashPayProfileView.swift | ui/dashpay/DashPayProfileScreen.kt · `DashPayProfile` | ported — read-only display (avatar / name / DPNS / public message / id) + the contact code (`showContactCode` rendered with the ZXing `generateQrBitmap` helper; ui/dashpay/ContactCode.kt); folds in the companion editor (inline edit mode → `createOrUpdateProfile`, doCreate when no profile exists) |
| IgnoredContactsView.swift | ui/dashpay/IgnoredContactsScreen.kt · `DashPayIgnored` | ported — `observeIgnoredSenders` list with Un-ignore (`unignoreContactSender`), optimistic removal + per-row in-flight/error |
| HiddenContactsView.swift | ui/dashpay/HiddenContactsScreen.kt · `DashPayHidden` | ported — client-side hidden-established grouping with Unhide (`setContactInfo displayHidden=false`, preserving alias/note) + sync kick |
| DashPayContactMeta.swift | ui/dashpay/DashPayContactMeta.kt (+ DashPayJson.kt) | ported — `DashPayContactMetaStore` (SharedPreferences, same key shape, `version` StateFlow), `dashPayContactDisplayName` precedence, `txidDisplayHex`, the `DashPayAvatar` composable (Coil), plus the org.json parsers for profile / DPNS-search / account-balance / payment reads |
| InvitationsView.swift | ui/dashpay/InvitationsScreen.kt · `DashPayInvitations` | ported — Room-Flow sent-invitations list (`InvitationDao.observeAll`, filtered to loaded wallets, per-row wallet-scoped reclaim entry on `Created` rows), status badges, toolbar entries on the DashPay tab (`dashpay.openSentInvitations` / `dashpay.claimInvitation`) |
| CreateInvitationSheet.swift | ui/dashpay/CreateInvitationSheet.kt | ported — default 0.03 DASH + Rust's bounds (the minimum asked from the network, with retry; Create waits for it), contact-request-back toggle (username-gated), `Dashpay.createInvitation`, in-memory QR + text-only share + sensitive/auto-cleared clipboard copy (Android has no local-only/expiring clipboard — documented gap) |
| ClaimInvitationSheet.swift | ui/dashpay/ClaimInvitationSheet.kt | ported — paste/deep-link seed → `parseInvitation` preview, with the amount asked from the network (`invitationClaimStatusForThisWallet`) and a non-blocking "may be too small" warning (`invitationAmountCheck`) → pre-persist of Rust's key set (six keys from protocol version 16, the last two bound to `keyExchange`; below it the four own keys plus the classical DashPay pair, added only where `NewIdentityKeySet.takesClassicalDashPayKeys` says so) → `claimInvitation` (fresh-invitee capable), post-claim DPNS resolve → the route Rust names → "Add \<username\>?" → contact request, through a key exchange where the route says so. Adapted: deep links park until a wallet exists instead of iOS's walletless drop (flagged upstream) |
| ReclaimInvitationSheet.swift | ui/dashpay/ReclaimInvitationSheet.kt (+ InvitationReclaimLogic.kt) | ported — top-up / register targets (`reclaimInvitationAsTopUp` / `reclaimInvitationAsNewIdentity`, the only `consumeInvitationVoucher = true` call sites; register = Rust's own key set, no DashPay pair), `reclaimInFlight` marker discipline, verbatim outcome classifier + copy (unit-pinned matrix) |

**Deviations from iOS (all intentional, K3):**

1. **Hub uses nav-section rows, not a segmented control.** The DashPay tab navigates to `DashPayContacts` / `DashPayRequests` routes instead of embedding a `[Contacts | Requests]` picker — a cleaner Compose fit. `dashpay.segment` / `dashpay.profileHeader` / `dashpay.profileHeader.setup` / `dashpay.usernamePrompt` are not reproduced; Ignored + Hidden are surfaced as hub rows (iOS gated Hidden behind a Contacts link, which the Kotlin ContactsScreen also keeps).
2. **Active-identity selection is in-memory** (`remember(network)`) — resets on network switch (matching iOS) but is not persisted across launches (iOS uses `@AppStorage`).
3. **Optimistic-sent overlay dropped** — AddContact is its own route, so a just-sent request appears once the post-send sync persists its outgoing row.
4. **Incoming-request avatars are always null** (IP-leak avoidance), matching iOS.
5. **Signing** uses the manager's `signerHandle` + `mnemonicResolverHandle` directly (the KeystoreSigner behind them is auth-gated internally) — no per-screen biometric prompt.

**Tests:** `androidTest/DashPayTabUITest.kt` ports the network-free launch-and-render flows from `DashPayTabUITests.swift` (recognized-state gating + hub entry points), adapted for the nav-section deviation.

**SDK calls for host wallets, no screen:** `Dashpay.resolveDpnsName` (`platform_wallet_resolve_dpns_name`, port of Swift `ManagedPlatformWallet.resolveDpnsName(_:)`: the 32-byte id, or null for an unregistered name), `Dashpay.reservePaymentAddress` (`platform_wallet_reserve_dashpay_payment_address`, port of Swift `reserveDashPayPaymentAddress(fromIdentityId:toContactIdentityId:)`, keyed through the manager's `mnemonicResolverHandle`) and `PlatformWalletManager.fetchDashPayProfile` (`platform_wallet_manager_fetch_dashpay_profile`, port of Swift `PlatformWalletManager.fetchDashPayProfile(identityId:)`: any identity's profile read from the network with proof, in the JSON shape of `Dashpay.getProfile`, or null), one JNI export each in `rs-unified-sdk-jni/src/dashpay.rs`. Their caller is a host wallet: the example app's screens keep resolving names through the SDK-level `Sdk.dpns.resolve` and reading profiles from the caches. Compile-verified; `FfiSmokeTest.dashPayHostWalletSymbolsBindAndRejectInvalidInput` checks the symbols and has not been run on a device yet. Status: manifest row `dashpay.host_wallet_calls`.

## Views/DecisionProposals/

Decision proposals (protocol version 15). The Kotlin SDK bridges every
`dash_sdk_decision_proposal_*` function and the platform wallet's
`platform_wallet_decision_proposal_create` / `_edit` one JNI export each
(`rs-unified-sdk-jni/src/decision_proposals.rs`); `Sdk.decisionProposals`
reads and votes, and `PlatformWalletManager.decisionProposals` creates and
edits, one native call each. Compile-verified; the device run waits on a
rebuilt `libdash_sdk_jni.so` and a network at protocol version 15.

| Swift file | Android file / route | Status |
| --- | --- | --- |
| DecisionProposalsView.swift | ui/identity/DecisionProposalsScreen.kt · `DecisionProposalsList` | ported: Open / Mine / Newest listings, paged, over `Sdk.decisionProposals.listByEndDate` / `listByOwner` / `listByCreatedAt`; reached from the Platform Queries list (`votingQueries.decisionProposalsLink`) as on iOS |
| DecisionProposalDetailView.swift | ui/identity/DecisionProposalDetailScreen.kt · `DecisionProposalDetail` | ported: proposal, rule, poll state (open tallies or finished result) and poll id; masternode vote and answer lookup over `castVote` / `masternodeVote` with the contest screen's credential form (voting key masked, FLAG_SECURE held while the dialog is open) |
| DecisionProposalFormViews.swift | ui/identity/DecisionProposalsScreen.kt · `CreateDecisionProposal` (create); ui/identity/DecisionProposalDetailScreen.kt (edit dialog) | ported: create through `PlatformWalletManager.decisionProposals.create` (`platform_wallet_decision_proposal_create`, returning the proposal id and the confirmed document); edit through `.edit` (`platform_wallet_decision_proposal_edit`; the wallet picks the signing key and a concurrent edit is refused with consensus code 40106). The create runs in a back-stack-entry ViewModel with Back held while it runs, and the edit dialog cannot be dismissed while it runs. The end date is entered as days from now rather than with a date picker; both pass it through `dash_sdk_decision_proposal_get_end_date` (Kotlin `Sdk.decisionProposals.endDate`, Swift `SDK.decisionProposalEndDate`) before the create |

Multiple choice proposals (protocol version 15): questions answered by the
choices entered for them. The Kotlin SDK bridges every
`dash_sdk_multiple_choice_proposal_*` function and the platform wallet's
`platform_wallet_multiple_choice_proposal_create` / `_edit` / `_enter_choice`
one JNI export each (`rs-unified-sdk-jni/src/multiple_choice_proposals.rs`);
`Sdk.multipleChoiceProposals` reads, reads the processing fee and the contest
fund, and votes, and `PlatformWalletManager.multipleChoiceProposals` creates,
edits and enters a choice, one native call each. Compile-verified, with JVM
tests of the JSON decoding and of the app's form and submission logic; the
device run waits on a rebuilt `libdash_sdk_jni.so` and a network at protocol
version 15.

| Swift file | Android file / route | Status |
| --- | --- | --- |
| MultipleChoiceProposalsView.swift | ui/identity/MultipleChoiceProposalsScreen.kt · `MultipleChoiceProposalsList` | ported: Mine / Newest listings, paged, over `Sdk.multipleChoiceProposals.listByOwner` / `listByCreatedAt`; reached from the Platform Queries list (`votingQueries.multipleChoiceProposalsLink`) as on iOS |
| MultipleChoiceProposalDetailView.swift | ui/identity/MultipleChoiceProposalDetailScreen.kt · `MultipleChoiceProposalDetail` | ported: proposal, its choices with their tallies while the vote runs, the outcome and the kept choice once it ended (`vote` / `keptChoice`); masternode vote and answer lookup over `castVote` / `masternodeVote` with the contest screen's credential form (voting key masked, FLAG_SECURE held while the dialog is open, no dismissal while a call runs), the answers being the vote's choices by document id, none of the choices and abstain |
| MultipleChoiceProposalFormViews.swift | ui/identity/MultipleChoiceProposalsScreen.kt · `CreateMultipleChoiceProposal` (create); ui/identity/MultipleChoiceProposalDetailScreen.kt (enter a choice and edit dialogs) | ported: create through `PlatformWalletManager.multipleChoiceProposals.create` (`platform_wallet_multiple_choice_proposal_create`), showing the processing fee read through `Sdk.multipleChoiceProposals.processingFee`; enter a choice through `.enterChoice` (`platform_wallet_multiple_choice_proposal_enter_choice`), showing the contest fund read through `choiceFundToJoin`; edit through `.edit` (`platform_wallet_multiple_choice_proposal_edit`), sending only the changed fields, with keep / set / remove for the url and the description document. The create and the choice entry each run in a back-stack-entry ViewModel with Back held while they run, and the dialogs cannot be dismissed while they run. Adapted: the choice entry and the edit are dialogs of the detail screen rather than pushed views. Who may enter a choice and how long the edit stays open are left to Platform, which refuses what it does not accept |

## Views/EmergencySwitches/

Emergency switches (protocol version 16). `Sdk.emergencySwitches.snapshot()`
reads them through `EmergencySwitchesNative.getSwitches`
(`dash_sdk_emergency_switches_get`), with the protocol version, height and time
of the block that answered; Rust decides which switches exist at that block's
protocol version, their names, and whether each is paused at that block's time.
Compile-verified, with JVM tests of the JSON decoding and of the screen's load
states and wording; the device run waits on a rebuilt `libdash_sdk_jni.so` and
a network at protocol version 16.

| Swift file | Android file / route | Status |
| --- | --- | --- |
| EmergencySwitchesView.swift | ui/voting/EmergencySwitchesScreen.kt · `EmergencySwitchesList` | ported: every switch the SDK returns, in its order, with its state (off since, paused until, not paused), the share of evonodes that flipped it, the pause tiers spent and when the last pause ended, under an all-clear or incident summary with the block the read describes (`emergencySwitches.block`, "As of block <height> · <date> · protocol version <n>"); read-only on both; reached from the Platform Queries list (`votingQueries.emergencySwitchesLink`) as on iOS, with the iOS identifiers (`emergencySwitches.*`) as testTags. Adapted: a toolbar Refresh only (no pull to refresh); as on iOS, a refresh keeps the list, and here its block line, until the new read returns |
| EmergencySwitchPresentation.swift | ui/voting/EmergencySwitchesViewModel.kt (`EmergencySwitchRow`, `EmergencySwitchesSummary`) | ported: the same wording, the share cut rather than rounded up; a date is the locale's medium date and short time with the zone name rather than the `yMMMdjmz` template |

## Views/Components/

| Swift file | Android file | Status |
| --- | --- | --- |
| AccessiblePicker.swift | ui/components/AccessiblePicker.kt | ported |
| RecipientPickerView.swift | ui/components/RecipientPicker.kt | ported — all three source modes (Identities / DPNS via bridged `dpnsResolve` / Manual) |

## Views/TokenActions/

| Swift file | Android file / route | Status |
| --- | --- | --- |
| CoSignProposalView.swift | ui/tokens/CoSignProposalScreen.kt · `CoSignProposal` | ported |
| PendingGroupActionsView.swift | ui/tokens/PendingGroupActionsScreen.kt · `PendingGroupActions` | ported |
| TokenBurnActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(burn)` | ported |
| TokenClaimActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(claim)` | ported |
| TokenDestroyFrozenFundsActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(destroyFrozenFunds)` | ported |
| TokenFreezeActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(freeze)` | ported |
| TokenMintActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(mint)` | ported |
| TokenPauseActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(pause)` | ported |
| TokenPurchaseActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(directPurchase)` | ported |
| TokenResumeActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(resume)` | ported |
| TokenSetPriceActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(setPrice)` | ported |
| TokenTransferActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(transfer)` | ported |
| TokenUnfreezeActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(unfreeze)` | ported |
| TokenUpdateMaxSupplyActionView.swift | ui/tokens/TokenActionScreens.kt · `TokenAction(updateMaxSupply)` | ported |
| TokenConfigChangeForm.swift | ui/tokens/TokenConfigChangeForms.kt | ported |
| TokenShieldActionView.swift | ui/tokens/TokenPoolDeposits.kt · `TokenAction(shield)` | ported |
| TokenUpdateActionTakersActionView.swift | ui/tokens/TokenConfigChangeForms.kt · `TokenAction(updatePermissions)` | ported |
| TokenUpdateConventionsActionView.swift | ui/tokens/TokenConfigChangeForms.kt · `TokenAction(setConventions)` | ported |
| TokenUpdateMainControlGroupActionView.swift | ui/tokens/TokenConfigChangeForms.kt · `TokenAction(updateMainControlGroup)` | ported |
| TokenUpdateMintingDestinationChoiceActionView.swift | ui/tokens/TokenConfigChangeForms.kt · `TokenAction(updateMintingDestinationChoice)` | ported |
| TokenUpdateNewTokensDestinationActionView.swift | ui/tokens/TokenConfigChangeForms.kt · `TokenAction(updateNewTokensDestination)` | ported |
| TokenUpdateTradeModeActionView.swift | ui/tokens/TokenConfigChangeForms.kt · `TokenAction(updateTradeMode)` | ported |

## Views/TokenHistory/

| Swift file | Android file / route | Status |
| --- | --- | --- |
| TokenHistoryView.swift | ui/tokens/TokenHistoryScreen.kt · `TokenHistory` | ported |
| TokenHistoryPresentation.swift | ui/tokens/TokenHistoryPresentation.kt | ported |
| TokenHistoryRow.swift | ui/tokens/TokenHistoryScreen.kt | ported |

## Core/Views/

| Swift file | Android file / route | Status |
| --- | --- | --- |
| AccountDetailView.swift | ui/wallet/AccountDetailScreen.kt · `AccountDetail` | ported |
| AccountListView.swift | ui/wallet/AccountList.kt | ported |
| CoreContentView.swift | ui/sync/SyncStatusScreen.kt · `SyncHome` (+ ui/MainScreen.kt tabs) | partial: the Resync section calls `PlatformWalletManager.resyncWallet` for every wallet, as on iOS. The Platform Sync section has the "Stream platform addresses" toggle (`sync.platform.streamAddressesToggle`, off by default, the privacy note as its supporting text, saved in DataStore and applied by `AppContainer` to every manager it activates) and read-only "Watch running" / "Streaming" rows over `PlatformWalletManager.isStateTransitionWatchRunning` / `isStateTransitionWatchStreaming`. Android includes the compact-filter height picker, per-wallet result state, and `PlatformWalletManager.rescanSpvFilters` over the compiled JNI rewind bridge, accurately presented as an in-memory request consumed on the next SPV tick/start. A device smoke must still prove typed-error mapping and running/stopped consumption semantics |
| PlatformAddressStreamingSection.swift | ui/sync/SyncStatusScreen.kt · `SyncHome` (Platform Sync section) | ported: the "Stream platform addresses" toggle (`sync.platform.streamAddressesToggle`, off by default, the privacy note as its supporting text), saved in DataStore and applied to every manager the app activates, with read-only "Watch running" and "Streaming" rows. Not run on a device yet. |
| CreateWalletView.swift | ui/wallet/CreateWalletScreen.kt · `CreateWallet` | ported |
| IdentitiesContentView.swift | ui/identity/IdentitiesHomeScreen.kt · `IdentitiesHome` | ported |
| QRScannerView.swift | ui/scanner/QrScannerScreen.kt · `QrScanner` | ported |
| ReceiveAddressView.swift | ui/wallet/ReceiveAddressSheet.kt | ported |
| SeedBackupView.swift | ui/wallet/SeedBackupScreen.kt · `SeedBackup` | ported |
| SendTransactionView.swift | ui/wallet/SendTransactionScreen.kt · `SendTransaction` | ported — a shielded transfer runs on the application scope (`ShieldedTransferCoordinator`, in memory only), and one that may have been sent holds the wallet by the wallet's own hold, which the form reads and shows with its release and keeps no record of (`shieldedTransferHold`, `ShieldedTransferHoldSection`; ← `ShieldedTransferHoldRows`); from a contact's page the form pays that contact from the shielded balance only (`PaidContact`). `ManagedPlatformWallet.sendToAddresses` drives the atomic finalized-transaction path (`CoreTransactionBuilder.finalizeAtomic` → `core_wallet_tx_builder_finalize` → `core_wallet_broadcast_signed_transaction`); shared Rust owns selection, reservation, signing, and broadcast classification. The SDK also bridges Swift's `shieldedShieldToRecipient` (Platform credits → a third party's Orchard address) as `PlatformWalletManager.shieldedShieldToRecipient` (JNI `FundingNative.shieldedShieldToRecipient` → `platform_wallet_manager_shielded_shield_to_recipient`); SDK only, no UI: like SwiftExampleApp, the screen does not call it, and its caller is the Android wallet. It also bridges Swift's identity-funded sibling `shieldedShieldFromIdentityToRecipient` (identity balance → a third party's Orchard address) as `PlatformWalletManager.shieldedShieldFromIdentityToRecipient` (JNI `FundingNative.shieldedShieldFromIdentityToRecipient` → `platform_wallet_manager_shielded_shield_from_identity_to_recipient`); also SDK only, no UI, and its caller is the Android wallet |
| ShieldedActivityView.swift | ui/shielded/ShieldedActivityScreen.kt · `ShieldedActivity` | ported — a received private payment names whose address it was paid to (`privatePaymentOrigins`); Android shows it on the row, having no detail sheet |
| TrackedMasternodeDetailView.swift | ui/masternodes/TrackedMasternodeDetailScreen.kt · `TrackedMasternodeDetail` | ported: record, refresh (once when opened), rename, stop tracking, and for an evonode the claimable balance and a withdrawal signed with a typed owner or payout address key (`PlatformWalletManager.verifyMasternodeKey` to read the key text, then `trackedMasternodeWithdraw`). The key is held in memory for the one attempt and never stored. Not run on a device yet. |
| TrackedMasternodesView.swift | ui/masternodes/TrackedMasternodesScreen.kt · `TrackedMasternodes` | ported: masked search (`locateMasternode`), track with a label, the tracked list (stored in Room, table `tracked_masternodes`), opened from the Identities tab (`identities.trackedMasternodes`). Not run on a device yet. |
| TransactionDetailView.swift | ui/wallet/TransactionDetailScreen.kt · `WalletTransactionDetail` | ported |
| TransactionListView.swift | ui/wallet/TransactionListScreen.kt · `WalletTransactions` | ported |
| WalletDetailView.swift | ui/wallet/WalletDetailScreen.kt · `WalletDetail` | ported |
| WalletKeyHealthSheet.swift | ui/wallet/WalletKeyHealthSheet.kt | ported — Missing keys now offer a Re-derive repair action via the bridged resolver-keyed derive FFI (`PlatformWalletManager.repairIdentityKey`) |
| WalletsContentView.swift | ui/wallet/WalletsScreen.kt · `WalletsHome` | ported |

## Totals

- **ported**: 96
- **partial**: 5 (CreateIdentityView, IdentityDetailView,
  TransitionDetailView, WalletMemoryExplorerView, and CoreContentView)
- **deferred**: 0

The manifest and its rendered summary remain authoritative for capability
totals. Partial view rows above name their concrete remaining
FFI, persistence, device, or restart gate; deliberately unavailable catalog
operations surface the missing bridge at the point of use.
