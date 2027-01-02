import Foundation
import DashSDKFFI

// MARK: - Typed result code

/// Swift mirror of the Rust `PlatformWalletFFIResultCode` enum, whose doc comment in
/// `packages/rs-platform-wallet-ffi/src/error.rs` has the rules for adding a code.
public enum PlatformWalletResultCode: Int32, Sendable {
    case success = 0
    case errorInvalidHandle = 1
    case errorInvalidParameter = 2
    case errorNullPointer = 3
    case errorSerialization = 4
    case errorDeserialization = 5
    case errorWalletOperation = 6
    case errorIdentityNotFound = 7
    case errorContactNotFound = 8
    case errorInvalidNetwork = 9
    case errorInvalidIdentifier = 10
    case errorMemoryAllocation = 11
    case errorUtf8Conversion = 12
    case errorArithmeticOverflow = 13
    case errorNoSelectableInputs = 14
    case errorWalletAlreadyExists = 15
    /// Shielded-broadcast failure, typically refused before anything was
    /// sent (no node address, or the SDK's own refusal). Whether it may run
    /// again is the result's payment class (`payment`), not this code. A node's refusal or consensus verdict is unconfirmed
    /// instead (18, or 17 for identity-create).
    case errorShieldedBroadcastFailed = 16
    /// An identity create from the pool may have reached a node (accepted, a
    /// send attempt that may have delivered it, a node's refusal or verdict),
    /// its result is not proved and a direct fetch of the derived id came
    /// back empty. The wallet keeps the notes reserved and the saved
    /// transition. The identity may already exist on chain: do not treat it
    /// as unregistered or re-submit. The FFI fills the derived id into
    /// `outIdentityId` on this code, so the caller can hold the slot.
    case errorShieldedBroadcastUnconfirmed = 17
    /// A shielded operation (shield from Platform addresses, unshield /
    /// transfer / withdrawal) may have reached a node and its result is not
    /// proved: a failed result wait, a node's refusal or a consensus verdict
    /// (a stale address nonce included). It may have executed. Spends keep
    /// their notes reserved and the saved transition for the wallet to
    /// resolve. A shield is a pending operation of the wallet, which settles
    /// by itself. Do NOT auto-retry: a retried spend signs a second
    /// transition over other notes, and a retried shield is refused
    /// (`errorPendingOperationInProgress`) until the first one is resolved.
    case errorShieldedSpendUnconfirmed = 18
    /// A shielded spend could not be built against a Platform-recorded anchor:
    /// the wallet's commitment tree isn't synced to a checkpoint Platform has
    /// recorded (an in-progress / interrupted sync leaves it mid-block). Nothing
    /// was broadcast and the notes were released. This is retryable — let the
    /// shielded sync reach a confirmed state and try again. Distinct from
    /// `errorShieldedSpendUnconfirmed`, which must NOT be retried.
    case errorShieldedNoRecordedAnchor = 19
    /// A Core transaction or Platform state transition may have executed
    /// but its outcome could not be confirmed. Reconcile the original operation
    /// before another submission. Core input protections do not apply to
    /// Platform state transitions. Do NOT auto-retry.
    case errorTransactionBroadcastUnconfirmed = 20
    /// A masternode (evonode) identity credit withdrawal may have reached a
    /// node and its remaining balance is not proved (a failed result wait, a
    /// node's refusal or a consensus verdict included). It may have executed;
    /// a retry signs a second withdrawal with the next identity nonce. Do NOT
    /// retry; re-read the claimable balance first. Only a withdrawal that
    /// failed before anything was sent keeps an ordinary, retryable code.
    case errorMasternodeWithdrawalUnconfirmed = 42
    /// The deterministic masternode list isn't available yet (SPV not
    /// running or masternode sync incomplete), so a list-backed query such
    /// as `locateMasternode` has nothing to search. Transient: retry once
    /// `spvProgress.masternodes` reports the list synced.
    case errorMasternodeListUnavailable = 46
    /// Address-nonce race: Platform rejected an address-funds transition (a
    /// transfer or withdrawal from Platform addresses, or an identity
    /// registration from them) because the submitted address nonce
    /// raced Platform's expected value (a lagging DAPI replica read). Not a
    /// retry signal: the verdict may follow an earlier dispatch that landed,
    /// so Rust classes it `.maybeSent` and not retryable. A shield does not
    /// return it (see `errorShieldedSpendUnconfirmed`), nor does an identity
    /// top-up from Platform addresses (its nonce verdict is
    /// `errorTransactionBroadcastUnconfirmed`, 20). The submitted/expected
    /// nonce values travel in the message string, not as structured fields.
    case errorAddressNonceMismatch = 21
    /// Atomic Core selection found no or insufficient unreserved UTXOs.
    case errorCoreInsufficientFunds = 22
    case errorAssetLockNotTracked = 23
    case errorAssetLockAlreadyConsumed = 24
    case errorAssetLockFundingMismatch = 25
    /// Core definitively rejected the transaction. Its reserved inputs were
    /// released and a corrected transaction may be submitted again.
    case errorTransactionBroadcastRejected = 26
    /// A quiesce/drain barrier did not complete within its budget: an
    /// in-flight sync pass was still running when a reset or
    /// sync-stop needed it provably drained. The operation failed closed —
    /// no state was wiped — and the caller should retry once sync is idle.
    /// (Not returned by `destroy`: Rust owns the callback contexts, so a
    /// straggling worker is memory-safe and merely logged there.)
    /// Also returned by SPV start, stop and storage clear while an SPV
    /// teardown is still running: stop SPV again.
    case errorShutdownIncomplete = 27
    /// Asset-lock coin selection came up short over the *permitted* funding
    /// set (dashpay/platform#4073). Nothing was built or broadcast and no
    /// funding output was consumed, so the caller may refresh its preflight
    /// and retry.
    ///
    /// **Recovery depends on the funding form** — both reach this one code,
    /// and only one of them can be retried at a smaller amount:
    /// - *exact-amount* funding carries a caller-chosen amount, so the fix is
    ///   to re-run preflight and confirm a smaller one;
    /// - a whole-account *drain* accepts no amount argument at all, so there
    ///   is nothing to lower. Its shortfall means the account's drainable
    ///   balance is under the required minimum lock floor: add funds to that
    ///   account, or lower the floor.
    ///
    /// Do not present "try a smaller amount" to the user on the drain path.
    ///
    /// The structured `available` / `required` duff amounts travel in the
    /// message string: `PlatformWalletFFIResult` carries no per-error value
    /// fields, so there are no out-params for them.
    ///
    /// Distinct from `errorCoreInsufficientFunds` (22), which is the atomic
    /// Core-send selector rather than the asset-lock builder. What the figures
    /// cover depends on the funding form: an exact-amount build pools the
    /// default source list (BIP44 + BIP32 + every DashPay contact-receiving
    /// account) and its shortfall describes that whole permitted union, while
    /// a whole-account *drain* build names exactly one account. CoinJoin funds
    /// only through the drain form.
    case errorAssetLockInsufficientFunds = 29
    /// A state transition could not be signed because the signer has no
    /// usable private key for the requested public key — restored from the
    /// structured signer completion code (dashpay/platform#4060 finding 7).
    /// Route to key repair; not retryable as-is.
    ///
    /// Also produced with no signer round-trip by
    /// `ManagedCoreWallet.signMessage`, for a message-signing address this
    /// wallet does not own — or owns only watch-only, a DashPay *external*
    /// account holding a contact's addresses.
    case errorSigningKeyUnavailable = 31
    /// A deferred (BIP70/BIP270) reservation token has outlived its funding
    /// reservation's lifetime: key-wallet's TTL may already have swept and
    /// re-selected the inputs, so acting on it could touch a newer, unrelated
    /// reservation. The call did NOT touch the network. NOT retryable in place —
    /// rebuild the payment.
    case errorStaleReservationToken = 34
    /// A deferred reservation token is unknown, already broadcast, or already
    /// released — the guard that turns a double-broadcast (or a broadcast after
    /// release) into a typed error instead of a second send. The call did NOT
    /// touch the network, but an earlier broadcast of the token may have sent
    /// the payment, so it is `.maybeSent`: let sync settle it before building
    /// the payment again. NOT retryable. (Release is idempotent and never
    /// surfaces this.)
    case errorReservationTokenConsumed = 35
    /// A deferred reservation token was minted against a different wallet
    /// *generation* than the one broadcasting it (e.g. a wallet re-created under
    /// the same id); its reservation lives in that other generation's reservation
    /// set. The call did NOT touch the network and did NOT consume the rightful
    /// owner's token. NOT retryable through this handle: rebuild the payment.
    case errorReservationWalletMismatch = 36
    // DPNS username-marketplace trade rejections (37-40) — a fresh
    // contiguous block above every prior claim, for the same reason the
    // 34-36 trio moved there.
    /// The document carries no `$price`, so it cannot be purchased (and a
    /// DPNS delist has nothing to clear). Raised by the wallet's pre-flight
    /// read and by the consensus `DocumentNotForSaleError` (40108). A verdict
    /// may follow an earlier dispatch, so whether anything executed is the
    /// result's payment class, not this code.
    case errorDocumentNotForSale = 37
    /// The listing no longer matches the price the user confirmed — either
    /// the pre-flight read disagreed, or consensus rejected the broadcast
    /// (40109) because the listing changed in between. Whether anything was
    /// purchased is the result's payment class, not this code. The message is a stable JSON
    /// detail object carrying both prices.
    case errorDocumentPriceChanged = 38
    /// The identity's credit balance cannot cover the operation (purchase
    /// price + fee reserve, or Platform's own arithmetic). Whether anything
    /// executed is the result's payment class. The message is a stable JSON detail
    /// object carrying the required and available amounts.
    case errorInsufficientIdentityCredits = 39
    /// The DPNS name is inside an active contested-name vote, so its domain
    /// document is not in the documents tree and no trade transition can
    /// reference it. Retry after the contest resolves. The message is a
    /// stable JSON detail object carrying the label and the vote end time.
    case errorContestedNameNotTradable = 40
    /// A Platform-to-shielded operation can no longer cover the requested
    /// amount plus input 0's retained fee reserve. Refresh the shield
    /// preflight and ask the user to confirm the new capacity.
    case errorShieldedInsufficientBalance = 41
    /// RESERVED — the Rust side has no code path that produces this today, so
    /// it does not currently cross the boundary. It is the TERMINAL form of
    /// the double-spend verdict: the tracked asset-lock transaction spends an
    /// outpoint a different, already-confirmed transaction of the same wallet
    /// spent first, AND that spender's block is proven to be on the finalized
    /// chain. The proof is what is missing — chainlock contexts and the
    /// wallet's applied chainlock height are height-based promotion artifacts,
    /// not evidence of finalized ancestry — so every detection reports
    /// `errorAssetLockInputContested` (48) instead, chainlocked-looking
    /// spenders included. Kept pinned so the slot stays stable for hosts and
    /// for the future emitter, which would carry the same meaning: the one
    /// code that lets a host discard the asset lock and rebuild from
    /// currently-unspent inputs. Read nothing into its absence.
    case errorAssetLockInputConflict = 47
    /// A confirmed transaction of this wallet already spent one of the tracked
    /// lock's inputs — typically a restored wallet whose rescan resurrected a
    /// UTXO one of its own earlier asset locks had already consumed. Peers drop
    /// such a double spend without replying, so the lock cannot confirm while
    /// that spender stands and an unbounded proof wait would hang. The resume
    /// still attempts recovery. With a ready transport, the sighting bounds
    /// the proof wait and this is what that wait expired with. In the
    /// `Broadcast` arm, after a readiness miss and pre-dispatch rejection, a
    /// still-standing conflict returns immediately after refreshing local
    /// finality, and the readiness-deferred retry owns the next proof wait. A
    /// `Broadcast`-status lock may also represent an earlier attempt that sent
    /// the transaction. This is the ONLY double-spend code the SDK emits,
    /// and it is PROVISIONAL: no discard licence, keep the lock tracked and
    /// retry later. A later chainlock does not upgrade it to 47 today; what a
    /// retry can resolve is a reorg dropping the sibling. Repetition licenses
    /// nothing either — a conflict that persists across sessions still does
    /// not prove finalized ancestry. Its absence is not proof of liveness —
    /// the Rust-side scan cannot see conflicts whose spender was already
    /// pruned.
    case errorAssetLockInputContested = 48
    /// Reading persisted wallet state failed on a store that reported the
    /// failure as retryable (`SQLITE_BUSY` and friends). Nothing was
    /// mutated — a load is a read. Retry later.
    case errorPersisterLoadTransient = 49
    /// Reading persisted wallet state failed permanently — a corrupt or
    /// unreadable store, or a decode that will fail identically next time.
    /// Do NOT retry; inspect the message. Constraint-class failures fold in
    /// here too: a read cannot violate one, and neither is retryable.
    case errorPersisterLoadFatal = 50
    /// Writing wallet state failed on a busy or momentarily unavailable
    /// store. **Nothing was committed** — the SDK only reports this when the
    /// persister rolls a failed changeset round back whole, so re-issuing the
    /// operation cannot double-apply part of it. Retry later.
    case errorPersisterStoreTransient = 51
    /// Writing wallet state failed permanently — a full disk, a corrupt
    /// schema, an I/O error outside the retryable class. Do NOT retry;
    /// inspect the message. The wallet rolled its in-memory state back, so
    /// the operation may be re-attempted once the fault is fixed.
    case errorPersisterStoreFatal = 52
    /// A write violated a constraint / foreign key / integrity rule.
    /// Deliberately distinct from `errorPersisterStoreFatal`: this is "the
    /// data is wrong" (a caller or schema-mapping bug) rather than "the
    /// storage engine is unhappy" (an operator problem), and the two route
    /// to different people. Do NOT retry unchanged; fix the data.
    case errorPersisterStoreConstraint = 53
    /// Rehydrating persisted platform-address state into a freshly
    /// registered wallet failed. One code rather than three: it wraps a
    /// wallet error, not a store error, so it carries no retry
    /// classification. The wrapped error's rendering is in the message.
    case errorPersisterRestore = 54
    /// An earlier identity-funded shield is unresolved. This request was not
    /// built or broadcast; wait for shielded sync before starting another.
    case errorShieldedIdentityDebitPending = 55
    /// A durable recovery record is malformed or invalid; retain it for diagnosis.
    case errorShieldedRecoveryCorrupted = 56
    /// Recovery needs its account and compatible keys; damaged ciphertext can look the same.
    case errorShieldedRecoveryKeysRequired = 57
    /// Platform returned no balance. Retrying the read is safe; ownership is unchanged.
    case errorIdentityBalanceUnavailable = 58
    /// SPV startup or teardown panicked. Not retryable: restart the app.
    case errorSpvProcessRestartRequired = 59
    /// An asset lock (a drain, or a fixed amount in many small coins) exceeds
    /// the input cap. A fresh build submitted nothing; a resumed lock over the
    /// cap may have been sent by an earlier attempt, so read the error's
    /// `payment` rather than this code.
    case errorAssetLockTooManyInputs = 60
    /// A shielded fund-from-asset-lock resume named a different Orchard
    /// recipient than the one its tracked lock recorded, or an unbound identity
    /// top-up lock was resumed or assigned to a different identity than the one
    /// its row recorded. This call submitted nothing new. Read the error's
    /// `payment?.delivery`: `.lockHeld` supplies the held outpoint, so resume
    /// it with the recorded recipient; `.maybeSent` (a lock recovered from the
    /// chain, whose Platform use is unknown) supplies none, so reconcile the
    /// tracked locks rather than assume a lock is held.
    case errorAssetLockRecipientMismatch = 61
    /// A key of a DashPay invitation claim already belongs to another
    /// identity; the message is a JSON detail naming it.
    case errorInvitationKeysAlreadyRegistered = 63
    /// The DashPay invitation's identity is one this wallet already records;
    /// the message is a JSON detail naming it. Nothing was recorded.
    case errorInvitationClaimedByThisWallet = 64
    /// The invitation claim could not verify Platform's answers yet; nothing
    /// was broadcast. Retry once synced.
    case errorInvitationNotReady = 65
    /// The asset lock is not usable yet (not propagated, or not chain-locked
    /// for a ChainLock proof). Read the error's `payment`: `.notSent` means
    /// retry later; `.maybeSent` means the claim may have been sent, so
    /// check the invitation's identity before claiming again.
    case errorAssetLockNotChainLocked = 66
    /// The contact requests with that identity came or went privately, so a
    /// public request to it, in reply or as a rotation, would publish the
    /// relationship. Nothing was sent; accept or send it privately.
    case errorPrivateContactRequestNeedsPrivateReply = 68
    /// The operation needs the shielded pool, and the native library was
    /// built without shielded support. Nothing was sent; not retryable on
    /// this build.
    case errorShieldedBuildRequired = 69
    /// The network is proven at a protocol version below the one that
    /// serves the request (for example the private contact request store
    /// before protocol version 15), so the SDK did not send it. Expected on
    /// such a network; it lifts when the network upgrades. An SDK pinned
    /// below the version is `errorSdkPinnedBelowProtocolVersion` (75).
    case errorProtocolVersionNotActive = 70
    /// A private contact request to that identity is pending: in flight, or
    /// paid for and not yet read back from the store, or a private payment
    /// the shielded store's journal keeps unresolved holds the pair. The
    /// result's delivery says which: `.notSent` for an earlier request, with
    /// nothing new paid, `.maybeSent` for this one, paid for and not read back
    /// yet. Do not submit it again: the entry read back by a private sync (a
    /// key exchange contact sync for a request through a key exchange), or the
    /// payment proven never to execute, frees it. An unfinished private store
    /// read is `errorPrivateContactStoreNotRead` (74), not this.
    case errorPrivateContactRequestPending = 71
    /// The wallet, not one contact, is held: its private payments are not
    /// restored from the shielded store's journal, so no contact request,
    /// public or private, is sent or accepted. The wallet was published
    /// with no shielded store configured (configure it when the manager is
    /// activated, before loading or creating wallets), it bound a shielded
    /// account in an earlier process, its last restoration failed or waits
    /// for a busy store, or the identity was loaded marking a private payment
    /// that may be unresolved. Configuring the shielded store or binding the
    /// wallet's shielded account restores them; a private sync does not.
    case errorPrivateContactPaymentsNotRestored = 72
    /// The persister cannot keep a private payment's recovery state across
    /// a restart (it does not declare the private contact request scan
    /// state with atomic changesets), so a private send or reply is refused
    /// before anything is sealed or paid. A configuration error, not
    /// retryable as it is.
    case errorPrivateContactRecoveryUnsupported = 73
    /// DashPay's private contact request store could not be read to its end
    /// for the identity before a contact request or acceptance, public or
    /// private, was decided. Nothing was reserved, sent or paid; calling
    /// again continues the read. Not a pending request. Also when the wallet
    /// has not read yet what the identity sent through key exchanges: calling
    /// again does not help then, a key exchange contact sync does.
    case errorPrivateContactStoreNotRead = 74
    /// The SDK is pinned below the protocol version the request needs, so it
    /// did not send it, whatever the network runs. A network upgrade does not
    /// lift it; only raising or removing the pin does. Also the keys a new
    /// identity would register at the network's protocol version when the
    /// SDK's pinned version cannot build them, refused before any key is
    /// stored or anything is sent.
    case errorSdkPinnedBelowProtocolVersion = 75
    /// A public contact request to that identity was broadcast and may have
    /// been delivered (its own send or accept reported
    /// `errorTransactionBroadcastUnconfirmed`, 20), and no proof settled its
    /// outcome yet. Nothing new was signed. Unconfirmed, not failed: do not
    /// submit it again; a public contact request sync settles it.
    case errorPublicContactRequestUnconfirmed = 76
    /// A shielded spend run against a plan (`shieldedPlanSpend`) selected
    /// different notes or a different fee than the plan, as the wallet's
    /// notes changed since, or is priced at another protocol version than
    /// the plan. Nothing is built or broadcast and no note stays reserved.
    case errorShieldedPlanChanged = 77
    /// The wallet's notes cover a shielded spend, or its plan, only with more
    /// notes than one shielded transition spends. Nothing was reserved, built
    /// or broadcast: a smaller amount fits, or the notes can be merged first.
    case errorShieldedSpendTooManyNotes = 78
    /// A shielded withdrawal, or its plan, reserves an amount for Core below
    /// the protocol minimum for its Core fee rate or above the maximum.
    /// Nothing was reserved, built or broadcast: another amount fits.
    case errorShieldedWithdrawalAmountOutOfRange = 79
    /// The network runs a protocol version this SDK has no tables for, so a
    /// shielded transfer, unshield, withdrawal or identity top-up from the
    /// pool, or its plan, cannot be priced. Nothing is built or broadcast and
    /// no note stays reserved. A retry does not help: ask the user to update
    /// the app.
    case errorNetworkProtocolVersionUnsupported = 81
    /// An identity or key lookup failed. A proved absent identity has code 7.
    /// Key exchanges and other pre-funding lookups are unsent and retryable.
    /// For a top-up resuming a funded asset lock, check the payment delivery
    /// and retry flag before retrying. Delivery can be `.lockHeld` or `.maybeSent`.
    case errorIdentityLookupFailed = 80
    /// The balance history could not read a page of Platform's address
    /// balance changes at a height consistent with the pages it had already
    /// read, within Rust's per-page retry bound: every attempt got a
    /// successfully fetched, proof-verified reply below that height. No
    /// history was returned; the read can be made again later. SDK errors
    /// (stale-node rejection, transport or proof failures) are not this code.
    case errorBalanceHistoryInconsistentHeights = 83
    /// A shielded tip was refused before anything was selected, built or
    /// sent: another tip from this wallet is being sent, or an earlier
    /// shielded payment to the same recipient may still execute. This call
    /// sent nothing. A shielded sync resolves the earlier payment as executed
    /// or as unable to execute, so the refusal ending is not a reason to send
    /// again: reconcile the earlier payment first, and send again only once
    /// it is known to have failed. Not `errorShieldedSpendUnconfirmed` (18).
    case errorShieldedTipPending = 85
    /// A shielded tip started from a saved contact was refused because the
    /// username now belongs to another identity than the contact's. Nothing
    /// was sent; the user picks the recipient again. Also a contact request from
    /// a scanned contact code whose username belongs to another identity than
    /// the one the caller named.
    case errorShieldedTipRecipientMismatch = 86
    /// A local shielded balance read did not finish within its wait budget
    /// (the wallet's state or its shielded store was held, by a scan for
    /// instance). Nothing failed and nothing changed: keep the last
    /// state shown and read again later. The
    /// only code of that read that means retry.
    case errorShieldedBalanceBusy = 87
    /// A shielded spend selected a note no checkpoint of the wallet's local
    /// commitment tree covers yet, or a token pool transfer or unshield
    /// selected a note past the leaves its pool's scan kept. Refused while the
    /// spend was assembled, before any proof or broadcast, and the notes were
    /// released: nothing was sent. Retryable: for a credit pool note, after the
    /// next shielded sync, which checkpoints the tree. For a token pool note, a
    /// sync gets past it only when its scan reads the missing positions; a gap
    /// before the point the scan resumes from returns this after every sync
    /// until a scan starts at or before it (a wallet resync restarts the scan
    /// from position 0). The message is the wallet's diagnostic, which says
    /// how to get past it, with no "try again shortly" prefix. A store that
    /// cannot produce the path is not this case: it stays
    /// `errorWalletOperation`. Distinct from
    /// `errorShieldedSpendUnconfirmed`, which must NOT be retried.
    case errorShieldedMerkleWitnessUnavailable = 88
    /// An unbound identity top-up lock records no identity to pay (it was
    /// rebuilt from the chain, for example after a restore from the seed, or
    /// recovered from a host's record), so no resume pays it. Nothing was
    /// submitted or paid. Not retryable as is: assign it a recipient the user
    /// chooses, acknowledging that Platform may already have used it, then
    /// resume it.
    case errorAssetLockRecipientUnknown = 89
    /// An unbound identity top-up lock that records no identity may already
    /// have been used on Platform, which the wallet cannot tell, so it was
    /// not assigned a recipient.
    /// Nothing was stored or paid. Assign it again only after telling the
    /// user, with `acknowledgeUnknownConsumption`.
    case errorAssetLockConsumptionUnknown = 90
    /// An identity create from the shielded pool did not create its identity
    /// and can never execute, as proven reads show: every nullifier it
    /// publishes is spent and the identity is absent. The wallet keeps the notes reserved until a
    /// scan sees them spent. Do not re-submit.
    case errorShieldedIdentityCreateInputsConsumed = 91
    /// A withdrawal of a requested amount from Platform addresses asked for
    /// less than the protocol minimum at its Core fee rate, or for more than
    /// the account's addresses can withdraw in one transition. Refused while
    /// the withdrawal was planned: nothing was signed or sent, and another
    /// amount fits. The amount preflight reports the range.
    case errorWithdrawalAmountOutOfRange = 92
    /// An asset lock was built but its row could not be stored, so it was
    /// removed with its inputs released before anything was sent. Nothing was
    /// paid, and a new call cannot pay twice; the error's
    /// `payment?.isRetryable` says whether the store's failure was transient
    /// or a permanent refusal. An outpoint an operation already reported for
    /// the lock (a build callback, as the CoinJoin drain's) names the
    /// abandoned lock: never resume it.
    case errorAssetLockAbandonedBeforeSend = 93
    /// A fixed-amount asset lock built with a fee ceiling would pay a higher
    /// Core miner fee than the one the user approved. Abandoned before it was
    /// tracked or broadcast, with its inputs released: nothing was sent. The
    /// message is JSON (`feeDuffs`, `maxFeeDuffs`); the typed case decodes it.
    case errorAssetLockFeeAboveCeiling = 94
    /// A shielded tip was reviewed or sent for a username that has no DPNS
    /// name. Nothing was sent.
    case errorShieldedTipNameNotFound = 95
    /// The identity a shielded tip's username resolves to has no DashPay
    /// profile, or its profile publishes no valid shielded address, as the
    /// profile read proved. Nothing was sent. Never the code of a read that
    /// failed.
    case errorShieldedTipNoShieldedAddress = 96
    /// A shielded tip was sent against a reviewed recipient, and the username
    /// now resolves to another one: another identity, another shielded
    /// address, or both. Nothing was sent; the user reviews and confirms the
    /// payment again.
    case errorShieldedTipRecipientChanged = 97
    /// The named thing does not exist. Besides the handle/lookup failures this
    /// has always covered, BOTH deferred-send paths report the
    /// wallet-was-REMOVED case here.
    ///
    /// Deferred (BIP70/BIP270) *token* path: a signed-payment broadcast refuses
    /// a token whose wallet is no longer registered in the manager, and a
    /// signed-payment finalize refuses to register a payment whose wallet was
    /// removed while it was being signed.
    ///
    /// Finalized-transaction *handle* path: `finalizeAtomic` publishes no
    /// handle when the wallet was removed or re-created during signing, and
    /// `broadcastTransactionWithOutcome(_: FinalizedCoreTransaction)` refuses a
    /// handle whose generation is gone.
    ///
    /// Every one of these reconciles the build's UTXO reservation before
    /// returning. Distinct from `errorReservationWalletMismatch` (36), where a
    /// *different* live generation answers to the same id. The call did NOT touch
    /// the network and is NOT retryable — the wallet is gone.
    ///
    /// New identity keys: the wallet was removed, or re-created under its id,
    /// while its keys were being stored. No key reached the Keychain after
    /// that; keys stored before it stay there, and nothing was sent.
    case notFound = 98
    /// The catch-all. Among the failures it carries: the mnemonic resolver
    /// gave the seed of another wallet than the one whose new identity keys
    /// were asked for, refused before any key was derived or sent.
    case errorUnknown = 99
    /// An asset-lock identity registration was asked to lock fewer duffs than
    /// the keys it registers need at the network's protocol version, by the
    /// wallet's estimate. Refused before a lock was built or funded: nothing
    /// was sent, and it is not retryable as it is. The message is JSON
    /// (`fundingDuffs`, `minimumDuffs`); the typed case decodes it.
    case errorIdentityFundingBelowMinimum = 100
    /// An earlier operation of the wallet was sent and its outcome is not
    /// known yet, and this request is the same operation or spends from what
    /// the earlier one holds. Nothing was signed or sent for this request.
    /// The message is JSON (`operationId`); the typed case decodes it.
    case errorPendingOperationInProgress = 101
    /// An earlier request for this same operation was found to have
    /// executed. Nothing new was signed or sent. The message is JSON
    /// (`operationId`); the typed case decodes it.
    case errorEarlierOperationExecuted = 102
    /// The store of pending operations could not be read or written. A new
    /// request refused with it was not sent; it may have been signed first.
    /// Listing or giving up on an operation sent earlier can fail with it
    /// too, which says nothing of whether that operation executed.
    case errorPendingOperationStore = 103
    /// A pending operation was not given up on; nothing was changed.
    case errorPendingOperationNotAbandoned = 104
    /// A new identity's keys carry the classical DashPay pair on a network
    /// with the key exchange contract (protocol version 16 on), where a new
    /// identity no longer registers it. Refused on every way the wallet
    /// creates an identity, and not retryable as it is. On a fresh create it
    /// is refused before anything is funded, as not sent; a resumed or
    /// already funded lock is reported held, with that lock's class. The
    /// message is JSON (`keyIds`, `networkVersion`); the typed case decodes
    /// it.
    case errorNewIdentityClassicalDashPayKeys = 105
    /// An identity update would add a key the identity already holds, by its
    /// key id or as the same key. Refused before anything was signed: nothing
    /// was sent, and it is not retryable as it is. The message is JSON
    /// (`identityId`, `keyIds`); the typed case decodes it.
    case errorIdentityUpdateKeysAlreadyHeld = 106
    /// The wallet's own post-quantum (P2PQKH) Platform addresses were asked
    /// for on a manager that does not store them. Refused before the mnemonic
    /// was read: nothing was derived or sent. Not retryable: only a manager
    /// configured to store them lifts it.
    case errorP2pqkhAddressStorageUnsupported = 107
    /// Platform refused a DashPay invitation claim because the voucher does
    /// not pay for the identity it would create. Platform charges nothing for
    /// this refusal and does not consume the voucher. The message is JSON
    /// (`amountDuffs`, `requiredDuffs`); the typed case decodes it.
    case errorInvitationVoucherTooSmall = 109
    /// The wallet has no durable pending-batch store, so it can neither sign
    /// a batch nor read the batches it signed before: `configureShielded`
    /// has not run on its manager in this process.
    case errorPendingBatchStoreUnavailable = 110
    /// No stored batch matches this wallet, identity and intent. Absence does
    /// not establish that the batch did not execute.
    case errorPendingBatchNotFound = 111
    /// The store could not list the identity's pending batches.
    case errorPendingBatchLookup = 112
    /// Proof lookup or nonce reconciliation failed, or the result could not
    /// be persisted. The signed batch stays recorded: do not sign it again.
    case errorPendingBatchResolution = 113
    /// An identity registration resumed from a tracked asset lock named
    /// another identity slot than the one the lock was built for. Refused
    /// before the lock was relayed or anything was signed: nothing was sent,
    /// and it is not retryable as it is. The message is JSON (`outPoint`,
    /// `recordedIdentityIndex`, `requestedIdentityIndex`); the typed case
    /// decodes it.
    case errorAssetLockRegistrationSlotMismatch = 114
    /// The keys of an identity registration resumed from a tracked asset lock
    /// are not all the keys this wallet derives at the lock's identity slot.
    /// Refused before the lock was relayed or anything was signed, and not
    /// retryable as it is; the lock is reported held while a resume can still
    /// take it on. The message is JSON (`outPoint`, `identityIndex`,
    /// `keyIds`); the typed case decodes it.
    case errorIdentityKeysNotDerivedAtSlot = 115
    /// A transfer or withdrawal from Platform addresses given a fee limit
    /// would keep more for its fee than the limit, the fee the user approved.
    /// Refused before anything was signed: nothing was sent. The message is
    /// JSON (`feeCredits`, `maxFeeCredits`); the typed case decodes it.
    case errorAddressFeeAboveLimit = 116
    /// Platform's rules for the keys of a new identity, at the protocol
    /// version the network runs, refuse the keys given. A fresh create is
    /// refused before anything was funded or sent; an already funded lock is
    /// reported with its own payment class. Not retryable with the same
    /// keys. The message names the version and Platform's reason.
    case errorNewIdentityKeysRefused = 117
    /// The data contract the network holds closes the document type to new
    /// documents, so the create was refused before anything was signed, paid
    /// or sent. It comes from sending or accepting a public or a version 1
    /// private contact request where the network's DashPay closes
    /// `contactRequest` or `privateContactRequest`; protocol version 16 keeps
    /// both open, and a later version is expected to close them. Not retryable. The message
    /// names the document type and the contract.
    case errorDocumentTypeClosedToNewDocuments = 118
    /// Platform's rules for an identity's keys, at the protocol version the
    /// network runs, refuse a key an identity update adds or the limits a key
    /// limits update would leave a key with. Refused before anything was
    /// signed or sent. Not retryable as it is. The message names the key and
    /// the reason.
    case errorIdentityKeysUpdateRefused = 119
    /// The shielded account that would pay for a key exchange has no spendable
    /// notes, as of a note scan completed in this process. Refused before
    /// anything was signed or sent. Not retryable as it is: wait for pending
    /// spends to settle, or shield funds into the account.
    case errorKeyExchangeNoShieldedFunds = 120
    /// The account that would pay for a key exchange shows no notes, and no
    /// shielded scan has completed since launch, so Rust cannot say it is
    /// empty. Refused before anything was signed or sent. Run the shielded
    /// sync, then call again.
    case errorKeyExchangeShieldedBalanceNotKnown = 121
    /// The identity that would write a key exchange holds no key that signs
    /// one. Refused before anything was signed or sent. Add the keys with an
    /// identity update first (`prePersistKeyExchangeKeys`).
    case errorKeyExchangeSigningKeyMissing = 122
    /// The recipient of a key exchange is proved to hold no key one can be
    /// written to, or proved not to exist. Refused before anything was signed
    /// or sent. Not retryable: nobody can write to it until it adds a key.
    case errorKeyExchangeRecipientUnavailable = 123
    /// An earlier key exchange between the two identities is paid for and
    /// unconfirmed. Nothing was signed or sent by this call. Show the pair as
    /// pending: the shielded sync settles the payment, and a key exchange
    /// sync then reads the exchange if it was appended.
    case errorKeyExchangePending = 124
    /// The wallet already keeps a key exchange with the counterparty that
    /// still takes new documents. Refused before anything was signed or
    /// sent. Use the one it has.
    case errorKeyExchangeAlreadyEstablished = 125
    /// A key exchange was not written because what Rust read to decide it was
    /// not settled: the buckets are not read to their end, a proof was too
    /// old, the switch refresh failed, a key became unusable, or the
    /// recipient's keys could not be settled. Nothing was paid or sent.
    /// The result's `retryable` says whether to call again.
    case errorKeyExchangeReadNotSettled = 126
    /// The network turned ECDSA P-384 off, and no reader accepts a key
    /// exchange appended after that. Refused before anything was paid or
    /// sent. Not retryable.
    case errorKeyExchangeSigningTurnedOff = 127
    /// The identity has sent this contact as many contact requests through a
    /// key exchange as there can be. Refused before anything was signed, paid
    /// or sent. Not retryable. The requests sent before, and the contact made
    /// with them, stay as they are.
    case errorKeyExchangeRequestsUsedUp = 128
    /// Saving a contact's nickname, note or hidden flag left the contact's
    /// details on Platform as they were: they hold data this wallet cannot
    /// read in full (a newer format, or data it does not understand), and
    /// saving over them would lose it. Nothing was sent and the local copy
    /// was not changed. Not retryable as it is.
    case errorContactInfoNotFullyReadable = 129
    /// The account's free shielded notes do not cover the payment, and others
    /// are held by a payment that is not settled yet. The held amount is not
    /// gone (`ShieldedBalanceAccount.reservedCredits`). Nothing was sent. Not
    /// retryable as it is: a shielded sync settles the earlier payment. Never
    /// offer to pay that one again.
    case errorShieldedBalanceHeld = 130
    /// A private contact request was asked for while a public one to the same
    /// identity had no proved outcome (`errorPublicContactRequestUnconfirmed`,
    /// 76), and the wallet's read proved the public one on Platform. The
    /// wallet recorded it as sent, and signed and paid for nothing: the two
    /// identities are linked on chain already, which a private request cannot
    /// undo. Not retryable as it is: a call with `ContactRequestIntent.again`
    /// sends a private request as well, which is the user's choice.
    case errorPublicContactRequestAlreadyDelivered = 131
    /// A new identity registration or top-up was refused because earlier
    /// asset locks of the wallet for the same purpose are unfinished. Refused
    /// before anything was built or sent. Not retryable as it is: resume one
    /// of the locks, or acknowledge them all and call again. The message is
    /// JSON (`outPoints`); the typed case decodes it.
    case errorUnfinishedAssetLocks = 132
    /// A shielded transfer, or a payment into the pool for the recipient of
    /// one, was refused before anything was selected, built or sent: an
    /// earlier shielded transfer from this wallet is not settled. It is being
    /// sent, or it may have been sent and its outcome is not known, or a saved
    /// shielded spend of the wallet does not read. This call sent nothing.
    /// The hold is the wallet's: it ends when a shielded sync sees the earlier
    /// transfer executed or proves that it can never execute. Not
    /// `errorShieldedSpendUnconfirmed` (18), which the earlier transfer
    /// returned.
    case errorShieldedTransferUnresolved = 133
    /// An earlier request for this same operation, whose outcome was not
    /// known, was closed with nothing to show whether it executed. It may
    /// have. Nothing new was signed or sent, and the refusal is made once. The
    /// message is text that says what to check, not JSON.
    case errorEarlierOperationUnattributed = 134

    init(ffi: PlatformWalletFFIResultCode) {
        switch ffi {
        case PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS:
            self = .success
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_HANDLE:
            self = .errorInvalidHandle
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_PARAMETER:
            self = .errorInvalidParameter
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NULL_POINTER:
            self = .errorNullPointer
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SERIALIZATION:
            self = .errorSerialization
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_DESERIALIZATION:
            self = .errorDeserialization
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION:
            self = .errorWalletOperation
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_NOT_FOUND:
            self = .errorIdentityNotFound
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_CONTACT_NOT_FOUND:
            self = .errorContactNotFound
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_NETWORK:
            self = .errorInvalidNetwork
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_IDENTIFIER:
            self = .errorInvalidIdentifier
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_MEMORY_ALLOCATION:
            self = .errorMemoryAllocation
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UTF8_CONVERSION:
            self = .errorUtf8Conversion
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ARITHMETIC_OVERFLOW:
            self = .errorArithmeticOverflow
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NO_SELECTABLE_INPUTS:
            self = .errorNoSelectableInputs
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_ALREADY_EXISTS:
            self = .errorWalletAlreadyExists
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BROADCAST_FAILED:
            self = .errorShieldedBroadcastFailed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BROADCAST_UNCONFIRMED:
            self = .errorShieldedBroadcastUnconfirmed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_SPEND_UNCONFIRMED:
            self = .errorShieldedSpendUnconfirmed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_NO_RECORDED_ANCHOR:
            self = .errorShieldedNoRecordedAnchor
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_UNCONFIRMED:
            self = .errorTransactionBroadcastUnconfirmed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_MASTERNODE_WITHDRAWAL_UNCONFIRMED:
            self = .errorMasternodeWithdrawalUnconfirmed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_MASTERNODE_LIST_UNAVAILABLE:
            self = .errorMasternodeListUnavailable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ADDRESS_NONCE_MISMATCH:
            self = .errorAddressNonceMismatch
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_CORE_INSUFFICIENT_FUNDS:
            self = .errorCoreInsufficientFunds
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_NOT_TRACKED:
            self = .errorAssetLockNotTracked
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_ALREADY_CONSUMED:
            self = .errorAssetLockAlreadyConsumed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_FUNDING_MISMATCH:
            self = .errorAssetLockFundingMismatch
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INSUFFICIENT_FUNDS:
            self = .errorAssetLockInsufficientFunds
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_REJECTED:
            self = .errorTransactionBroadcastRejected
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHUTDOWN_INCOMPLETE:
            self = .errorShutdownIncomplete
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SIGNING_KEY_UNAVAILABLE:
            self = .errorSigningKeyUnavailable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_STALE_RESERVATION_TOKEN:
            self = .errorStaleReservationToken
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_RESERVATION_TOKEN_CONSUMED:
            self = .errorReservationTokenConsumed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_RESERVATION_WALLET_MISMATCH:
            self = .errorReservationWalletMismatch
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_DOCUMENT_NOT_FOR_SALE:
            self = .errorDocumentNotForSale
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_DOCUMENT_PRICE_CHANGED:
            self = .errorDocumentPriceChanged
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INSUFFICIENT_IDENTITY_CREDITS:
            self = .errorInsufficientIdentityCredits
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_CONTESTED_NAME_NOT_TRADABLE:
            self = .errorContestedNameNotTradable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_INSUFFICIENT_BALANCE:
            self = .errorShieldedInsufficientBalance
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONFLICT:
            self = .errorAssetLockInputConflict
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONTESTED:
            self = .errorAssetLockInputContested
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_LOAD_TRANSIENT:
            self = .errorPersisterLoadTransient
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_LOAD_FATAL:
            self = .errorPersisterLoadFatal
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_STORE_TRANSIENT:
            self = .errorPersisterStoreTransient
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_STORE_FATAL:
            self = .errorPersisterStoreFatal
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_STORE_CONSTRAINT:
            self = .errorPersisterStoreConstraint
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PERSISTER_RESTORE:
            self = .errorPersisterRestore
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_IDENTITY_DEBIT_PENDING:
            self = .errorShieldedIdentityDebitPending
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_RECOVERY_CORRUPTED:
            self = .errorShieldedRecoveryCorrupted
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_RECOVERY_KEYS_REQUIRED:
            self = .errorShieldedRecoveryKeysRequired
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_BALANCE_UNAVAILABLE:
            self = .errorIdentityBalanceUnavailable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SPV_PROCESS_RESTART_REQUIRED:
            self = .errorSpvProcessRestartRequired
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_TOO_MANY_INPUTS:
            self = .errorAssetLockTooManyInputs
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_RECIPIENT_MISMATCH:
            self = .errorAssetLockRecipientMismatch
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_KEYS_ALREADY_REGISTERED:
            self = .errorInvitationKeysAlreadyRegistered
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_CLAIMED_BY_THIS_WALLET:
            self = .errorInvitationClaimedByThisWallet
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_NOT_READY:
            self = .errorInvitationNotReady
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_NOT_CHAIN_LOCKED:
            self = .errorAssetLockNotChainLocked
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_REQUEST_NEEDS_PRIVATE_REPLY:
            self = .errorPrivateContactRequestNeedsPrivateReply
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BUILD_REQUIRED:
            self = .errorShieldedBuildRequired
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PROTOCOL_VERSION_NOT_ACTIVE:
            self = .errorProtocolVersionNotActive
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_REQUEST_PENDING:
            self = .errorPrivateContactRequestPending
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_PAYMENTS_NOT_RESTORED:
            self = .errorPrivateContactPaymentsNotRestored
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_RECOVERY_UNSUPPORTED:
            self = .errorPrivateContactRecoveryUnsupported
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PRIVATE_CONTACT_STORE_NOT_READ:
            self = .errorPrivateContactStoreNotRead
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SDK_PINNED_BELOW_PROTOCOL_VERSION:
            self = .errorSdkPinnedBelowProtocolVersion
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PUBLIC_CONTACT_REQUEST_UNCONFIRMED:
            self = .errorPublicContactRequestUnconfirmed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_PLAN_CHANGED:
            self = .errorShieldedPlanChanged
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_SPEND_TOO_MANY_NOTES:
            self = .errorShieldedSpendTooManyNotes
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_WITHDRAWAL_AMOUNT_OUT_OF_RANGE:
            self = .errorShieldedWithdrawalAmountOutOfRange
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NETWORK_PROTOCOL_VERSION_UNSUPPORTED:
            self = .errorNetworkProtocolVersionUnsupported
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_LOOKUP_FAILED:
            self = .errorIdentityLookupFailed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_BALANCE_HISTORY_INCONSISTENT_HEIGHTS:
            self = .errorBalanceHistoryInconsistentHeights
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_PENDING:
            self = .errorShieldedTipPending
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_RECIPIENT_MISMATCH:
            self = .errorShieldedTipRecipientMismatch
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BALANCE_BUSY:
            self = .errorShieldedBalanceBusy
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_MERKLE_WITNESS_UNAVAILABLE:
            self = .errorShieldedMerkleWitnessUnavailable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_RECIPIENT_UNKNOWN:
            self = .errorAssetLockRecipientUnknown
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_CONSUMPTION_UNKNOWN:
            self = .errorAssetLockConsumptionUnknown
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_IDENTITY_CREATE_INPUTS_CONSUMED:
            self = .errorShieldedIdentityCreateInputsConsumed
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WITHDRAWAL_AMOUNT_OUT_OF_RANGE:
            self = .errorWithdrawalAmountOutOfRange
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_ABANDONED_BEFORE_SEND:
            self = .errorAssetLockAbandonedBeforeSend
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_FEE_ABOVE_CEILING:
            self = .errorAssetLockFeeAboveCeiling
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_NAME_NOT_FOUND:
            self = .errorShieldedTipNameNotFound
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_NO_SHIELDED_ADDRESS:
            self = .errorShieldedTipNoShieldedAddress
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TIP_RECIPIENT_CHANGED:
            self = .errorShieldedTipRecipientChanged
        case PLATFORM_WALLET_FFI_RESULT_CODE_NOT_FOUND:
            self = .notFound
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN:
            self = .errorUnknown
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_FUNDING_BELOW_MINIMUM:
            self = .errorIdentityFundingBelowMinimum
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_OPERATION_IN_PROGRESS:
            self = .errorPendingOperationInProgress
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_EARLIER_OPERATION_EXECUTED:
            self = .errorEarlierOperationExecuted
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_OPERATION_STORE:
            self = .errorPendingOperationStore
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_OPERATION_NOT_ABANDONED:
            self = .errorPendingOperationNotAbandoned
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NEW_IDENTITY_CLASSICAL_DASH_PAY_KEYS:
            self = .errorNewIdentityClassicalDashPayKeys
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_UPDATE_KEYS_ALREADY_HELD:
            self = .errorIdentityUpdateKeysAlreadyHeld
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_P2PQKH_ADDRESS_STORAGE_UNSUPPORTED:
            self = .errorP2pqkhAddressStorageUnsupported
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVITATION_VOUCHER_TOO_SMALL:
            self = .errorInvitationVoucherTooSmall
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_STORE_UNAVAILABLE:
            self = .errorPendingBatchStoreUnavailable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_NOT_FOUND:
            self = .errorPendingBatchNotFound
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_LOOKUP:
            self = .errorPendingBatchLookup
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_RESOLUTION:
            self = .errorPendingBatchResolution
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_REGISTRATION_SLOT_MISMATCH:
            self = .errorAssetLockRegistrationSlotMismatch
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_KEYS_NOT_DERIVED_AT_SLOT:
            self = .errorIdentityKeysNotDerivedAtSlot
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ADDRESS_FEE_ABOVE_LIMIT:
            self = .errorAddressFeeAboveLimit
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_NEW_IDENTITY_KEYS_REFUSED:
            self = .errorNewIdentityKeysRefused
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_DOCUMENT_TYPE_CLOSED_TO_NEW_DOCUMENTS:
            self = .errorDocumentTypeClosedToNewDocuments
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_IDENTITY_KEYS_UPDATE_REFUSED:
            self = .errorIdentityKeysUpdateRefused
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_NO_SHIELDED_FUNDS:
            self = .errorKeyExchangeNoShieldedFunds
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_SHIELDED_BALANCE_NOT_KNOWN:
            self = .errorKeyExchangeShieldedBalanceNotKnown
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_SIGNING_KEY_MISSING:
            self = .errorKeyExchangeSigningKeyMissing
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_RECIPIENT_UNAVAILABLE:
            self = .errorKeyExchangeRecipientUnavailable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_PENDING:
            self = .errorKeyExchangePending
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_ALREADY_ESTABLISHED:
            self = .errorKeyExchangeAlreadyEstablished
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_READ_NOT_SETTLED:
            self = .errorKeyExchangeReadNotSettled
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_SIGNING_TURNED_OFF:
            self = .errorKeyExchangeSigningTurnedOff
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_KEY_EXCHANGE_REQUESTS_USED_UP:
            self = .errorKeyExchangeRequestsUsedUp
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_CONTACT_INFO_NOT_FULLY_READABLE:
            self = .errorContactInfoNotFullyReadable
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_BALANCE_HELD:
            self = .errorShieldedBalanceHeld
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PUBLIC_CONTACT_REQUEST_ALREADY_DELIVERED:
            self = .errorPublicContactRequestAlreadyDelivered
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNFINISHED_ASSET_LOCKS:
            self = .errorUnfinishedAssetLocks
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_TRANSFER_UNRESOLVED:
            self = .errorShieldedTransferUnresolved
        case PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_EARLIER_OPERATION_UNATTRIBUTED:
            self = .errorEarlierOperationUnattributed
        default:
            self = .errorUnknown
        }
    }
}

// MARK: - Consensus rejection

/// Platform's own verdict on a state transition it refused.
///
/// Drive answers a rejected transition with an rs-dpp consensus error: its
/// numeric `code` names the exact rule that refused it (40722 is a second
/// once-per-identity token claim), and its `kind` says which family of rule
/// that was. Rust reads both off the consensus error and puts them on the FFI
/// result (`PlatformWalletFFIResult` from the wallet FFI, `DashSDKError` from
/// rs-sdk-ffi), so a host branches on the code rather than recognising the
/// rejection in its rendered text.
public struct PlatformConsensusError: Equatable, Sendable {
    /// The family a consensus rejection belongs to.
    ///
    /// rs-dpp groups its codes by family (basic 1xxxx, signature 2xxxx, fee
    /// 3xxxx, state 4xxxx) and hands the grouping over as a value of its own,
    /// so this side never derives it from the digits of `code`. Mirror of
    /// `PlatformWalletFFIConsensusErrorKind` and rs-sdk-ffi's
    /// `DashSDKConsensusErrorKind`, which name the same families.
    public enum Kind: Equatable, Sendable {
        case basic
        case signature
        case fee
        case state

        /// `nil` for the FFI's `None` value, which pairs with
        /// `consensus_code == 0`, and for any family a newer Rust side adds
        /// before this mirror learns it.
        init?(ffi: PlatformWalletFFIConsensusErrorKind) {
            switch ffi {
            case PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_BASIC:     self = .basic
            case PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_SIGNATURE: self = .signature
            case PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_FEE:       self = .fee
            case PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_STATE:     self = .state
            default: return nil
            }
        }

        /// The same decoding for rs-sdk-ffi's kind: `nil` for
        /// `ConsensusErrorKindNone` and for any family this mirror does not
        /// know yet.
        init?(ffi: DashSDKConsensusErrorKind) {
            switch ffi {
            case ConsensusErrorKindBasic:     self = .basic
            case ConsensusErrorKindSignature: self = .signature
            case ConsensusErrorKindFee:       self = .fee
            case ConsensusErrorKindState:     self = .state
            default: return nil
            }
        }
    }

    /// The rs-dpp consensus error code
    /// (`packages/rs-dpp/src/errors/consensus/codes.rs`). Always 10000 or
    /// above: 0 is the FFI's "no rejection" sentinel and never reaches here.
    public let code: UInt32

    /// Which family of consensus rule refused the transition.
    public let kind: Kind

    /// Typed fields for a document permission refusal, when supplied by the node.
    public let documentActionNotPermitted: DocumentActionNotPermitted?

    /// The verified receipt of this refusal, when the SDK verified one: a
    /// quorum-signed block at `blockHeight` holds the exact transition the
    /// SDK sent, refused with this `code`, and `gasUsed` is the fee in
    /// credits that block's result records for it, what Platform charged
    /// for the refusal. Read as rs-sdk-ffi wrote it
    /// (`DashSDKError.refusal_receipt`), never decided here. It comes only
    /// with Platform's settled refusal of an rs-sdk-ffi call; `nil` for a
    /// refusal the SDK proved no receipt of and for every platform-wallet
    /// result.
    public let receipt: VerifiedTransactionReceipt?

    /// The verified state of the refused transition's keys around the block
    /// that refused it, when the SDK verified one beside `receipt`: what
    /// those keys held at the block before the receipt's block (`before`)
    /// and at that block (`after`). Read as rs-sdk-ffi wrote it
    /// (`DashSDKError.refusal_state_around_block`), never decided here. The
    /// pair shows what the block changed in those keys, the other
    /// transitions of that block included; the cost of the refusal alone is
    /// `receipt.gasUsed`. `nil` when the node sent no pair, which is an
    /// ordinary answer, and for every platform-wallet result.
    public let stateAroundBlock: RefusalStateAroundBlock?

    public init(
        code: UInt32,
        kind: Kind,
        documentActionNotPermitted: DocumentActionNotPermitted? = nil,
        receipt: VerifiedTransactionReceipt? = nil,
        stateAroundBlock: RefusalStateAroundBlock? = nil
    ) {
        self.documentActionNotPermitted = code == DocumentActionNotPermitted.consensusCode
            ? documentActionNotPermitted : nil
        self.code = code
        self.kind = kind
        self.receipt = receipt
        self.stateAroundBlock = stateAroundBlock
    }

    private init(
        code: UInt32,
        kind: Kind,
        detail: UnsafePointer<CChar>?,
        receipt: VerifiedTransactionReceipt? = nil,
        stateAroundBlock: RefusalStateAroundBlock? = nil
    ) {
        self.init(code: code, kind: kind, documentActionNotPermitted: code == DocumentActionNotPermitted.consensusCode
            ? DocumentActionNotPermitted(detail: detail) : nil, receipt: receipt,
            stateAroundBlock: stateAroundBlock)
    }

    /// The rejection an FFI result carries, or `nil` when it carries none.
    init?(ffi: PlatformWalletFFIResult) {
        guard ffi.consensus_code != 0, let kind = Kind(ffi: ffi.consensus_kind) else {
            return nil
        }
        self.init(code: ffi.consensus_code, kind: kind, detail: ffi.consensus_detail)
    }

    /// The rejection an rs-sdk-ffi error carries, with the receipt of it and
    /// the state around the receipt's block when the error carries them, or
    /// `nil` when it carries none.
    init?(ffi: DashSDKError) {
        guard ffi.consensus_code != 0, let kind = Kind(ffi: ffi.consensus_kind) else {
            return nil
        }
        self.init(
            code: ffi.consensus_code,
            kind: kind,
            detail: ffi.consensus_detail,
            receipt: VerifiedTransactionReceipt(refusalReceipt: ffi.refusal_receipt),
            stateAroundBlock: RefusalStateAroundBlock(
                refusalStateAroundBlock: ffi.refusal_state_around_block))
    }
}

// MARK: - Payment delivery

/// Whether a failed payment may have left the wallet, as the Rust wallet
/// classified it.
///
/// The host app decides what to offer a person from this, never from lists
/// of error cases: Rust allows running the operation again only for
/// `.notSent` with `isRetryable`; `.maybeSent` may execute or already has, so
/// a second payment could pay twice; `.lockHeld` goes on only by resuming the
/// named asset lock. Mirror of `PlatformWalletFFIPaymentDelivery`, with the held
/// lock's outpoint from the result's `held_asset_lock`.
public enum PlatformPaymentDelivery: Equatable, Sendable {
    /// The payment never left the wallet and can never execute.
    case notSent
    /// The payment may have left the wallet, and may execute or already has.
    case maybeSent
    /// The payment holds the tracked asset lock at this outpoint: it may be on
    /// the network and its funds left the spendable balance. Resume it (the
    /// outpoint is the one the resume calls take); never fund a new one.
    case lockHeld(AssetLockBuiltOutPoint)

    /// `nil` for the FFI's `None`, which only a success carries, and for its
    /// `Unknown`, a failure no wallet error classified. A value this mirror
    /// does not know yet reads as `.maybeSent`, the class that never invites a
    /// second payment. `heldAssetLock` is read only under `LockHeld`.
    init?(ffi: PlatformWalletFFIPaymentDelivery, heldAssetLock: OutPointFFI) {
        switch ffi {
        case PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NONE,
             PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN:  return nil
        case PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT: self = .notSent
        case PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_LOCK_HELD:
            var raw = withUnsafeBytes(of: heldAssetLock.txid) { Data($0) }
            withUnsafeBytes(of: heldAssetLock.vout.littleEndian) { raw.append(contentsOf: $0) }
            self = .lockHeld(AssetLockBuiltOutPoint(reportedBytes: raw))
        default:                                            self = .maybeSent
        }
    }
}

/// What Rust decided about a failed payment, carried by every
/// `PlatformWalletError` case built from a result. Read from the result,
/// never derived from its code.
public struct PlatformPaymentClass: Equatable, Sendable {
    /// Whether the failed payment may have left the wallet.
    public let delivery: PlatformPaymentDelivery
    /// Whether the wallet allows running the failed operation again: never
    /// where the payment may have left the wallet, and never under
    /// `.lockHeld`, whose payment goes on only by resuming that lock (running
    /// the operation again would fund a second payment). Rust decides it
    /// (the result's `retryable`); Swift only reads it.
    public let isRetryable: Bool
    /// Whether a host shows the failure as Platform's refusal: Platform's
    /// consensus rules refused it (the error's `consensusError` says which,
    /// when its case carries one) and `delivery` is `.maybeSent`. The
    /// delivery and every hold that goes with it stay: nothing proves the
    /// signed transition never reached the network (a node's refusal as it
    /// was sent is that node's word only; a refusal Platform made in a block
    /// was proved and paid its fee). Show "Platform refused this" with the
    /// consensus code, and ask the user to check before trying again. An
    /// outcome nothing settled (code 20) is never marked, and the SDK's own
    /// checks of the same rules before sending read as a refusal too until
    /// the SDK tells them apart. Rust decides it
    /// (`platform_wallet::is_platform_refusal`, the result's
    /// `platform_refusal`); Swift only reads it. `false` for every failure
    /// Rust did not mark.
    public let isPlatformRefusal: Bool

    public init(delivery: PlatformPaymentDelivery, isRetryable: Bool, isPlatformRefusal: Bool = false) {
        self.delivery = delivery
        self.isRetryable = isRetryable
        self.isPlatformRefusal = isPlatformRefusal
    }

    /// A payment that may have been sent and offers no retry. Use it to
    /// describe such a class; a guard in this SDK never assigns it itself:
    /// see `handbackFailure`.
    public static let maybeSent = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false)

    /// The class of a paid call's output that Swift finds missing or
    /// unreadable after Rust reported the call as succeeded (a NULL pointer
    /// or handle, an output it cannot decode): the class Rust gives its own
    /// failed handbacks, read from `platform_wallet_ffi_handback_failure`.
    /// Swift never picks it. A refusal Swift raises before Rust is asked
    /// carries no class at all (`payment: nil`).
    public static var handbackFailure: PlatformPaymentClass? {
        PlatformWalletResult(
            platform_wallet_ffi_handback_failure(nil)
        ).paymentClass
    }
}

extension PlatformWalletError {
    /// `read()` over the output of a paid call Rust reported as succeeded.
    /// The operation's effect already happened, so a `.deserialization`
    /// refusal of that output carries Rust's handback class
    /// (`PlatformPaymentClass.handbackFailure`) instead of no class: read
    /// without one, it would pass for a refusal before any payment and invite
    /// a second one. The output decoders throw only `.deserialization`.
    static func readingPaidOutput<T>(_ read: () throws -> T) throws -> T {
        do {
            return try read()
        } catch PlatformWalletError.deserialization(let message, payment: .none) {
            throw PlatformWalletError.deserialization(message, payment: .handbackFailure)
        }
    }
}

// MARK: - Class wrapper

/// Reference-counted wrapper around a `PlatformWalletFFIResult`
/// returned by Rust. Owns the heap-allocated `message` C string and
/// frees it through `platform_wallet_ffi_result_free` in `deinit`,
/// regardless of whether the caller threw, returned early, or simply
/// dropped the wrapper.
///
/// Use the `try ffiResult.check()` extension below for the common
/// "throw on non-success" shape; reach for an explicit instance when
/// you want to inspect the `message` without throwing (e.g. logging
/// a warning on a soft-failure path).
final class PlatformWalletResult {
    private var inner: PlatformWalletFFIResult

    init(_ ffi: PlatformWalletFFIResult) {
        self.inner = ffi
    }

    deinit {
        platform_wallet_ffi_result_free(&inner)
    }

    /// Typed result code; unknown raw values fall back to `.errorUnknown`.
    var code: PlatformWalletResultCode {
        PlatformWalletResultCode(ffi: inner.code)
    }

    var message: String? {
        inner.message.map { String(cString: $0) }
    }

    /// Platform's verdict when the failure was a consensus rejection, read
    /// from the result's own fields rather than from `message`.
    var consensusError: PlatformConsensusError? {
        PlatformConsensusError(ffi: inner)
    }

    /// Whether the failed payment may have left the wallet: the class of the
    /// wallet error behind the failure, as precise as Rust has it. `nil` on
    /// success.
    var paymentDelivery: PlatformPaymentDelivery? {
        PlatformPaymentDelivery(ffi: inner.payment_delivery, heldAssetLock: inner.held_asset_lock)
    }

    /// Rust's class of the failure, with its Platform refusal marker, `nil`
    /// on success and for a failure no wallet error classified.
    var paymentClass: PlatformPaymentClass? {
        paymentDelivery.map {
            PlatformPaymentClass(
                delivery: $0,
                isRetryable: inner.retryable,
                isPlatformRefusal: inner.platform_refusal
            )
        }
    }

    var isSuccess: Bool {
        code == .success
    }

    func throwIfError() throws {
        guard !isSuccess else { return }
        throw PlatformWalletError(result: self)
    }
}

// MARK: - PlatformWalletError

/// Platform Wallet error type.
///
/// Built directly from a `PlatformWalletResult` via
/// `PlatformWalletError(result:)`. The wrapper owns both the typed
/// code and the Rust-supplied message, so taking it as a single
/// input avoids mismatched (code, message) pairs at the call site.
/// Most call sites just write `try ffi(...).check()` and let the
/// FFI extension do the construction.
///
/// Every case carries a trailing `payment`: the class of the failure as Rust
/// gave it on the result the error was built from (see `payment`), `nil`
/// when no wallet error classified it or Swift threw the case itself without
/// a result.
///
/// Equatable so that an error carrying one (`BatchError.resolutionFailed`)
/// stays comparable.
public enum PlatformWalletError: LocalizedError, Equatable {
    case nullPointer(String, payment: PlatformPaymentClass? = nil)
    case invalidHandle(String, payment: PlatformPaymentClass? = nil)
    case invalidParameter(String, payment: PlatformPaymentClass? = nil)
    case invalidIdentifier(String, payment: PlatformPaymentClass? = nil)
    case invalidNetwork(String, payment: PlatformPaymentClass? = nil)
    /// The catch-all wallet-operation failure (code 6). It folds failures of
    /// every payment-delivery class, so it carries the one Rust gave this
    /// failure: `.notSent`, `.maybeSent` or `.lockHeld` (a proof wait that
    /// timed out names the lock to resume), `nil` when no wallet error
    /// classified it.
    case walletOperation(String, payment: PlatformPaymentClass? = nil)
    case identityNotFound(String, payment: PlatformPaymentClass? = nil)
    /// A managed identity has no balance in the Platform response; the read may be retried.
    case identityBalanceUnavailable(String, payment: PlatformPaymentClass? = nil)
    case contactNotFound(String, payment: PlatformPaymentClass? = nil)
    case utf8Conversion(String, payment: PlatformPaymentClass? = nil)
    case serialization(String, payment: PlatformPaymentClass? = nil)
    case deserialization(String, payment: PlatformPaymentClass? = nil)
    case memoryAllocation(String, payment: PlatformPaymentClass? = nil)
    case arithmeticOverflow(String, payment: PlatformPaymentClass? = nil)
    case noSelectableInputs(String, payment: PlatformPaymentClass? = nil)
    /// A Core build the wallet's coins cannot fund. Two outcomes share this
    /// case: a real shortfall, and funds that exist and are waiting to be
    /// confirmed or InstantSend-locked. The message of the second starts with
    /// "Core funds awaiting finality" and names the waiting duffs; the same
    /// payment can succeed once those coins are final.
    case coreInsufficientFunds(String, payment: PlatformPaymentClass? = nil)
    case assetLockNotTracked(String, payment: PlatformPaymentClass? = nil)
    /// The one-shot output cannot be reused. This may come from a retained
    /// local tombstone or an unauthenticated Platform report, so it does not
    /// prove that the requested operation completed.
    ///
    /// A new registration or top-up throws it once, with the class `.notSent`,
    /// when Platform proved an earlier lock for the same purpose used: that
    /// payment has most likely gone through, as the message says.
    case assetLockAlreadyConsumed(String, payment: PlatformPaymentClass? = nil)
    case assetLockFundingMismatch(String, payment: PlatformPaymentClass? = nil)
    /// Asset-lock coin selection could not cover the requested funding over
    /// the permitted source set. Nothing was built or broadcast and no
    /// funding output was consumed — refresh the preflight, then recover by
    /// the funding form: an exact-amount build can confirm a smaller amount,
    /// while a whole-account drain takes no amount to lower and instead needs
    /// funds added to the drained account (or a lower minimum lock floor).
    /// The `available` / `required` duff figures are in the message. Kotlin
    /// parity: `DashSdkError.PlatformWallet.AssetLockInsufficientFunds`.
    case assetLockInsufficientFunds(String, payment: PlatformPaymentClass? = nil)
    /// An asset lock needs more inputs than one may carry: a drain of every
    /// eligible input, or a fixed amount held only in many small coins. The
    /// build broadcast nothing, released its reservation and drained nothing;
    /// consolidating the coins lets it fit. Also the outcome of resuming a
    /// tracked lock over the cap: it is not re-sent (an earlier attempt may
    /// have reached the network), it stays tracked, and nothing is released.
    case assetLockTooManyInputs(String, payment: PlatformPaymentClass? = nil)
    /// A fixed-amount asset lock given a fee ceiling (`maxFeeDuffs`) would pay
    /// `feeDuffs`, more than the ceiling the user approved. Nothing was sent:
    /// the build was abandoned before it was tracked or broadcast and its
    /// inputs were released. Show `feeDuffs` and, once the user accepts it,
    /// fund again with it as the ceiling.
    case assetLockFeeAboveCeiling(feeDuffs: UInt64, maxFeeDuffs: UInt64, payment: PlatformPaymentClass? = nil)
    /// An asset-lock identity registration was asked to lock `fundingDuffs`,
    /// below `minimumDuffs`, what the keys it registers need at the network's
    /// protocol version by the wallet's estimate (code 100). For a new lock
    /// it is refused before a lock was built or funded: nothing was sent, and
    /// Rust classes it `.notSent`, not retryable as it is. Register again with
    /// at least `minimumDuffs`;
    /// `ManagedPlatformWallet.newIdentityFundingMinimumCredits(includeDashPayKeys:)`
    /// gives the figure ahead of time. When resuming a tracked lock that the
    /// call would relay with no finality proof (still built, or recorded
    /// broadcast after an attempt whose outcome was unknown), it means only
    /// that this call withheld a relay: the outpoint stays tracked, `payment`
    /// names it as held, and an earlier send of the same lock may still
    /// confirm. A lock that already has its proof is never refused for its
    /// amount.
    case identityFundingBelowMinimum(fundingDuffs: UInt64, minimumDuffs: UInt64, payment: PlatformPaymentClass? = nil)
    /// An earlier operation of the wallet (`operationId`, the id
    /// `PendingOperation.id` carries) was sent and its outcome is not known
    /// yet, and this request is the same operation or spends from what the
    /// earlier one holds (code 101). Nothing was signed or sent for this
    /// request, and Rust classes it `.notSent`, not retryable: the request
    /// goes through once the earlier operation has settled, which
    /// `PlatformWalletManager.lastResolvedPendingOperation` and
    /// `pendingOperations(walletId:)` show.
    case pendingOperationInProgress(operationId: Data, payment: PlatformPaymentClass? = nil)
    /// An earlier request for this same operation (`operationId`), whose
    /// outcome was not known, was found to have executed (code 102). Nothing
    /// new was signed or sent, and the wallet's state now shows the earlier
    /// result. The same request made again is a new operation.
    case earlierOperationExecuted(operationId: Data, payment: PlatformPaymentClass? = nil)
    /// An earlier request for this same operation, whose outcome was not
    /// known, was closed with nothing to show whether it executed (code 134).
    /// It may have, so unlike `earlierOperationExecuted` this does not say
    /// that it went through. Nothing new was signed or sent. Show the
    /// message: it asks the user to check the balance first. The refusal is
    /// made once; the same request made again is a new operation.
    case earlierOperationUnattributed(String, payment: PlatformPaymentClass? = nil)
    /// The store of pending operations could not be read or written (code
    /// 103); the message carries the reason. A new request refused with it
    /// was not sent; it may have been signed first, when the store failed
    /// while its signed bytes were recorded, and the same request works
    /// again once the store does. Listing or giving up on an operation sent
    /// earlier can fail with it too: that says nothing of whether the
    /// earlier operation executed.
    case pendingOperationStore(String, payment: PlatformPaymentClass? = nil)
    /// A pending operation was not given up on (code 104): the wallet holds
    /// no such open operation, it is not one that can be given up on, the
    /// possible execution was not acknowledged, or the wallet could not
    /// write what giving up leaves in its state. The operation is as it was.
    case pendingOperationNotAbandoned(String, payment: PlatformPaymentClass? = nil)
    /// A new identity's keys carry the classical DashPay pair (an ENCRYPTION
    /// or a DECRYPTION secp256k1 key bound to DashPay's `contactRequest`
    /// documents, at `keyIds`) on a network with the key exchange contract,
    /// which runs protocol version `networkVersion` (16 on), where a new
    /// identity no longer registers the pair (code 105). Refused on every way
    /// the wallet creates an identity (asset lock, Platform addresses,
    /// shielded pool, invitation claim), not retryable as it is. On a fresh
    /// create it is refused before anything is funded, and Rust classes it
    /// `.notSent`: create the identity again without the pair. A resumed or
    /// already funded lock is reported held, with that lock's class in
    /// `payment` (`.lockHeld`, or `.maybeSent`): never fund a new one. Read
    /// `payment`, not this case, for what to offer. A host asks before
    /// adding the pair
    /// (`ManagedPlatformWallet.newIdentityTakesClassicalDashPayKeys()`, or
    /// `NewIdentityKeySet.takesClassicalDashPayKeys`) and never infers it,
    /// or lets the wallet add it
    /// (`ManagedPlatformWallet.provisionNewIdentity(withClassicalDashPayKeys:)`).
    case newIdentityClassicalDashPayKeys(keyIds: [UInt32], networkVersion: UInt32, payment: PlatformPaymentClass? = nil)
    /// An identity update would add a key the identity (base58 `identityId`,
    /// as Rust sends it) already holds, by its key id or as the same key: the
    /// update's keys at `keyIds` (code 106). Refused before anything was
    /// signed: Rust classes it `.notSent`, not retryable as it is. Plan the
    /// keys again from the identity as the network holds it now (for the key
    /// exchange keys, `ManagedPlatformWallet.prePersistKeyExchangeKeys(identityId:keychain:storage:)`
    /// again).
    case identityUpdateKeysAlreadyHeld(identityId: String, keyIds: [UInt32], payment: PlatformPaymentClass? = nil)
    /// The wallet's own post-quantum (P2PQKH) Platform addresses were asked
    /// for on a manager that does not store them, so the wallet holds none.
    /// Refused before the mnemonic was read from the keychain: nothing was
    /// derived or sent. A manager configured with
    /// `configure(sdk:modelContainer:storesP2pqkhAddresses:)` stores them.
    case p2pqkhAddressStorageUnsupported(String, payment: PlatformPaymentClass? = nil)
    /// The wallet has no durable pending-batch store (code 110): it signs
    /// no batch, and cannot read the batches it signed before. Every wallet
    /// of a manager keeps them in the shielded store once
    /// `PlatformWalletManager.configureShielded(dbPath:)` has run on that
    /// manager, with no `bindShielded`.
    case pendingBatchStoreUnavailable(String, payment: PlatformPaymentClass? = nil)
    /// No stored batch matches this wallet, identity and intent (code 111).
    /// A missing record does not establish that the batch did not execute.
    case pendingBatchNotFound(String, payment: PlatformPaymentClass? = nil)
    /// The store could not list the identity's pending batches (code 112).
    case pendingBatchLookup(String, payment: PlatformPaymentClass? = nil)
    /// Resolving a stored batch failed (code 113): a proof could not be
    /// read, the nonces could not be reconciled, or the result could not be
    /// persisted. The batch stays recorded and may still execute; Rust
    /// classes it `.maybeSent`. Do not sign its items again.
    case pendingBatchResolution(String, payment: PlatformPaymentClass? = nil)
    /// An identity registration resumed from the tracked asset lock at
    /// `outPoint` (`"<txid>:<vout>"`, the txid in display order, as Rust
    /// sends it) named identity slot `requestedIdentityIndex`, but the lock
    /// was built for the registration of slot `recordedIdentityIndex`, its
    /// registration index (code 114). Refused before the lock was relayed or
    /// anything was signed: Rust classes it `.notSent`, not retryable as it
    /// is, and the lock stays tracked. Resume it with `recordedIdentityIndex`
    /// and the keys the wallet derives there. An invitation lock reclaimed
    /// with `consumeInvitationVoucher: true` registers at any slot and never
    /// reports it. Such a resume reported `assetLockFundingMismatch` (25)
    /// before.
    case assetLockRegistrationSlotMismatch(outPoint: String, recordedIdentityIndex: UInt32, requestedIdentityIndex: UInt32, payment: PlatformPaymentClass? = nil)
    /// The keys at `keyIds` of an identity registration resumed from the
    /// tracked asset lock at `outPoint` (`"<txid>:<vout>"`, the txid in
    /// display order, as Rust sends it) are not the keys this wallet derives
    /// from its seed at `identityIndex`, the lock's slot, for their key ids
    /// and types (code 115). Rust checks them against the seed, read through
    /// the mnemonic resolver, before the lock was relayed or anything was
    /// signed, so a funded lock never registers the keys of another slot.
    /// Not retryable as it is. `payment` names the lock as held
    /// (`.lockHeld`) while a resume can still take it on: never fund a new
    /// one. Derive the keys at `identityIndex` again and resume the lock with
    /// them.
    case identityKeysNotDerivedAtSlot(outPoint: String, identityIndex: UInt32, keyIds: [UInt32], payment: PlatformPaymentClass? = nil)
    /// A transfer or withdrawal from Platform addresses given a fee limit
    /// (`maxFeeCredits`) would keep `feeCredits` for its fee, more than the
    /// limit the user approved (code 116): the inputs Rust chose, or the
    /// network's protocol version, changed since the fee was shown. Nothing
    /// was signed or sent. Show `feeCredits` and, once the user accepts it,
    /// send again with it as the limit.
    case addressFeeAboveLimit(feeCredits: UInt64, maxFeeCredits: UInt64, payment: PlatformPaymentClass? = nil)
    /// Platform's rules for the keys of a new identity, at the protocol
    /// version the network runs, refuse the keys given (code 117): a key type
    /// the network does not admit yet, or a key structure its check refuses.
    /// On a fresh create it is refused before anything is funded, and Rust
    /// classes it `.notSent`: register another set of keys. A resumed or
    /// already funded lock is reported with that lock's class in `payment`:
    /// `.lockHeld` names a lock to resume with another set of keys, and
    /// `.maybeSent` names none, so reconcile the payment already made. Never
    /// fund a new lock for either. Read `payment`, not this case, for what
    /// to offer. The same keys meet the
    /// same refusal. The message names the version and the reason.
    case newIdentityKeysRefused(String, payment: PlatformPaymentClass? = nil)
    /// The data contract the network holds closes the document type to new
    /// documents (code 118), and Rust refused the create before anything was
    /// signed, paid or sent: `payment` is `.notSent` and nothing was charged.
    /// Where the network's DashPay closes `contactRequest` or
    /// `privateContactRequest`, sending or accepting a public or a version 1
    /// private contact request ends here; protocol version 16 keeps both
    /// open, and a later version is expected to close them. The same send meets the
    /// same refusal. The message names the document type and the contract.
    case documentTypeClosedToNewDocuments(String, payment: PlatformPaymentClass? = nil)
    /// Platform's rules for an identity's keys, at the protocol version the
    /// network runs, refuse a key an identity update adds or the limits a key
    /// limits update would leave a key with (code 119): a key type that may
    /// no longer be added, or a temporary key with a budget or an expiry
    /// beyond what such a key may carry. Rust refused before anything was
    /// signed or sent: `payment` is `.notSent` and nothing was charged.
    /// Change the key or the limits; an expiry refused for the age of the
    /// last proved block time passes once the identity is refreshed. The
    /// message names the key and the reason.
    case identityKeysUpdateRefused(String, payment: PlatformPaymentClass? = nil)
    /// The shielded account that would pay for a key exchange has no spendable
    /// notes, as of a note scan completed in this process. Refused before
    /// anything was signed or sent. Not retryable as it is: wait for pending
    /// spends to settle, or shield funds into the account. Code 120; the message is Rust's.
    case keyExchangeNoShieldedFunds(String, payment: PlatformPaymentClass? = nil)
    /// The account that would pay for a key exchange shows no notes, and no
    /// shielded scan has completed since launch, so Rust cannot say it is
    /// empty. Refused before anything was signed or sent. Run the shielded
    /// sync, then call again. Code 121; the message is Rust's.
    case keyExchangeShieldedBalanceNotKnown(String, payment: PlatformPaymentClass? = nil)
    /// The identity that would write a key exchange holds no key that signs
    /// one. Refused before anything was signed or sent. Add the keys with an
    /// identity update first (`prePersistKeyExchangeKeys`). Code 122; the message is Rust's.
    case keyExchangeSigningKeyMissing(String, payment: PlatformPaymentClass? = nil)
    /// The recipient of a key exchange is proved to hold no key one can be
    /// written to, or proved not to exist. Refused before anything was signed
    /// or sent. Not retryable: nobody can write to it until it adds a key. Code 123; the message is Rust's.
    case keyExchangeRecipientUnavailable(String, payment: PlatformPaymentClass? = nil)
    /// An earlier key exchange between the two identities is paid for and
    /// unconfirmed. Nothing was signed or sent by this call. Show the pair as
    /// pending: the shielded sync settles the payment, and a key exchange
    /// sync then reads the exchange if it was appended. Code 124; the message is Rust's.
    case keyExchangePending(String, payment: PlatformPaymentClass? = nil)
    /// The wallet already keeps a key exchange with the counterparty that
    /// still takes new documents. Refused before anything was signed or
    /// sent. Use the one it has. Code 125; the message is Rust's.
    case keyExchangeAlreadyEstablished(String, payment: PlatformPaymentClass? = nil)
    /// A key exchange was not written because what Rust read to decide it was
    /// not settled: the buckets are not read to their end, a proof was too
    /// old, the switch refresh failed, a key became unusable, or the
    /// recipient's keys could not be settled. Never a verdict on
    /// either identity. Refused before anything was paid or sent. The
    /// result's `retryable` says whether to call again. Code 126; the message is Rust's.
    case keyExchangeReadNotSettled(String, payment: PlatformPaymentClass? = nil)
    /// The network turned ECDSA P-384 off, and no reader accepts a key
    /// exchange appended after that. Refused before anything was paid or
    /// sent. Not retryable. Code 127; the message is Rust's.
    case keyExchangeSigningTurnedOff(String, payment: PlatformPaymentClass? = nil)
    /// The identity has sent this contact as many contact requests through a
    /// key exchange as there can be. Refused before anything was signed, paid
    /// or sent. Not retryable. The requests sent before, and the contact made
    /// with them, stay as they are. Code 128; the message is Rust's.
    case keyExchangeRequestsUsedUp(String, payment: PlatformPaymentClass? = nil)
    /// Saving a contact's nickname, note or hidden flag left the contact's
    /// details on Platform as they were, because they hold data this wallet
    /// cannot read in full and saving over them would lose it. Nothing was
    /// sent and the local copy was not changed. Code 129; the message names
    /// the contact and the reason, so the app can tell the user or leave the
    /// saved details to the app that wrote them.
    case contactInfoNotFullyReadable(String, payment: PlatformPaymentClass? = nil)
    /// The account's free shielded notes do not cover the payment, and others
    /// are held by a payment that is not settled yet (code 130). The held
    /// amount is not gone: a shielded sync settles that payment. Nothing was
    /// sent. Never offer to pay the earlier one again.
    case shieldedBalanceHeld(String, payment: PlatformPaymentClass? = nil)
    /// `PlatformWalletManager.sendPrivateContactRequest` was asked for while
    /// a public request to the same identity had no proved outcome, and the
    /// wallet's read proved the public one on Platform (code 131). The wallet
    /// recorded it as sent, and signed and paid for nothing: the two
    /// identities are linked on chain already, which a private request cannot
    /// undo. Say that the public request was delivered and let the user
    /// choose whether to send a private one too, with
    /// `ContactRequestIntent.again`.
    case publicContactRequestAlreadyDelivered(String, payment: PlatformPaymentClass? = nil)
    /// A new identity registration or top-up was refused because the asset
    /// locks at `outPoints` (`"<txid>:<vout>"`, the txid in display order, as
    /// Rust sends it) were funded earlier for the same purpose and are
    /// unfinished (code 132). Paying with a new lock beside one that may still
    /// execute can pay twice. Nothing was built or sent. Read what takes each
    /// lock further from `ManagedPlatformWallet.unfinishedAssetLocks()`: resume
    /// one, or warn the user, acknowledge every one of them
    /// (`acknowledgeUnfinishedAssetLock`, which also says when not to pay) and
    /// call again. `payment` is `.notSent` for a registration, whose slot is
    /// free again; a refused top-up names the lock to resume (`.lockHeld`) when
    /// there is one. So recognise the refusal by this case, not by its class.
    case unfinishedAssetLocks(outPoints: [String], payment: PlatformPaymentClass? = nil)
    /// A shielded fund-from-asset-lock resume (generic outpoint resume or a
    /// repeated-UUID wallet drain) named a different Orchard recipient than
    /// the one the tracked lock recorded when it was built. Nothing was
    /// submitted or paid; when `payment?.delivery` is `.lockHeld`, resume with
    /// the recorded recipient (`PersistentAssetLock.shieldedRecipientRaw43` /
    /// `TrackedAssetLock.shieldedRecipientRaw43`). Locks tracked before the
    /// recipient was recorded carry none and accept the caller's. Also an
    /// unbound identity top-up lock resumed or assigned to a different
    /// identity than the one its row recorded, and an external Platform-address
    /// funding (`TrackedAssetLock.hasPlatformAddressRecipients`) resumed as the
    /// wallet's own or to other addresses than it recorded: finish it with
    /// `ManagedPlatformAddressWallet.resumeFundFromAssetLockToRecordedRecipients`.
    /// Its refund (`refundUnpayableExternalFunding`) is refused with this too
    /// while the payment can still be made, or for other recipients than it
    /// recorded.
    ///
    /// `payment` is Rust's class; read `delivery`, not this case: `.lockHeld`
    /// supplies the tracked lock to resume with the recorded recipient;
    /// `.maybeSent` (a lock recovered from the chain, whose Platform use is
    /// unknown) supplies none, so reconcile the tracked locks rather than
    /// assume a lock is held.
    case assetLockRecipientMismatch(String, payment: PlatformPaymentClass? = nil)
    /// Code 89: an unbound identity top-up lock records no identity to pay,
    /// so no resume pays it; it may have been meant for someone else's
    /// identity. Nothing was submitted or paid. Not retryable as is: the
    /// user can assign it a recipient
    /// (`ManagedPlatformWallet.assignTopUpRecipient`) and then resume it.
    /// Platform may have consumed such a lock already, so assigning it is
    /// refused with `assetLockConsumptionUnknown` unless the user was told so
    /// and the assignment passes `acknowledgeUnknownConsumption`. The
    /// tracked-lock lists flag the likely candidates
    /// `identityRecipientUnassigned`; a `RecoveredFromChain` lock is not
    /// flagged but is assigned the same way.
    case assetLockRecipientUnknown(String, payment: PlatformPaymentClass? = nil)
    /// Code 90: the lock records no identity to pay (it was rebuilt from the
    /// chain or recovered from a host's record), so Platform may already have
    /// used it, which the wallet cannot tell; it was not assigned a recipient
    /// and nothing was stored or paid. Tell the user, then assign it with
    /// `acknowledgeUnknownConsumption`: if Platform already used the outpoint,
    /// the resume is refused there (`assetLockAlreadyConsumed`) and nothing is
    /// paid twice.
    case assetLockConsumptionUnknown(String, payment: PlatformPaymentClass? = nil)
    /// Code 93: an asset lock was built but its row could not be stored, so it
    /// was removed with its inputs released before anything was sent. Nothing
    /// was paid, and a new call cannot pay twice; `payment?.isRetryable` says
    /// whether the store's failure was transient or a permanent refusal. An
    /// outpoint an operation already reported at build time (the external
    /// identity top-up's `onAssetLockBuilt`, the CoinJoin drain's build
    /// callback) names the abandoned lock: drop the record and never resume
    /// it. The external top-up reports no outpoint for it after the call.
    case assetLockAbandonedBeforeSend(String, payment: PlatformPaymentClass? = nil)
    /// The asset lock cannot be used yet: its transaction has not reached the
    /// queried node, or it needs a ChainLock proof and is not chain-locked
    /// yet. Produced today by `claimInvitation`. `payment` says when:
    /// `.notSent` and retryable before the claim was built (retry once the
    /// lock propagates or is chain-locked), `.maybeSent` and not retryable
    /// when the claim submitted with its islock proof was refused (stale
    /// islock, input cap, or a size verdict that may be a node's): it may
    /// have been sent, so check the invitation's identity before claiming
    /// again.
    case assetLockNotChainLocked(String, payment: PlatformPaymentClass? = nil)
    /// A key of the DashPay invitation claim is already registered to
    /// another identity (base58 `identityId`, `nil` when Platform refused the
    /// broadcast without naming it), so the claim cannot be made with these
    /// keys. `consensus` is Platform's refusal (40207, or 10501 before
    /// protocol v11) when it came from the broadcast, `nil` when the claim's
    /// own lookup found the owner and nothing was sent.
    case invitationKeysAlreadyRegistered(
        identityId: String?,
        consensus: PlatformConsensusError?,
        payment: PlatformPaymentClass? = nil
    )
    /// The invitation's identity (base58 `identityId`) is this wallet's: the
    /// wallet already records it in one of its registration slots (no key
    /// the identity holds decides this). Nothing was recorded, and nothing was broadcast
    /// unless a node that lagged behind let the claim through; load the
    /// identity like any of the wallet's own.
    /// `payment` says which: `.notSent` (not retryable) when the claim's
    /// preflight found it, `.maybeSent` when Platform refused the claim.
    case invitationClaimedByThisWallet(identityId: String, payment: PlatformPaymentClass? = nil)
    /// Platform refused the invitation claim because the voucher, holding
    /// `amountDuffs`, does not pay for the identity it would create, which
    /// needs `requiredDuffs` (both Platform's figures). Platform charges
    /// nothing for this refusal. An earlier attempt may have reduced the
    /// voucher balance. The invitee needs a larger invitation.
    /// Not retryable. `consensus` is the refusal.
    case invitationVoucherTooSmall(
        amountDuffs: UInt64,
        requiredDuffs: UInt64,
        consensus: PlatformConsensusError?,
        payment: PlatformPaymentClass? = nil
    )
    /// The invitation claim could not verify Platform's answers yet (the
    /// quorum is not verified). Nothing was broadcast; retry once synced.
    case invitationNotReady(String, payment: PlatformPaymentClass? = nil)
    /// The contact requests with that identity came or went privately
    /// (protocol version 15): a public request to it, in reply or as a
    /// rotation, would publish the relationship, so the public accept and
    /// send refuse it and nothing was sent. Accept it with
    /// `PlatformWalletManager.acceptContactRequestReplyingInKind` (which picks
    /// the reply itself) or `acceptPrivateContactRequest`, or send with
    /// `PlatformWalletManager.sendPrivateContactRequest`.
    case privateContactRequestNeedsPrivateReply(String, payment: PlatformPaymentClass? = nil)
    /// The operation needs the shielded pool, and the native library was
    /// built without shielded support: today, accepting a contact request
    /// that came privately with
    /// `PlatformWalletManager.acceptContactRequestReplyingInKind`. Nothing
    /// was sent; a public or adopted reply works on such a build.
    case shieldedBuildRequired(String, payment: PlatformPaymentClass? = nil)
    /// The network does not serve the request yet: it is proven at a protocol
    /// version below the one that does, so the SDK did not send it. Expected
    /// on such a network (for example the private contact request store before
    /// protocol version 15); a host may stay quiet about it. An SDK pinned
    /// below the version is `sdkPinnedBelowProtocolVersion` instead.
    case protocolVersionNotActive(String, payment: PlatformPaymentClass? = nil)
    /// A private contact request to that identity is pending (code 71): in
    /// flight (another private send or reply reserved it), or paid for and
    /// not yet read back from the store, or a private payment the shielded
    /// store's journal keeps unresolved holds the pair. Read
    /// `payment?.delivery` first: `.notSent` means an earlier request, with
    /// nothing new paid, and `.maybeSent` that this one is paid for and not
    /// read back yet. Pending, not failed: do not submit it again. For a
    /// request through a key exchange a
    /// `ManagedPlatformWallet.syncKeyExchangeContactRequests` reads it. For
    /// the older private type a
    /// `ManagedPlatformWallet.syncPrivateContactRequests` that reads the
    /// entry back frees it, as does the payment proven never to execute; an
    /// endpoint's refusal of the payment does not.
    /// `ManagedPlatformWallet.privatePairHeld(senderId:recipientId:)` reads
    /// whether the pair is still held.
    case privateContactRequestPending(String, payment: PlatformPaymentClass? = nil)
    /// The wallet's private payments are not restored from the shielded
    /// store's journal, so its contact requests, public or private, sent or
    /// accepted, are held (code 72). Nothing was signed or sent.
    /// `PlatformWalletManager.configureShielded` (called when the manager is
    /// activated, before loading or creating wallets, and again after a
    /// failure) or binding the wallet's shielded account restores them; a
    /// private sync does not.
    /// `ManagedPlatformWallet.privateContactReadiness(identityId:)` reads
    /// whether they are restored and whether the last restoration failed,
    /// and `privatePaymentsRestoreFailure(identityId:)` why.
    case privateContactPaymentsNotRestored(String, payment: PlatformPaymentClass? = nil)
    /// The wallet's storage cannot keep a private payment's recovery state
    /// across a restart (code 73): it does not declare the private contact
    /// request scan state together with atomic changesets. A private send
    /// or reply is refused before anything is sealed or paid. A
    /// configuration error of the store, not something a retry fixes.
    case privateContactRecoveryUnsupported(String, payment: PlatformPaymentClass? = nil)
    /// DashPay's private contact request store could not be read to its end
    /// for the identity before a contact request or acceptance, public or
    /// private, was decided (code 74): a node behind the store already seen,
    /// or keys that kept changing, stop the read. Nothing was reserved, sent
    /// or paid; calling again continues the read. Not a pending request.
    /// Also when the wallet has not read yet, since the app started, what the
    /// identity sent through key exchanges: run
    /// `ManagedPlatformWallet.syncKeyExchangeContactRequests` and call again,
    /// as calling again alone does not help.
    case privateContactStoreNotRead(String, payment: PlatformPaymentClass? = nil)
    /// The SDK is pinned below the protocol version the request needs, so it
    /// did not send it, whatever the network runs (code 75). Only raising or
    /// removing the SDK's protocol version pin lifts it: a developer's
    /// setting, not something the user or a network upgrade changes. Also
    /// thrown by `ManagedPlatformWallet.prePersistIdentityKeysForRegistration(identityIndex:)`,
    /// `provisionNewIdentity(withClassicalDashPayKeys:)`
    /// and `newIdentityFundingMinimumCredits(includeDashPayKeys:)` when the
    /// keys a new identity would register at the network's protocol version
    /// need a version the pin does not reach: no key was stored and nothing
    /// was sent.
    case sdkPinnedBelowProtocolVersion(String, payment: PlatformPaymentClass? = nil)
    /// A public contact request to that identity was broadcast and may have
    /// been delivered, and no proof settled its outcome yet (code 76): the
    /// wallet holds the pair, keeping the signed transition, and refuses
    /// every contact request or acceptance to it, public or private, with
    /// nothing signed. The attempt that broadcast it reported
    /// `transactionBroadcastUnconfirmed` (20). Unconfirmed, not failed: do not
    /// submit it again. A public contact request sync (the DashPay sync)
    /// settles it: the request proved on Platform is recorded as sent, and one
    /// proved unable to write it frees the pair.
    /// `ManagedPlatformWallet.publicContactRequestUnconfirmed(senderId:recipientId:)`
    /// reads whether the pair is still held so. Also thrown by a public send
    /// or accept made while another public request to that identity is being
    /// sent: one is sent at a time, and nothing is signed for the second.
    case publicContactRequestUnconfirmed(String, payment: PlatformPaymentClass? = nil)
    /// A shielded spend run against a `ShieldedSpendPlan` selected different
    /// notes or a different fee than the plan, as the wallet's notes changed
    /// since, or is priced at another protocol version than the plan (code
    /// 77). Nothing is built or broadcast and no note stays reserved: plan
    /// again and confirm the new fee before spending.
    case shieldedPlanChanged(String, payment: PlatformPaymentClass? = nil)
    /// The wallet's notes cover a shielded spend, or its plan, only with more
    /// notes than one shielded transition spends (code 78). Nothing was
    /// reserved, built or broadcast: a smaller amount fits, or the notes can
    /// be merged first.
    case shieldedSpendTooManyNotes(String, payment: PlatformPaymentClass? = nil)
    /// A shielded withdrawal, or its plan, reserves an amount for Core below
    /// the protocol minimum for its Core fee rate or above the maximum (code
    /// 79). Nothing was reserved, built or broadcast: another amount fits.
    case shieldedWithdrawalAmountOutOfRange(String, payment: PlatformPaymentClass? = nil)
    /// The network runs a protocol version this SDK has no tables for (code
    /// 81), so a shielded transfer, unshield, withdrawal or identity top-up
    /// from the pool, or its plan, cannot be priced, and the keys a new
    /// identity registers cannot be decided
    /// (`prePersistIdentityKeysForRegistration(identityIndex:)`,
    /// `provisionNewIdentity(withClassicalDashPayKeys:)`). Nothing is
    /// built or broadcast and no note stays reserved; only an app update
    /// lifts it.
    case networkProtocolVersionUnsupported(String, payment: PlatformPaymentClass? = nil)
    /// An identity or key lookup failed (code 80). Key exchanges and other
    /// pre-funding lookups are unsent and retryable. A top-up resuming a
    /// funded asset lock can be `.lockHeld` or `.maybeSent`. Check
    /// `payment?.delivery` and `isRetryable` before retrying.
    case identityLookupFailed(String, payment: PlatformPaymentClass? = nil)
    /// `ManagedPlatformAddressWallet.balanceHistory(includeCompacted:)` kept
    /// getting a page of Platform's address balance changes proved below a
    /// height it had already read, within Rust's per-page retry bound, so it
    /// returned no history rather than a partial one. Every attempt got a
    /// successfully fetched, proof-verified reply below that height; errors
    /// from the SDK itself (its own stale-node rejection, transport or proof
    /// failures) keep their existing mapping. Nothing changed; load the
    /// history again later.
    case balanceHistoryInconsistentHeights(String, payment: PlatformPaymentClass? = nil)
    /// `sendShieldedTip` refused the tip with nothing sent: another tip from
    /// this wallet is being sent, or an earlier shielded payment to the
    /// recipient may still execute. This call sent nothing, unlike
    /// `shieldedSpendUnconfirmed`. The earlier payment may be the same tip
    /// and may pay the recipient: a shielded sync resolves it as executed or
    /// as unable to execute, so do not send again because the refusal
    /// ended, only once that payment is known to have failed.
    case shieldedTipPending(String, payment: PlatformPaymentClass? = nil)
    /// A shielded transfer, or a payment into the pool for the recipient of
    /// one, was refused with nothing sent (code 133): an earlier shielded
    /// transfer from this wallet is not settled. It is being sent, or it may
    /// have been sent and its outcome is not known. The wallet holds itself
    /// from the records it saved before sending, so keep no record of your
    /// own. The hold ends when a shielded sync sees the earlier transfer
    /// executed or proves that it can never execute. Unlike
    /// `shieldedSpendUnconfirmed`, this call sent nothing.
    case shieldedTransferUnresolved(String, payment: PlatformPaymentClass? = nil)
    /// A shielded tip started from a saved contact was refused because the
    /// username now belongs to another identity than the contact's: the name
    /// moved since the contact was saved. Nothing was sent. The user picks
    /// the recipient again; a tip to the name's new owner starts from the
    /// name, not from the contact.
    ///
    /// Also a contact request sent from a scanned contact code
    /// (`PlatformWalletManager.sendKeyExchangeContactRequest` with the scanned
    /// text) whose username names another identity than the given one. Nothing
    /// was sent or paid: ask the user again, about the identity the name
    /// belongs to now.
    case shieldedTipRecipientMismatch(String, payment: PlatformPaymentClass? = nil)
    /// A shielded tip was reviewed or sent for a username that has no DPNS
    /// name. Nothing was sent.
    case shieldedTipNameNotFound(String, payment: PlatformPaymentClass? = nil)
    /// The identity a shielded tip's username resolves to has no DashPay
    /// profile, or its profile publishes no valid shielded address: proven by
    /// the profile read, not a read that failed. Nothing was sent.
    case shieldedTipNoShieldedAddress(String, payment: PlatformPaymentClass? = nil)
    /// `sendShieldedTip` found that the username now resolves to another
    /// recipient than the reviewed one: another identity, another shielded
    /// address, or both. Nothing was sent; the user reviews and confirms the
    /// payment again. When the tip started from a saved contact, a name that
    /// moved to another identity is `shieldedTipRecipientMismatch` instead.
    case shieldedTipRecipientChanged(String, payment: PlatformPaymentClass? = nil)
    /// `shieldedIdentityBalance` did not finish within its wait budget (the
    /// wallet's state or its shielded store was held, by a scan for
    /// instance). Nothing failed and nothing changed: keep the last
    /// state shown and read again later. The
    /// only error of that read that means retry.
    case shieldedBalanceBusy(String, payment: PlatformPaymentClass? = nil)
    case walletAlreadyExists(String, payment: PlatformPaymentClass? = nil)
    /// Definitive shielded-broadcast failure: the shielded transition never
    /// left the wallet (refused before anything was sent), so it cannot
    /// execute; any reserved notes were released. Retry only where
    /// `isRetryable` (Rust's) says so.
    case shieldedBroadcastFailed(String, payment: PlatformPaymentClass? = nil)
    /// An identity create from the pool may have reached a node (a node's
    /// refusal or verdict included), its result is not proved and a direct
    /// fetch of the derived id came back empty. The wallet keeps the notes
    /// reserved and the saved transition; the identity may already exist on
    /// chain, so do not treat it as unregistered or re-submit. Callers that
    /// need the derived id should special-case the
    /// `.errorShieldedBroadcastUnconfirmed` result code (which carries
    /// `outIdentityId`) before falling back to this error: see
    /// `ShieldedIdentityCreateUnconfirmedError`.
    case shieldedBroadcastUnconfirmed(String, payment: PlatformPaymentClass? = nil)
    /// An identity create from the pool did not create its identity and can
    /// never execute, as proven reads show (code 91): every nullifier it
    /// publishes (a padding action's included) is spent and the identity is absent at or above the height they were
    /// spent by. The wallet keeps the notes reserved and the saved
    /// transition, as for an unconfirmed create, until a scan sees the notes
    /// spent; do not re-submit. The error describes what the reads proved,
    /// not what history shows: the activity row stays as for an
    /// unconfirmed create. The
    /// reads do not say what spent the notes: Platform's paid failure path for
    /// this transition (a key-state check failing in the block, such as a
    /// public-key hash already registered, which credits the denomination
    /// minus a penalty to the `sendToAddressOnCreationFailure` address) is one
    /// possible cause; for a create of two or more notes, the same notes spent
    /// by another transition (another device with this wallet's keys) is
    /// another. A single-note create also carries a padding nullifier no other
    /// transition spends, so such a spend leaves it unconfirmed (17).
    case shieldedIdentityCreateInputsConsumed(String, payment: PlatformPaymentClass? = nil)
    /// A shielded operation (shield from Platform addresses, unshield /
    /// transfer / withdrawal) may have reached a node and its result is not
    /// proved (a node's refusal or consensus verdict included). It may have
    /// executed; spends keep their notes reserved, and a shield is a pending
    /// operation of the wallet, which settles by itself. Do NOT auto-retry.
    ///
    /// `consensus` is set when the only node the transition was sent to
    /// refused it: the reason to show. It is that node's word and not a
    /// proof, so everything above still holds.
    case shieldedSpendUnconfirmed(
        String,
        consensus: PlatformConsensusError? = nil,
        payment: PlatformPaymentClass? = nil
    )
    /// A shielded spend could not be built against a Platform-recorded anchor —
    /// the wallet's commitment tree isn't synced to a checkpoint Platform has
    /// recorded (an in-progress / interrupted sync leaves it mid-block). Nothing
    /// was broadcast and the notes were released; retryable once the shielded
    /// sync reaches a confirmed state. Distinct from `shieldedSpendUnconfirmed`,
    /// which must NOT be retried.
    case shieldedNoRecordedAnchor(String, payment: PlatformPaymentClass? = nil)
    /// A shielded spend selected a note no checkpoint of the local commitment
    /// tree covers yet, or a token pool transfer or unshield selected a note
    /// past the leaves its pool's scan kept (code 88). Nothing was proved or
    /// broadcast and the notes were released: Rust classes it `.notSent` and
    /// retryable. For a credit pool note, the next shielded sync checkpoints
    /// the tree. For a token pool note, a gap before the point the scan
    /// resumes from returns this after every sync until a scan starts at or
    /// before it (a wallet resync restarts the scan from position 0). The
    /// message is the wallet's diagnostic, which says how to get past it.
    /// Distinct from `shieldedSpendUnconfirmed`, which must NOT be retried.
    case shieldedMerkleWitnessUnavailable(String, payment: PlatformPaymentClass? = nil)
    /// A withdrawal of a requested amount from Platform addresses is below
    /// the protocol minimum or above what the account can withdraw (code 89).
    /// Nothing was signed or sent. The message names the range;
    /// `ManagedPlatformAddressWallet.preflightWithdrawal(accountIndex:
    /// amountCredits:coreFeePerByte:)` reports it as numbers.
    case withdrawalAmountOutOfRange(String, payment: PlatformPaymentClass? = nil)
    /// The cached Platform Payment-account input set cannot cover a shield's
    /// requested amount plus the fee reserve retained on input 0. Despite the
    /// retained public Swift/FFI name, this is not a shielded-pool balance
    /// failure.
    case shieldedInsufficientBalance(String, payment: PlatformPaymentClass? = nil)
    /// A Core transaction or Platform state transition may have executed,
    /// but its outcome is unknown. Sync and reconcile the original operation
    /// before another submission. Core transactions retain their input
    /// protections; Platform state transitions have no Core UTXO reservation.
    /// Do NOT auto-retry. Sibling of `shieldedSpendUnconfirmed`.
    case transactionBroadcastUnconfirmed(String, payment: PlatformPaymentClass? = nil)
    /// A masternode (evonode) credit withdrawal may have reached a node and
    /// its result is not proved (a node's refusal or verdict included). It may
    /// have executed and a retry signs a second withdrawal: do NOT retry;
    /// re-read the claimable balance first (`.errorMasternodeWithdrawalUnconfirmed`).
    case masternodeWithdrawalUnconfirmed(String, payment: PlatformPaymentClass? = nil)
    /// The masternode list hasn't synced yet, so there is nothing to look a
    /// masternode up in (`.errorMasternodeListUnavailable`). Retry after
    /// masternode sync completes.
    case masternodeListUnavailable(String, payment: PlatformPaymentClass? = nil)
    /// Core definitively rejected the transaction and its input reservation
    /// was released. Retry only where `isRetryable` (Rust's) says so.
    case transactionBroadcastRejected(String, payment: PlatformPaymentClass? = nil)
    /// Address-nonce race (transfer or withdrawal from Platform addresses, or
    /// identity registration from them): Platform rejected the transition
    /// because the submitted address nonce raced its expected value. Not a
    /// retry signal: the verdict may follow an earlier dispatch that landed,
    /// so Rust classes it `.maybeSent` and not retryable; reconcile the
    /// original operation before submitting another transition. Shields and
    /// address-funded identity top-ups do not return it (a top-up returns
    /// `transactionBroadcastUnconfirmed`). The submitted and
    /// expected nonce values are in the message.
    case addressNonceMismatch(String, payment: PlatformPaymentClass? = nil)
    /// A quiesce/drain barrier (a reset or sync-stop) timed out with a
    /// sync pass still in flight. The operation failed closed — retry once
    /// sync is idle. SPV start, stop and storage clear also throw it while an
    /// SPV teardown is still running: call `stopSpv()` again.
    case shutdownIncomplete(String, payment: PlatformPaymentClass? = nil)
    /// SPV startup or teardown panicked. Not retryable: restart the app.
    /// `errorDescription` is fixed user text; the panic detail is on
    /// `failureReason`.
    case spvProcessRestartRequired(String, payment: PlatformPaymentClass? = nil)
    /// The signer has no usable private key for the requested public key
    /// (missing / stranded scalar) — the operation itself did not fail.
    /// Restored from the structured signer completion code
    /// (dashpay/platform#4060 finding 7); route to key repair. Kotlin
    /// parity: `DashSdkError.PlatformWallet.SigningKeyUnavailable`.
    ///
    /// `signMessage` also raises it for an address the wallet does not own.
    /// Distinct from `invalidParameter`, which means the address itself is
    /// unusable (unparseable, wrong network, or not P2PKH).
    case signingKeyUnavailable(String, payment: PlatformPaymentClass? = nil)
    /// A deferred (BIP70/BIP270) reservation token has outlived its funding
    /// reservation's lifetime — key-wallet's TTL may already have swept and
    /// re-selected the inputs. Nothing was broadcast. NOT retryable in place;
    /// rebuild the payment. Sibling of `reservationTokenConsumed` and
    /// `reservationWalletMismatch`, which this code used to conflate.
    case staleReservationToken(String, payment: PlatformPaymentClass? = nil)
    /// A deferred reservation token is unknown, already broadcast, or already
    /// released — the double-broadcast guard. This call broadcast nothing, but
    /// an earlier broadcast of the token may have sent the payment
    /// (`.maybeSent`): let sync settle it before building the payment again.
    /// NOT retryable.
    case reservationTokenConsumed(String, payment: PlatformPaymentClass? = nil)
    /// A deferred reservation token was minted against a different wallet
    /// generation than the one broadcasting it (e.g. a wallet re-created under
    /// the same id). Nothing was broadcast and the rightful owner's token was
    /// not consumed. NOT retryable through this handle; rebuild the payment.
    case reservationWalletMismatch(String, payment: PlatformPaymentClass? = nil)
    /// The DPNS name / document is not listed for sale, so it cannot be
    /// purchased and has no price to clear. Raised by the wallet's
    /// pre-flight read and by the consensus not-for-sale rejection; whether
    /// anything executed is `payment`'s to say.
    case notForSale(String, payment: PlatformPaymentClass? = nil)
    /// The listing no longer matches the price the user confirmed. Rebuilt
    /// from the FFI's JSON detail, so the UI can show both numbers. Whether
    /// anything was purchased is `payment`'s to say, and so is whether a
    /// re-prompt at `actual` is safe:
    /// - `.notSent`: the wallet's pre-flight read found the new price before
    ///   anything was signed or broadcast. Re-prompting at `actual` is safe.
    /// - `.maybeSent`: Platform rejected a broadcast purchase with a price
    ///   mismatch. The purchase may have executed; reconcile it (read the
    ///   name's owner) before offering another one.
    case priceChanged(documentId: String, expected: UInt64, actual: UInt64, payment: PlatformPaymentClass? = nil)
    /// The identity's credit balance cannot cover the operation. Both
    /// amounts are in credits (1 duff = 1000 credits) and include the fee
    /// reserve the wallet requires on top of a purchase price. Whether
    /// anything executed is `payment`'s to say.
    case insufficientIdentityCredits(
        identityId: String, required: UInt64, available: UInt64, payment: PlatformPaymentClass? = nil
    )
    /// The DPNS name is inside an active contested-name vote and cannot be
    /// listed, transferred, or purchased until the contest resolves.
    /// `endsAtMs == 0` means the vote's end time was unavailable — show it
    /// as unknown rather than as "ends at the epoch".
    case contestedNameNotTradable(label: String, endsAtMs: UInt64, payment: PlatformPaymentClass? = nil)
    /// RESERVED, and never produced today: the TERMINAL double-spend verdict,
    /// which would additionally attest that the confirmed spender's block is
    /// on the finalized chain. The wallet cannot prove that (chainlock
    /// contexts and the applied chainlock height are height-based promotion
    /// artifacts, not ancestry proofs), so every detection arrives as
    /// `assetLockInputContested`. The case is kept so the FFI code stays
    /// mapped and hosts that already branch on it keep compiling; if it ever
    /// ships it means what it always meant — unlike
    /// `transactionBroadcastUnconfirmed`, where the transaction may well be
    /// alive and discarding it would strand real funds, this is the one
    /// asset-lock error that lets a host discard the lock and rebuild it from
    /// currently-unspent inputs. The message names the lock's outpoint, the
    /// conflicting input, the confirmed spender, and that spender's finality.
    case assetLockInputConflict(String, payment: PlatformPaymentClass? = nil)
    /// The tracked asset lock spends an outpoint a different,
    /// already-confirmed transaction of this wallet spent first, so no peer
    /// will relay it while that spender stands. The resume still attempts
    /// recovery. With a ready transport, this is what the bounded proof wait
    /// expired with. In the `Broadcast` arm, after a readiness miss and
    /// pre-dispatch rejection, a still-standing conflict returns immediately
    /// after refreshing local finality and leaves that wait to the
    /// readiness-deferred retry. A `Broadcast`-status lock may also represent
    /// an earlier attempt that sent it, so this is not a claim that nothing
    /// reached the network.
    ///
    /// The only double-spend verdict the SDK emits, and PROVISIONAL: the
    /// tracked lock must NOT be discarded on this error. A conflict that
    /// persists across sessions still does not prove finalized ancestry —
    /// the sighting can even be a block record restored from a previous
    /// session whose block was reorganized out while the wallet was offline.
    /// Keep the tracked lock and resume it later (it is not a retry of the
    /// operation: `isRetryable` is `false` under `.lockHeld`);
    /// only `assetLockInputConflict`, or an independent finalized-ancestry
    /// proof, may authorize discarding it. No funds move either way: the
    /// confirmed spender is this wallet's own transaction, so the value
    /// behind the contested input lives on in it.
    ///
    /// `payment` is Rust's class: `.lockHeld` with the contested lock's
    /// outpoint, the lock a resume takes.
    case assetLockInputContested(String, payment: PlatformPaymentClass? = nil)
    /// Reading persisted wallet state failed on a store that classified the
    /// failure as retryable. Nothing was mutated — retry later. One of the
    /// two retryable persister cases, alongside `persisterStoreTransient`.
    case persisterLoadTransient(String, payment: PlatformPaymentClass? = nil)
    /// Reading persisted wallet state failed permanently. Do NOT retry;
    /// the store needs repair or re-provisioning.
    case persisterLoadFatal(String, payment: PlatformPaymentClass? = nil)
    /// Writing wallet state failed on a busy store, with the whole changeset
    /// round rolled back — nothing was committed, so re-issuing the
    /// operation is safe. Retry later.
    case persisterStoreTransient(String, payment: PlatformPaymentClass? = nil)
    /// Writing wallet state failed permanently. Do NOT retry until the
    /// underlying fault is fixed; the wallet rolled its in-memory state back.
    case persisterStoreFatal(String, payment: PlatformPaymentClass? = nil)
    /// A write violated a constraint / integrity rule — the data is wrong,
    /// as opposed to the storage engine being unhappy. Do NOT retry
    /// unchanged.
    case persisterStoreConstraint(String, payment: PlatformPaymentClass? = nil)
    /// Rehydrating persisted platform-address state into a newly registered
    /// wallet failed. Carries no retry classification: it wraps a wallet
    /// error rather than a store error.
    case persisterRestore(String, payment: PlatformPaymentClass? = nil)
    /// An earlier identity-funded shield is unresolved: of credits, one an older
    /// build of the app sent (one this build sent is `pendingOperationInProgress`).
    /// This request was not built or broadcast; wait for shielded sync before
    /// starting another.
    case shieldedIdentityDebitPending(String, payment: PlatformPaymentClass? = nil)
    /// A durable recovery record is malformed or invalid; retain it for diagnosis.
    case shieldedRecoveryCorrupted(String, payment: PlatformPaymentClass? = nil)
    /// Recovery needs its account and compatible keys; damaged ciphertext can look the same.
    case shieldedRecoveryKeysRequired(String, payment: PlatformPaymentClass? = nil)
    /// The named thing does not exist. For the deferred payment calls this is
    /// the wallet-was-REMOVED case: the token's wallet (or the wallet a payment
    /// was just signed against) is no longer registered in the manager, so there
    /// is no live generation to act through. Nothing was broadcast; the
    /// finalize path reconciles the build's reservation before returning. NOT
    /// retryable — unlike `reservationWalletMismatch`, no other generation holds
    /// this payment either.
    ///
    /// `ManagedPlatformWallet.prePersistIdentityKeysForRegistration(identityIndex:)`
    /// and `provisionNewIdentity(withClassicalDashPayKeys:)` throw it,
    /// `.notSent`, when the wallet was removed, or re-created under
    /// its id, while its keys were being stored: no key reached the Keychain
    /// after that, and keys stored before it stay there.
    case notFound(String, payment: PlatformPaymentClass? = nil)
    /// Platform refused the state transition, and the wallet layer has no
    /// dedicated case for that particular refusal. Carries the rs-dpp
    /// consensus code and family, so a host can branch on the exact rule that
    /// refused it (`error.consensusError?.code == 40722` is a second
    /// once-per-identity token claim), plus the rendered message `.unknown`
    /// would have carried.
    ///
    /// Only the catch-all FFI code reaches here. A rejection the wallet layer
    /// promotes to a code of its own (a changed listing price, an
    /// address-nonce race) keeps its typed case, which already carries the
    /// values that case exists for.
    case consensusRejection(PlatformConsensusError, String, payment: PlatformPaymentClass? = nil)
    /// The catch-all failure (code 99) with no consensus verdict. Like
    /// `walletOperation`, it carries the payment-delivery class Rust gave
    /// this failure, `nil` when no wallet error classified it or it was
    /// built from a success result. Among its failures: a mnemonic resolver
    /// that gave another wallet's seed for a new identity's keys, `.notSent`,
    /// refused before any key was derived or stored.
    case unknown(String, payment: PlatformPaymentClass? = nil)

    /// Platform's verdict when this error is a consensus rejection the wallet
    /// layer left untyped, so a caller can write
    /// `error.consensusError?.code == 40722` without pattern matching, and
    /// the refusal behind `.invitationKeysAlreadyRegistered` when Platform
    /// refused the broadcast, behind `.invitationVoucherTooSmall`, or behind
    /// `.shieldedSpendUnconfirmed`. `nil` for every other case, including the
    /// other typed promotions of specific rejections. It says why, not
    /// whether anything was sent: read `delivery` for that.
    public var consensusError: PlatformConsensusError? {
        switch self {
        case .consensusRejection(let consensus, _, _),
             .invitationKeysAlreadyRegistered(_, let consensus?, _),
             .invitationVoucherTooSmall(_, _, let consensus?, _),
             .shieldedSpendUnconfirmed(_, let consensus?, _):
            return consensus
        default:
            return nil
        }
    }

    /// Rust's class of the failure, read from the result it was built from.
    /// Carried by every case, so a host reads the same class Rust gave the
    /// result whatever its code: a `.notSent` under a shared code may offer
    /// the retry Rust allowed. `nil` when no wallet error classified the
    /// failure, or Swift threw the case itself without a result. `nil` means
    /// unclassified: not proven safe to retry, so never retry automatically
    /// on it.
    public var payment: PlatformPaymentClass? {
        switch self {
        case .nullPointer(_, let payment),
             .invalidHandle(_, let payment),
             .invalidParameter(_, let payment),
             .invalidIdentifier(_, let payment),
             .invalidNetwork(_, let payment),
             .walletOperation(_, let payment),
             .identityNotFound(_, let payment),
             .identityBalanceUnavailable(_, let payment),
             .contactNotFound(_, let payment),
             .utf8Conversion(_, let payment),
             .serialization(_, let payment),
             .deserialization(_, let payment),
             .memoryAllocation(_, let payment),
             .arithmeticOverflow(_, let payment),
             .noSelectableInputs(_, let payment),
             .coreInsufficientFunds(_, let payment),
             .assetLockNotTracked(_, let payment),
             .assetLockAlreadyConsumed(_, let payment),
             .assetLockFundingMismatch(_, let payment),
             .assetLockInsufficientFunds(_, let payment),
             .assetLockTooManyInputs(_, let payment),
             .assetLockFeeAboveCeiling(_, _, let payment),
             .identityFundingBelowMinimum(_, _, let payment),
             .pendingOperationInProgress(_, let payment),
             .earlierOperationExecuted(_, let payment),
             .earlierOperationUnattributed(_, let payment),
             .pendingOperationStore(_, let payment),
             .pendingOperationNotAbandoned(_, let payment),
             .newIdentityClassicalDashPayKeys(_, _, let payment),
             .identityUpdateKeysAlreadyHeld(_, _, let payment),
             .p2pqkhAddressStorageUnsupported(_, let payment),
             .pendingBatchStoreUnavailable(_, let payment),
             .pendingBatchNotFound(_, let payment),
             .pendingBatchLookup(_, let payment),
             .pendingBatchResolution(_, let payment),
             .assetLockRegistrationSlotMismatch(_, _, _, let payment),
             .identityKeysNotDerivedAtSlot(_, _, _, let payment),
             .addressFeeAboveLimit(_, _, let payment),
             .newIdentityKeysRefused(_, let payment),
             .documentTypeClosedToNewDocuments(_, let payment),
             .identityKeysUpdateRefused(_, let payment),
             .keyExchangeNoShieldedFunds(_, let payment),
             .keyExchangeShieldedBalanceNotKnown(_, let payment),
             .keyExchangeSigningKeyMissing(_, let payment),
             .keyExchangeRecipientUnavailable(_, let payment),
             .keyExchangePending(_, let payment),
             .keyExchangeAlreadyEstablished(_, let payment),
             .keyExchangeReadNotSettled(_, let payment),
             .keyExchangeSigningTurnedOff(_, let payment),
             .keyExchangeRequestsUsedUp(_, let payment),
             .contactInfoNotFullyReadable(_, let payment),
             .shieldedBalanceHeld(_, let payment),
             .publicContactRequestAlreadyDelivered(_, let payment),
             .unfinishedAssetLocks(_, let payment),
             .assetLockRecipientMismatch(_, let payment),
             .assetLockNotChainLocked(_, let payment),
             .invitationKeysAlreadyRegistered(_, _, let payment),
             .invitationClaimedByThisWallet(_, let payment),
             .invitationVoucherTooSmall(_, _, _, let payment),
             .invitationNotReady(_, let payment),
             .privateContactRequestNeedsPrivateReply(_, let payment),
             .shieldedBuildRequired(_, let payment),
             .protocolVersionNotActive(_, let payment),
             .privateContactRequestPending(_, let payment),
             .privateContactPaymentsNotRestored(_, let payment),
             .privateContactRecoveryUnsupported(_, let payment),
             .privateContactStoreNotRead(_, let payment),
             .sdkPinnedBelowProtocolVersion(_, let payment),
             .publicContactRequestUnconfirmed(_, let payment),
             .shieldedPlanChanged(_, let payment),
             .shieldedSpendTooManyNotes(_, let payment),
             .shieldedWithdrawalAmountOutOfRange(_, let payment),
             .networkProtocolVersionUnsupported(_, let payment),
             .identityLookupFailed(_, let payment),
             .balanceHistoryInconsistentHeights(_, let payment),
             .shieldedTipPending(_, let payment),
             .shieldedTransferUnresolved(_, let payment),
             .shieldedTipRecipientMismatch(_, let payment),
             .shieldedTipNameNotFound(_, let payment),
             .shieldedTipNoShieldedAddress(_, let payment),
             .shieldedTipRecipientChanged(_, let payment),
             .shieldedBalanceBusy(_, let payment),
             .walletAlreadyExists(_, let payment),
             .shieldedBroadcastFailed(_, let payment),
             .shieldedBroadcastUnconfirmed(_, let payment),
             .shieldedIdentityCreateInputsConsumed(_, let payment),
             .shieldedSpendUnconfirmed(_, _, let payment),
             .shieldedNoRecordedAnchor(_, let payment), .shieldedMerkleWitnessUnavailable(_, let payment),
             .withdrawalAmountOutOfRange(_, let payment),
             .assetLockRecipientUnknown(_, let payment), .assetLockConsumptionUnknown(_, let payment),
             .assetLockAbandonedBeforeSend(_, let payment),
             .shieldedInsufficientBalance(_, let payment),
             .transactionBroadcastUnconfirmed(_, let payment),
             .masternodeWithdrawalUnconfirmed(_, let payment),
             .masternodeListUnavailable(_, let payment),
             .transactionBroadcastRejected(_, let payment),
             .addressNonceMismatch(_, let payment),
             .shutdownIncomplete(_, let payment),
             .spvProcessRestartRequired(_, let payment),
             .signingKeyUnavailable(_, let payment),
             .staleReservationToken(_, let payment),
             .reservationTokenConsumed(_, let payment),
             .reservationWalletMismatch(_, let payment),
             .notForSale(_, let payment),
             .priceChanged(_, _, _, let payment),
             .insufficientIdentityCredits(_, _, _, let payment),
             .contestedNameNotTradable(_, _, let payment),
             .assetLockInputConflict(_, let payment),
             .assetLockInputContested(_, let payment),
             .persisterLoadTransient(_, let payment),
             .persisterLoadFatal(_, let payment),
             .persisterStoreTransient(_, let payment),
             .persisterStoreFatal(_, let payment),
             .persisterStoreConstraint(_, let payment),
             .persisterRestore(_, let payment),
             .shieldedIdentityDebitPending(_, let payment),
             .shieldedRecoveryCorrupted(_, let payment),
             .shieldedRecoveryKeysRequired(_, let payment),
             .notFound(_, let payment),
             .consensusRejection(_, _, let payment),
             .unknown(_, let payment):
            return payment
        }
    }

    /// Whether the failed payment may have left the wallet, as Rust
    /// classified it (`.lockHeld` with its outpoint included); see
    /// `payment`. `nil` means unclassified: not proven safe to retry.
    public var delivery: PlatformPaymentDelivery? {
        payment?.delivery
    }

    /// Whether the wallet allows running the failed operation again, as Rust
    /// decided it; see `payment`. `false` for an unclassified error.
    public var isRetryable: Bool {
        payment?.isRetryable ?? false
    }

    /// Whether a host shows this failure as Platform's refusal, as Rust
    /// marked it (`PlatformPaymentClass.isPlatformRefusal`); see `payment`.
    /// `delivery` stays `.maybeSent` beside it, with every hold that goes
    /// with that. `false` for an unclassified error and for one Swift threw
    /// itself.
    public var isPlatformRefusal: Bool {
        payment?.isPlatformRefusal ?? false
    }

    /// The `PlatformWalletResultCode` of this case: the code
    /// `init(code:message:consensus:payment:)` builds the case from, as Rust
    /// numbers it (`rawValue`), so a host that passes errors on (a bridge to
    /// another language, a log) can carry a number instead of the case.
    ///
    /// It is the code of the case, not a record of what Rust sent. The two
    /// differ for:
    /// - `.unknown`, which reads `.errorUnknown` (99) also when it was built
    ///   from a code newer than this mirror, from a code whose JSON detail
    ///   did not decode, or from a success result;
    /// - a case Swift raised itself before Rust was asked (a guard on an
    ///   argument or on the manager's state), which reads the code of its
    ///   case: the enum does not record whether Rust or Swift built it.
    ///
    /// `.consensusRejection` reads `.errorUnknown` (99), the only code it is
    /// built from.
    public var resultCode: PlatformWalletResultCode {
        switch self {
        case .nullPointer: return .errorNullPointer
        case .invalidHandle: return .errorInvalidHandle
        case .invalidParameter: return .errorInvalidParameter
        case .invalidIdentifier: return .errorInvalidIdentifier
        case .invalidNetwork: return .errorInvalidNetwork
        case .walletOperation: return .errorWalletOperation
        case .identityNotFound: return .errorIdentityNotFound
        case .identityBalanceUnavailable: return .errorIdentityBalanceUnavailable
        case .contactNotFound: return .errorContactNotFound
        case .utf8Conversion: return .errorUtf8Conversion
        case .serialization: return .errorSerialization
        case .deserialization: return .errorDeserialization
        case .memoryAllocation: return .errorMemoryAllocation
        case .arithmeticOverflow: return .errorArithmeticOverflow
        case .noSelectableInputs: return .errorNoSelectableInputs
        case .coreInsufficientFunds: return .errorCoreInsufficientFunds
        case .assetLockNotTracked: return .errorAssetLockNotTracked
        case .assetLockAlreadyConsumed: return .errorAssetLockAlreadyConsumed
        case .assetLockFundingMismatch: return .errorAssetLockFundingMismatch
        case .assetLockInsufficientFunds: return .errorAssetLockInsufficientFunds
        case .assetLockTooManyInputs: return .errorAssetLockTooManyInputs
        case .assetLockFeeAboveCeiling: return .errorAssetLockFeeAboveCeiling
        case .identityFundingBelowMinimum: return .errorIdentityFundingBelowMinimum
        case .newIdentityClassicalDashPayKeys: return .errorNewIdentityClassicalDashPayKeys
        case .identityUpdateKeysAlreadyHeld: return .errorIdentityUpdateKeysAlreadyHeld
        case .pendingOperationInProgress: return .errorPendingOperationInProgress
        case .earlierOperationExecuted: return .errorEarlierOperationExecuted
        case .earlierOperationUnattributed: return .errorEarlierOperationUnattributed
        case .pendingOperationStore: return .errorPendingOperationStore
        case .pendingOperationNotAbandoned: return .errorPendingOperationNotAbandoned
        case .p2pqkhAddressStorageUnsupported: return .errorP2pqkhAddressStorageUnsupported
        case .pendingBatchStoreUnavailable: return .errorPendingBatchStoreUnavailable
        case .pendingBatchNotFound: return .errorPendingBatchNotFound
        case .pendingBatchLookup: return .errorPendingBatchLookup
        case .pendingBatchResolution: return .errorPendingBatchResolution
        case .assetLockRegistrationSlotMismatch: return .errorAssetLockRegistrationSlotMismatch
        case .identityKeysNotDerivedAtSlot: return .errorIdentityKeysNotDerivedAtSlot
        case .addressFeeAboveLimit: return .errorAddressFeeAboveLimit
        case .newIdentityKeysRefused: return .errorNewIdentityKeysRefused
        case .documentTypeClosedToNewDocuments: return .errorDocumentTypeClosedToNewDocuments
        case .identityKeysUpdateRefused: return .errorIdentityKeysUpdateRefused
        case .keyExchangeNoShieldedFunds: return .errorKeyExchangeNoShieldedFunds
        case .keyExchangeShieldedBalanceNotKnown: return .errorKeyExchangeShieldedBalanceNotKnown
        case .keyExchangeSigningKeyMissing: return .errorKeyExchangeSigningKeyMissing
        case .keyExchangeRecipientUnavailable: return .errorKeyExchangeRecipientUnavailable
        case .keyExchangePending: return .errorKeyExchangePending
        case .keyExchangeAlreadyEstablished: return .errorKeyExchangeAlreadyEstablished
        case .keyExchangeReadNotSettled: return .errorKeyExchangeReadNotSettled
        case .keyExchangeSigningTurnedOff: return .errorKeyExchangeSigningTurnedOff
        case .keyExchangeRequestsUsedUp: return .errorKeyExchangeRequestsUsedUp
        case .contactInfoNotFullyReadable: return .errorContactInfoNotFullyReadable
        case .shieldedBalanceHeld: return .errorShieldedBalanceHeld
        case .publicContactRequestAlreadyDelivered: return .errorPublicContactRequestAlreadyDelivered
        case .unfinishedAssetLocks: return .errorUnfinishedAssetLocks
        case .assetLockRecipientMismatch: return .errorAssetLockRecipientMismatch
        case .assetLockRecipientUnknown: return .errorAssetLockRecipientUnknown
        case .assetLockConsumptionUnknown: return .errorAssetLockConsumptionUnknown
        case .assetLockAbandonedBeforeSend: return .errorAssetLockAbandonedBeforeSend
        case .assetLockNotChainLocked: return .errorAssetLockNotChainLocked
        case .invitationKeysAlreadyRegistered: return .errorInvitationKeysAlreadyRegistered
        case .invitationClaimedByThisWallet: return .errorInvitationClaimedByThisWallet
        case .invitationVoucherTooSmall: return .errorInvitationVoucherTooSmall
        case .invitationNotReady: return .errorInvitationNotReady
        case .privateContactRequestNeedsPrivateReply: return .errorPrivateContactRequestNeedsPrivateReply
        case .shieldedBuildRequired: return .errorShieldedBuildRequired
        case .protocolVersionNotActive: return .errorProtocolVersionNotActive
        case .privateContactRequestPending: return .errorPrivateContactRequestPending
        case .privateContactPaymentsNotRestored: return .errorPrivateContactPaymentsNotRestored
        case .privateContactRecoveryUnsupported: return .errorPrivateContactRecoveryUnsupported
        case .privateContactStoreNotRead: return .errorPrivateContactStoreNotRead
        case .sdkPinnedBelowProtocolVersion: return .errorSdkPinnedBelowProtocolVersion
        case .publicContactRequestUnconfirmed: return .errorPublicContactRequestUnconfirmed
        case .shieldedPlanChanged: return .errorShieldedPlanChanged
        case .shieldedSpendTooManyNotes: return .errorShieldedSpendTooManyNotes
        case .shieldedWithdrawalAmountOutOfRange: return .errorShieldedWithdrawalAmountOutOfRange
        case .networkProtocolVersionUnsupported: return .errorNetworkProtocolVersionUnsupported
        case .identityLookupFailed: return .errorIdentityLookupFailed
        case .balanceHistoryInconsistentHeights: return .errorBalanceHistoryInconsistentHeights
        case .shieldedTipPending: return .errorShieldedTipPending
        case .shieldedTransferUnresolved: return .errorShieldedTransferUnresolved
        case .shieldedTipRecipientMismatch: return .errorShieldedTipRecipientMismatch
        case .shieldedTipNameNotFound: return .errorShieldedTipNameNotFound
        case .shieldedTipNoShieldedAddress: return .errorShieldedTipNoShieldedAddress
        case .shieldedTipRecipientChanged: return .errorShieldedTipRecipientChanged
        case .shieldedBalanceBusy: return .errorShieldedBalanceBusy
        case .walletAlreadyExists: return .errorWalletAlreadyExists
        case .shieldedBroadcastFailed: return .errorShieldedBroadcastFailed
        case .shieldedBroadcastUnconfirmed: return .errorShieldedBroadcastUnconfirmed
        case .shieldedIdentityCreateInputsConsumed: return .errorShieldedIdentityCreateInputsConsumed
        case .shieldedSpendUnconfirmed: return .errorShieldedSpendUnconfirmed
        case .shieldedNoRecordedAnchor: return .errorShieldedNoRecordedAnchor
        case .shieldedMerkleWitnessUnavailable: return .errorShieldedMerkleWitnessUnavailable
        case .withdrawalAmountOutOfRange: return .errorWithdrawalAmountOutOfRange
        case .shieldedInsufficientBalance: return .errorShieldedInsufficientBalance
        case .transactionBroadcastUnconfirmed: return .errorTransactionBroadcastUnconfirmed
        case .masternodeWithdrawalUnconfirmed: return .errorMasternodeWithdrawalUnconfirmed
        case .masternodeListUnavailable: return .errorMasternodeListUnavailable
        case .transactionBroadcastRejected: return .errorTransactionBroadcastRejected
        case .addressNonceMismatch: return .errorAddressNonceMismatch
        case .shutdownIncomplete: return .errorShutdownIncomplete
        case .spvProcessRestartRequired: return .errorSpvProcessRestartRequired
        case .signingKeyUnavailable: return .errorSigningKeyUnavailable
        case .staleReservationToken: return .errorStaleReservationToken
        case .reservationTokenConsumed: return .errorReservationTokenConsumed
        case .reservationWalletMismatch: return .errorReservationWalletMismatch
        case .notForSale: return .errorDocumentNotForSale
        case .priceChanged: return .errorDocumentPriceChanged
        case .insufficientIdentityCredits: return .errorInsufficientIdentityCredits
        case .contestedNameNotTradable: return .errorContestedNameNotTradable
        case .assetLockInputConflict: return .errorAssetLockInputConflict
        case .assetLockInputContested: return .errorAssetLockInputContested
        case .persisterLoadTransient: return .errorPersisterLoadTransient
        case .persisterLoadFatal: return .errorPersisterLoadFatal
        case .persisterStoreTransient: return .errorPersisterStoreTransient
        case .persisterStoreFatal: return .errorPersisterStoreFatal
        case .persisterStoreConstraint: return .errorPersisterStoreConstraint
        case .persisterRestore: return .errorPersisterRestore
        case .shieldedIdentityDebitPending: return .errorShieldedIdentityDebitPending
        case .shieldedRecoveryCorrupted: return .errorShieldedRecoveryCorrupted
        case .shieldedRecoveryKeysRequired: return .errorShieldedRecoveryKeysRequired
        case .notFound: return .notFound
        case .consensusRejection, .unknown: return .errorUnknown
        }
    }

    /// What to show a person. For most cases this is still the diagnostic
    /// detail Rust attached to the originating `PlatformWalletFFIResult` (or
    /// the context string a Swift-side guard chose when constructing the
    /// error inline); the persister cases and the value-carrying marketplace
    /// rejections compose their own text instead, because theirs is an error
    /// chain or a JSON payload that reads as gibberish in an alert. The
    /// persister chain stays available on `failureReason`.
    public var errorDescription: String? {
        switch self {
        case .nullPointer(let m, _), .invalidHandle(let m, _), .invalidParameter(let m, _),
             .invalidIdentifier(let m, _), .invalidNetwork(let m, _), .walletOperation(let m, _),
             .identityNotFound(let m, _), .identityBalanceUnavailable(let m, _), .contactNotFound(let m, _), .utf8Conversion(let m, _),
             .serialization(let m, _), .deserialization(let m, _), .memoryAllocation(let m, _),
             .arithmeticOverflow(let m, _), .noSelectableInputs(let m, _),
             .coreInsufficientFunds(let m, _),
             .assetLockNotTracked(let m, _), .assetLockAlreadyConsumed(let m, _),
             .assetLockFundingMismatch(let m, _), .assetLockInsufficientFunds(let m, _),
             .assetLockTooManyInputs(let m, _), .assetLockRecipientMismatch(let m, _),
             .p2pqkhAddressStorageUnsupported(let m, _),
             .pendingBatchStoreUnavailable(let m, _), .pendingBatchNotFound(let m, _),
             .pendingBatchLookup(let m, _), .pendingBatchResolution(let m, _),
             .assetLockNotChainLocked(let m, _), .invitationNotReady(let m, _),
             .pendingOperationStore(let m, _), .pendingOperationNotAbandoned(let m, _),
             .privateContactRequestNeedsPrivateReply(let m, _),
             .shieldedBuildRequired(let m, _), .protocolVersionNotActive(let m, _),
             .privateContactRequestPending(let m, _), .privateContactPaymentsNotRestored(let m, _),
             .privateContactRecoveryUnsupported(let m, _),
             .privateContactStoreNotRead(let m, _), .sdkPinnedBelowProtocolVersion(let m, _),
             .newIdentityKeysRefused(let m, _),
             .documentTypeClosedToNewDocuments(let m, _),
             .identityKeysUpdateRefused(let m, _),
             .keyExchangeNoShieldedFunds(let m, _),
             .keyExchangeShieldedBalanceNotKnown(let m, _),
             .keyExchangeSigningKeyMissing(let m, _),
             .keyExchangeRecipientUnavailable(let m, _),
             .keyExchangePending(let m, _),
             .keyExchangeAlreadyEstablished(let m, _),
             .keyExchangeReadNotSettled(let m, _),
             .keyExchangeSigningTurnedOff(let m, _),
             .keyExchangeRequestsUsedUp(let m, _),
             .contactInfoNotFullyReadable(let m, _),
             .shieldedBalanceHeld(let m, _),
             .publicContactRequestAlreadyDelivered(let m, _),
             .publicContactRequestUnconfirmed(let m, _), .shieldedPlanChanged(let m, _),
             .shieldedSpendTooManyNotes(let m, _), .shieldedWithdrawalAmountOutOfRange(let m, _),
             .networkProtocolVersionUnsupported(let m, _),
             .identityLookupFailed(let m, _),
             .balanceHistoryInconsistentHeights(let m, _),
             .shieldedTipPending(let m, _), .shieldedTipRecipientMismatch(let m, _),
             .shieldedTransferUnresolved(let m, _), .earlierOperationUnattributed(let m, _),
             .shieldedTipNameNotFound(let m, _), .shieldedTipNoShieldedAddress(let m, _),
             .shieldedTipRecipientChanged(let m, _),
             .shieldedBalanceBusy(let m, _),
             .walletAlreadyExists(let m, _), .shieldedBroadcastFailed(let m, _),
             .shieldedBroadcastUnconfirmed(let m, _), .shieldedSpendUnconfirmed(let m, _, _),
             .shieldedIdentityCreateInputsConsumed(let m, _),
             .shieldedNoRecordedAnchor(let m, _), .shieldedMerkleWitnessUnavailable(let m, _),
             .withdrawalAmountOutOfRange(let m, _),
             .assetLockRecipientUnknown(let m, _), .assetLockConsumptionUnknown(let m, _),
             .assetLockAbandonedBeforeSend(let m, _),
             .shieldedInsufficientBalance(let m, _),
             .shieldedIdentityDebitPending(let m, _),
             .shieldedRecoveryCorrupted(let m, _), .shieldedRecoveryKeysRequired(let m, _),
             .transactionBroadcastUnconfirmed(let m, _),
             .masternodeWithdrawalUnconfirmed(let m, _),
             .masternodeListUnavailable(let m, _),
             .transactionBroadcastRejected(let m, _),
             .addressNonceMismatch(let m, _),
             .shutdownIncomplete(let m, _),
             .signingKeyUnavailable(let m, _),
             .staleReservationToken(let m, _), .reservationTokenConsumed(let m, _),
             .reservationWalletMismatch(let m, _),
             .notForSale(let m, _),
             .assetLockInputConflict(let m, _),
             .assetLockInputContested(let m, _),
             .consensusRejection(_, let m, _),
             .notFound(let m, _), .unknown(let m, _):
            return m
        // The persister messages are a nested Rust error chain naming the
        // operation, the backend classification and the store's own phrasing
        // ("… changeset: persistence backend error (Transient): database is
        // locked"). That is log material, not alert material, so these six
        // state what the person can do and leave the chain on
        // `failureReason`. Which text applies is the CASE's meaning: a
        // transient is worth retrying, a read failure and a write failure
        // must not be described to a user as each other.
        // A busy store is worth retrying only where Rust allowed it.
        case .persisterLoadTransient(_, let payment), .persisterStoreTransient(_, let payment):
            return payment?.isRetryable == true
                ? "The wallet database is busy. Try again in a moment."
                : "The wallet database is busy."
        case .persisterLoadFatal, .persisterRestore:
            return "The wallet data could not be read and may need to be restored."
        case .persisterStoreFatal, .persisterStoreConstraint:
            return "The wallet data could not be saved and may need to be restored."
        case .spvProcessRestartRequired:
            return "Sync could not be stopped cleanly. Restart the app to use it again."
        // The three value-carrying marketplace rejections compose their
        // description from the typed values, because their FFI message is
        // the machine-readable JSON detail — showing that raw would be
        // gibberish in a UI alert.
        // Whether anything was purchased is the payment class's to say
        // (`payment`), not this text's.
        case .priceChanged(_, let expected, let actual, _):
            return "The price changed from \(expected) to \(actual) credits before the purchase "
                + "could be confirmed."
        case .assetLockFeeAboveCeiling(let feeDuffs, let maxFeeDuffs, _):
            return "The asset lock would pay a fee of \(feeDuffs) duffs, above the approved "
                + "\(maxFeeDuffs) duffs."
        case .identityFundingBelowMinimum(let fundingDuffs, let minimumDuffs, _):
            return "The new identity's keys need an asset lock of at least \(minimumDuffs) duffs; "
                + "\(fundingDuffs) duffs were asked for."
        case .pendingOperationInProgress(let operationId, _):
            return "An earlier operation (\(operationId.map { String(format: "%02x", $0) }.joined())) "
                + "is still in progress and its outcome is not known yet. Nothing was sent for "
                + "this request. Check the earlier operation's outcome before asking again."
        case .earlierOperationExecuted(let operationId, _):
            return "An earlier request for this operation "
                + "(\(operationId.map { String(format: "%02x", $0) }.joined())) was found to have "
                + "executed. Nothing new was sent; check the result before asking again."
        // Refused before anything is funded on a fresh create, but reported
        // under a resumed or already funded lock with that lock's class: say
        // nothing was sent only when the error's own class says so.
        case .newIdentityClassicalDashPayKeys(let keyIds, let networkVersion, let payment):
            let keys = keyIds.map { String($0) }.joined(separator: ", ")
            let refusal = "A new identity no longer registers the classical DashPay keys \(keys) "
                + "on a network with key exchanges (protocol version \(networkVersion))."
            guard case .notSent? = payment?.delivery else {
                return refusal
            }
            return refusal + " Nothing was sent; create the identity again."
        case .identityUpdateKeysAlreadyHeld(let identityId, let keyIds, _):
            let keys = keyIds.map { String($0) }.joined(separator: ", ")
            return "The proposed keys \(keys) conflict with keys identity \(identityId) "
                + "already holds. Nothing was sent; plan the keys again."
        case .assetLockRegistrationSlotMismatch(let outPoint, let recordedIdentityIndex, let requestedIdentityIndex, _):
            return "Asset lock \(outPoint) funds the registration of identity slot "
                + "\(recordedIdentityIndex), not \(requestedIdentityIndex). Nothing was sent; "
                + "resume it with the slot it was built for."
        // Reported held while a resume can still take the lock on: the text
        // says what to do and leaves whether anything was sent to `payment`.
        case .identityKeysNotDerivedAtSlot(let outPoint, let identityIndex, let keyIds, _):
            let keys = keyIds.map { String($0) }.joined(separator: ", ")
            return "The keys \(keys) are not the keys this wallet derives at identity slot "
                + "\(identityIndex), the slot asset lock \(outPoint) registers. Derive the keys "
                + "at that slot again and resume the lock with them."
        case .unfinishedAssetLocks(let outPoints, _):
            return "An earlier payment of the same kind is unfinished: asset lock "
                + outPoints.joined(separator: ", ")
                + ". A new payment could pay twice. Nothing was sent."
        case .addressFeeAboveLimit(let feeCredits, let maxFeeCredits, _):
            return "The fee would be up to \(feeCredits) credits, above the approved "
                + "\(maxFeeCredits) credits."
        case .insufficientIdentityCredits(let identityId, let required, let available, _):
            return "Identity \(identityId) has \(available) credits but \(required) are required."
        case .invitationKeysAlreadyRegistered(let identityId, _, _):
            guard let identityId else {
                return "A key of this invitation claim is already registered to another identity."
            }
            return "A key of this invitation claim is already registered to identity \(identityId)."
        case .invitationClaimedByThisWallet(let identityId, _):
            return "This invitation was already claimed by this wallet as identity \(identityId)."
        case .invitationVoucherTooSmall(let amountDuffs, let requiredDuffs, _, _):
            return "The invitation holds \(amountDuffs) duffs, but the identity it would create "
                + "needs \(requiredDuffs) duffs. This attempt did not consume the invitation."
        case .contestedNameNotTradable(let label, let endsAtMs, _):
            if endsAtMs == 0 {
                return "\"\(label)\" is in an active contested-name vote and cannot be traded "
                    + "until the contest resolves."
            }
            return "\"\(label)\" is in an active contested-name vote (ends at \(endsAtMs) ms) "
                + "and cannot be traded until the contest resolves."
        }
    }

    /// The raw diagnostic chain behind a case whose `errorDescription` is
    /// user-facing text — log it, do not display it. `nil` for every case
    /// that already passes its detail through as the description.
    public var failureReason: String? {
        switch self {
        case .persisterLoadTransient(let m, _), .persisterLoadFatal(let m, _),
             .persisterStoreTransient(let m, _), .persisterStoreFatal(let m, _),
             .persisterStoreConstraint(let m, _), .persisterRestore(let m, _),
             .spvProcessRestartRequired(let m, _):
            return m
        default:
            return nil
        }
    }

    init(result: PlatformWalletResult) {
        self.init(
            code: result.code,
            message: result.message,
            consensus: result.consensusError,
            payment: result.paymentClass
        )
    }

    /// Internal seam for exercising the stable error-code/detail contract
    /// without manufacturing a Rust-owned `PlatformWalletFFIResult` string.
    /// Production callers continue to enter through `init(result:)`.
    ///
    /// `consensus` is Platform's verdict when the result carried one, and is
    /// consulted on the catch-all code, where it picks the case, and on codes
    /// 18 and 63, which keep it beside their own classification. Every other code is
    /// a classification the wallet layer chose deliberately and must keep
    /// reaching its own case.
    ///
    /// `payment` is Rust's class of the failure, kept by the cases that carry
    /// one; `nil` when no wallet error classified it. It is never derived
    /// from `code`.
    init(
        code: PlatformWalletResultCode,
        message: String?,
        consensus: PlatformConsensusError? = nil,
        payment: PlatformPaymentClass? = nil
    ) {
        let detail = message ?? "<no detail from Rust>"
        switch code {
        case .success:
            // Constructing an error from a success result is a caller bug
            self = .unknown(
                message ?? "PlatformWalletError built from a success result",
                payment: nil
            )
        case .errorInvalidHandle:     self = .invalidHandle(detail, payment: payment)
        case .errorInvalidParameter:  self = .invalidParameter(detail, payment: payment)
        case .errorNullPointer:       self = .nullPointer(detail, payment: payment)
        case .errorSerialization:     self = .serialization(detail, payment: payment)
        case .errorDeserialization:   self = .deserialization(detail, payment: payment)
        case .errorWalletOperation:   self = .walletOperation(detail, payment: payment)
        case .errorIdentityNotFound:  self = .identityNotFound(detail, payment: payment)
        case .errorIdentityBalanceUnavailable: self = .identityBalanceUnavailable(detail, payment: payment)
        case .errorContactNotFound:   self = .contactNotFound(detail, payment: payment)
        case .errorInvalidNetwork:    self = .invalidNetwork(detail, payment: payment)
        case .errorInvalidIdentifier: self = .invalidIdentifier(detail, payment: payment)
        case .errorMemoryAllocation:  self = .memoryAllocation(detail, payment: payment)
        case .errorUtf8Conversion:    self = .utf8Conversion(detail, payment: payment)
        case .errorArithmeticOverflow: self = .arithmeticOverflow(detail, payment: payment)
        case .errorNoSelectableInputs: self = .noSelectableInputs(detail, payment: payment)
        case .errorCoreInsufficientFunds: self = .coreInsufficientFunds(detail, payment: payment)
        case .errorAssetLockNotTracked: self = .assetLockNotTracked(detail, payment: payment)
        case .errorAssetLockAlreadyConsumed: self = .assetLockAlreadyConsumed(detail, payment: payment)
        case .errorAssetLockFundingMismatch: self = .assetLockFundingMismatch(detail, payment: payment)
        case .errorAssetLockInsufficientFunds: self = .assetLockInsufficientFunds(detail, payment: payment)
        case .errorAssetLockTooManyInputs: self = .assetLockTooManyInputs(detail, payment: payment)
        case .errorAssetLockFeeAboveCeiling:
            // JSON detail, decoded like the marketplace codes: a malformed
            // payload degrades to `.unknown(detail)` rather than trapping.
            if let d = AssetLockFeeDetail.decode(detail) {
                self = .assetLockFeeAboveCeiling(
                    feeDuffs: d.feeDuffs, maxFeeDuffs: d.maxFeeDuffs, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorIdentityFundingBelowMinimum:
            // JSON detail, decoded like code 94: a malformed payload degrades
            // to `.unknown(detail)` rather than trapping.
            if let d = IdentityFundingDetail.decode(detail) {
                self = .identityFundingBelowMinimum(
                    fundingDuffs: d.fundingDuffs, minimumDuffs: d.minimumDuffs, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorPendingOperationInProgress:
            // JSON detail, decoded like code 100: a malformed payload
            // degrades to `.unknown(detail)` rather than trapping.
            if let operationId = PendingOperationDetail.decode(detail) {
                self = .pendingOperationInProgress(operationId: operationId, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorEarlierOperationExecuted:
            if let operationId = PendingOperationDetail.decode(detail) {
                self = .earlierOperationExecuted(operationId: operationId, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorEarlierOperationUnattributed:
            self = .earlierOperationUnattributed(detail, payment: payment)
        case .errorPendingOperationStore:
            self = .pendingOperationStore(detail, payment: payment)
        case .errorPendingOperationNotAbandoned:
            self = .pendingOperationNotAbandoned(detail, payment: payment)
        case .errorNewIdentityClassicalDashPayKeys:
            // JSON detail, decoded like code 100: a malformed payload
            // degrades to `.unknown(detail)` rather than trapping.
            if let d = NewIdentityClassicalDashPayKeysDetail.decode(detail) {
                self = .newIdentityClassicalDashPayKeys(
                    keyIds: d.keyIds, networkVersion: d.networkVersion, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorIdentityUpdateKeysAlreadyHeld:
            // JSON detail, decoded like code 100: a malformed payload
            // degrades to `.unknown(detail)` rather than trapping.
            if let d = IdentityUpdateKeysAlreadyHeldDetail.decode(detail) {
                self = .identityUpdateKeysAlreadyHeld(
                    identityId: d.identityId, keyIds: d.keyIds, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorP2pqkhAddressStorageUnsupported:
            self = .p2pqkhAddressStorageUnsupported(detail, payment: payment)
        case .errorPendingBatchStoreUnavailable:
            self = .pendingBatchStoreUnavailable(detail, payment: payment)
        case .errorPendingBatchNotFound:
            self = .pendingBatchNotFound(detail, payment: payment)
        case .errorPendingBatchLookup:
            self = .pendingBatchLookup(detail, payment: payment)
        case .errorPendingBatchResolution:
            self = .pendingBatchResolution(detail, payment: payment)
        case .errorAssetLockRegistrationSlotMismatch:
            // JSON detail, decoded like code 105: a malformed payload
            // degrades to `.unknown(detail)` rather than trapping.
            if let d = AssetLockRegistrationSlotMismatchDetail.decode(detail) {
                self = .assetLockRegistrationSlotMismatch(
                    outPoint: d.outPoint,
                    recordedIdentityIndex: d.recordedIdentityIndex,
                    requestedIdentityIndex: d.requestedIdentityIndex,
                    payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorIdentityKeysNotDerivedAtSlot:
            // JSON detail, decoded like code 105: a malformed payload
            // degrades to `.unknown(detail)` rather than trapping.
            if let d = IdentityKeysNotDerivedAtSlotDetail.decode(detail) {
                self = .identityKeysNotDerivedAtSlot(
                    outPoint: d.outPoint, identityIndex: d.identityIndex, keyIds: d.keyIds,
                    payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorAddressFeeAboveLimit:
            // JSON detail, decoded like code 94: a malformed payload degrades
            // to `.unknown(detail)` rather than trapping.
            if let d = AddressFeeDetail.decode(detail) {
                self = .addressFeeAboveLimit(
                    feeCredits: d.feeCredits, maxFeeCredits: d.maxFeeCredits, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorNewIdentityKeysRefused:
            self = .newIdentityKeysRefused(detail, payment: payment)
        case .errorDocumentTypeClosedToNewDocuments:
            self = .documentTypeClosedToNewDocuments(detail, payment: payment)
        case .errorIdentityKeysUpdateRefused:
            self = .identityKeysUpdateRefused(detail, payment: payment)
        case .errorKeyExchangeNoShieldedFunds:
            self = .keyExchangeNoShieldedFunds(detail, payment: payment)
        case .errorKeyExchangeShieldedBalanceNotKnown:
            self = .keyExchangeShieldedBalanceNotKnown(detail, payment: payment)
        case .errorKeyExchangeSigningKeyMissing:
            self = .keyExchangeSigningKeyMissing(detail, payment: payment)
        case .errorKeyExchangeRecipientUnavailable:
            self = .keyExchangeRecipientUnavailable(detail, payment: payment)
        case .errorKeyExchangePending:
            self = .keyExchangePending(detail, payment: payment)
        case .errorKeyExchangeAlreadyEstablished:
            self = .keyExchangeAlreadyEstablished(detail, payment: payment)
        case .errorKeyExchangeReadNotSettled:
            self = .keyExchangeReadNotSettled(detail, payment: payment)
        case .errorKeyExchangeSigningTurnedOff:
            self = .keyExchangeSigningTurnedOff(detail, payment: payment)
        case .errorKeyExchangeRequestsUsedUp:
            self = .keyExchangeRequestsUsedUp(detail, payment: payment)
        case .errorContactInfoNotFullyReadable:
            self = .contactInfoNotFullyReadable(detail, payment: payment)
        case .errorShieldedBalanceHeld:
            self = .shieldedBalanceHeld(detail, payment: payment)
        case .errorPublicContactRequestAlreadyDelivered:
            self = .publicContactRequestAlreadyDelivered(detail, payment: payment)
        case .errorUnfinishedAssetLocks:
            // JSON detail, decoded like code 105: a malformed payload
            // degrades to `.unknown(detail)` rather than trapping.
            if let d = UnfinishedAssetLocksDetail.decode(detail) {
                self = .unfinishedAssetLocks(outPoints: d.outPoints, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorAssetLockRecipientMismatch:
            self = .assetLockRecipientMismatch(detail, payment: payment)
        case .errorAssetLockNotChainLocked:
            self = .assetLockNotChainLocked(detail, payment: payment)
        case .errorInvitationNotReady: self = .invitationNotReady(detail, payment: payment)
        // Codes 63/64 carry a stable JSON detail naming the identity; a
        // payload that does not decode degrades to `.unknown(detail)`.
        case .errorInvitationKeysAlreadyRegistered:
            if let d = InvitationErrorDetail.decode(detail) {
                self = .invitationKeysAlreadyRegistered(
                    identityId: d.identityId, consensus: consensus, payment: payment
                )
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorInvitationClaimedByThisWallet:
            if let identityId = InvitationErrorDetail.decode(detail)?.identityId {
                self = .invitationClaimedByThisWallet(identityId: identityId, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorInvitationVoucherTooSmall:
            // JSON detail, decoded like code 100: a malformed payload degrades
            // to `.unknown(detail)` rather than trapping.
            if let d = InvitationVoucherDetail.decode(detail) {
                self = .invitationVoucherTooSmall(
                    amountDuffs: d.amountDuffs, requiredDuffs: d.requiredDuffs,
                    consensus: consensus, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorPrivateContactRequestNeedsPrivateReply:
            self = .privateContactRequestNeedsPrivateReply(detail, payment: payment)
        case .errorShieldedBuildRequired:
            self = .shieldedBuildRequired(detail, payment: payment)
        case .errorProtocolVersionNotActive:
            self = .protocolVersionNotActive(detail, payment: payment)
        case .errorPrivateContactRequestPending:
            self = .privateContactRequestPending(detail, payment: payment)
        case .errorPrivateContactPaymentsNotRestored:
            self = .privateContactPaymentsNotRestored(detail, payment: payment)
        case .errorPrivateContactRecoveryUnsupported:
            self = .privateContactRecoveryUnsupported(detail, payment: payment)
        case .errorPrivateContactStoreNotRead:
            self = .privateContactStoreNotRead(detail, payment: payment)
        case .errorSdkPinnedBelowProtocolVersion:
            self = .sdkPinnedBelowProtocolVersion(detail, payment: payment)
        case .errorPublicContactRequestUnconfirmed:
            self = .publicContactRequestUnconfirmed(detail, payment: payment)
        case .errorShieldedPlanChanged:
            self = .shieldedPlanChanged(detail, payment: payment)
        case .errorShieldedSpendTooManyNotes:
            self = .shieldedSpendTooManyNotes(detail, payment: payment)
        case .errorShieldedWithdrawalAmountOutOfRange:
            self = .shieldedWithdrawalAmountOutOfRange(detail, payment: payment)
        case .errorNetworkProtocolVersionUnsupported:
            self = .networkProtocolVersionUnsupported(detail, payment: payment)
        case .errorIdentityLookupFailed:
            self = .identityLookupFailed(detail, payment: payment)
        case .errorBalanceHistoryInconsistentHeights:
            self = .balanceHistoryInconsistentHeights(detail, payment: payment)
        case .errorShieldedTipPending:
            self = .shieldedTipPending(detail, payment: payment)
        case .errorShieldedTransferUnresolved:
            self = .shieldedTransferUnresolved(detail, payment: payment)
        case .errorShieldedTipRecipientMismatch:
            self = .shieldedTipRecipientMismatch(detail, payment: payment)
        case .errorShieldedTipNameNotFound:
            self = .shieldedTipNameNotFound(detail, payment: payment)
        case .errorShieldedTipNoShieldedAddress:
            self = .shieldedTipNoShieldedAddress(detail, payment: payment)
        case .errorShieldedTipRecipientChanged:
            self = .shieldedTipRecipientChanged(detail, payment: payment)
        case .errorShieldedBalanceBusy:
            self = .shieldedBalanceBusy(detail, payment: payment)
        case .errorWalletAlreadyExists: self = .walletAlreadyExists(detail, payment: payment)
        case .errorShieldedBroadcastFailed: self = .shieldedBroadcastFailed(detail, payment: payment)
        case .errorShieldedBroadcastUnconfirmed: self = .shieldedBroadcastUnconfirmed(detail, payment: payment)
        case .errorShieldedIdentityCreateInputsConsumed:
            self = .shieldedIdentityCreateInputsConsumed(detail, payment: payment)
        case .errorShieldedSpendUnconfirmed:
            self = .shieldedSpendUnconfirmed(detail, consensus: consensus, payment: payment)
        case .errorShieldedNoRecordedAnchor: self = .shieldedNoRecordedAnchor(detail, payment: payment)
        case .errorShieldedMerkleWitnessUnavailable:
            self = .shieldedMerkleWitnessUnavailable(detail, payment: payment)
        case .errorWithdrawalAmountOutOfRange:
            self = .withdrawalAmountOutOfRange(detail, payment: payment)
        case .errorAssetLockRecipientUnknown: self = .assetLockRecipientUnknown(detail, payment: payment)
        case .errorAssetLockConsumptionUnknown: self = .assetLockConsumptionUnknown(detail, payment: payment)
        case .errorAssetLockAbandonedBeforeSend: self = .assetLockAbandonedBeforeSend(detail, payment: payment)
        case .errorShieldedInsufficientBalance: self = .shieldedInsufficientBalance(detail, payment: payment)
        case .errorTransactionBroadcastUnconfirmed:
            self = .transactionBroadcastUnconfirmed(detail, payment: payment)
        case .errorMasternodeWithdrawalUnconfirmed:
            self = .masternodeWithdrawalUnconfirmed(detail, payment: payment)
        case .errorMasternodeListUnavailable:
            self = .masternodeListUnavailable(detail, payment: payment)
        case .errorTransactionBroadcastRejected:
            self = .transactionBroadcastRejected(detail, payment: payment)
        case .errorAddressNonceMismatch:
            self = .addressNonceMismatch(detail, payment: payment)
        case .errorShutdownIncomplete:
            self = .shutdownIncomplete(detail, payment: payment)
        case .errorSpvProcessRestartRequired:
            self = .spvProcessRestartRequired(detail, payment: payment)
        case .errorSigningKeyUnavailable:
            self = .signingKeyUnavailable(detail, payment: payment)
        case .errorStaleReservationToken:
            self = .staleReservationToken(detail, payment: payment)
        case .errorReservationTokenConsumed:
            self = .reservationTokenConsumed(detail, payment: payment)
        case .errorReservationWalletMismatch:
            self = .reservationWalletMismatch(detail, payment: payment)
        case .errorDocumentNotForSale:
            self = .notForSale(detail, payment: payment)
        // Codes 38/39/40 carry a stable JSON detail object instead of a
        // human message (see `PlatformWalletFFIResultCode` in
        // packages/rs-platform-wallet-ffi/src/error.rs). Decode it into the
        // typed case; if the payload is ever absent or reshaped, degrade to
        // `.unknown(detail)` rather than trapping — a malformed message must
        // not crash the host on an error path.
        case .errorDocumentPriceChanged:
            if let d = TradeErrorDetail.priceChanged(detail) {
                self = .priceChanged(
                    documentId: d.documentId,
                    expected: d.expected,
                    actual: d.actual,
                    payment: payment
                )
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorInsufficientIdentityCredits:
            if let d = TradeErrorDetail.insufficientCredits(detail) {
                self = .insufficientIdentityCredits(
                    identityId: d.identityId,
                    required: d.required,
                    available: d.available,
                    payment: payment
                )
            } else {
                self = .unknown(detail, payment: payment)
            }
        case .errorContestedNameNotTradable:
            if let d = TradeErrorDetail.contestedName(detail) {
                self = .contestedNameNotTradable(label: d.label, endsAtMs: d.endsAtMs, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        // Both double-spend codes carry the typed `Display` rendering, not a
        // JSON detail object: it already names the asset-lock outpoint, the
        // conflicting input, the confirmed spender's txid and that spender's
        // finality, and reads as a sentence, so they pass through like the
        // other prose-message codes. Which verdict was reached is the CODE's
        // meaning, not the string's — hosts must branch on the case, not on
        // text matching. In practice only 48 arrives; 47 is reserved and has
        // no emitter, and is mapped here so it stays typed if that changes.
        case .errorAssetLockInputConflict:
            self = .assetLockInputConflict(detail, payment: payment)
        case .errorAssetLockInputContested:
            self = .assetLockInputContested(detail, payment: payment)
        // The persister codes carry the wallet's typed `Display` as the
        // message. Which operation failed and whether a retry can help is
        // the CODE's meaning, not the string's — branch on the case, never
        // on the text, and log the string rather than displaying it
        // (`errorDescription` holds the user-facing wording).
        case .errorPersisterLoadTransient:
            self = .persisterLoadTransient(detail, payment: payment)
        case .errorPersisterLoadFatal:
            self = .persisterLoadFatal(detail, payment: payment)
        case .errorPersisterStoreTransient:
            self = .persisterStoreTransient(detail, payment: payment)
        case .errorPersisterStoreFatal:
            self = .persisterStoreFatal(detail, payment: payment)
        case .errorPersisterStoreConstraint:
            self = .persisterStoreConstraint(detail, payment: payment)
        case .errorPersisterRestore:
            self = .persisterRestore(detail, payment: payment)
        case .errorShieldedIdentityDebitPending:
            self = .shieldedIdentityDebitPending(detail, payment: payment)
        case .errorShieldedRecoveryCorrupted:
            self = .shieldedRecoveryCorrupted(detail, payment: payment)
        case .errorShieldedRecoveryKeysRequired:
            self = .shieldedRecoveryKeysRequired(detail, payment: payment)
        case .notFound:               self = .notFound(detail, payment: payment)
        // The catch-all, which is where a consensus rejection with no
        // dedicated code lands. When Rust stamped its verdict on the result,
        // keep it: a host that has to tell one rejection from another gets
        // the code instead of the rendered sentence.
        case .errorUnknown:
            if let consensus {
                self = .consensusRejection(consensus, detail, payment: payment)
            } else {
                self = .unknown(detail, payment: payment)
            }
        }
    }
}

// MARK: - Marketplace trade-error detail decoding

/// Decoders for the stable JSON detail objects that FFI result codes
/// 38/39/40 put in the result `message`.
///
/// `PlatformWalletFFIResult` carries no per-error value fields, so the
/// wallet layer's typed values (both prices, both credit amounts, the
/// contest end time) can only cross as a documented JSON object. Each
/// decoder returns `nil` on anything that isn't that object, and the
/// caller degrades to `.unknown(message)` — never a trap and never a
/// fabricated zero.
private enum TradeErrorDetail {
    struct PriceChanged: Decodable {
        let documentId: String
        let expected: UInt64
        let actual: UInt64
    }

    struct InsufficientCredits: Decodable {
        let identityId: String
        let required: UInt64
        let available: UInt64
    }

    struct ContestedName: Decodable {
        let label: String
        let endsAtMs: UInt64
    }

    static func priceChanged(_ message: String?) -> PriceChanged? {
        decode(PriceChanged.self, from: message)
    }

    static func insufficientCredits(_ message: String?) -> InsufficientCredits? {
        decode(InsufficientCredits.self, from: message)
    }

    static func contestedName(_ message: String?) -> ContestedName? {
        decode(ContestedName.self, from: message)
    }

    private static func decode<T: Decodable>(_ type: T.Type, from message: String?) -> T? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(type, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 94 puts in the result
/// `message`: `{"feeDuffs":<u64>,"maxFeeDuffs":<u64>}`.
private struct AssetLockFeeDetail: Decodable {
    let feeDuffs: UInt64
    let maxFeeDuffs: UInt64

    static func decode(_ message: String?) -> AssetLockFeeDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(AssetLockFeeDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 100 puts in the result
/// `message`: `{"fundingDuffs":<u64>,"minimumDuffs":<u64>}`.
private struct IdentityFundingDetail: Decodable {
    let fundingDuffs: UInt64
    let minimumDuffs: UInt64

    static func decode(_ message: String?) -> IdentityFundingDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(IdentityFundingDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 109 puts in the result
/// `message`: `{"amountDuffs":<u64>,"requiredDuffs":<u64>}`.
private struct InvitationVoucherDetail: Decodable {
    let amountDuffs: UInt64
    let requiredDuffs: UInt64

    static func decode(_ message: String?) -> InvitationVoucherDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(InvitationVoucherDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result codes 101/102 put in the result
/// `message`: `{"operationId":"<32 hex digits>"}`, the 16-byte id of the
/// earlier pending operation.
private enum PendingOperationDetail {
    struct Detail: Decodable {
        let operationId: String
    }

    static func decode(_ message: String?) -> Data? {
        guard let data = message?.data(using: .utf8),
              let detail = try? JSONDecoder().decode(Detail.self, from: data) else { return nil }
        let hex = Array(detail.operationId.utf8)
        guard hex.count == 32 else { return nil }
        var bytes = Data(capacity: 16)
        for index in stride(from: 0, to: hex.count, by: 2) {
            guard let byte = UInt8(String(decoding: hex[index..<index + 2], as: UTF8.self), radix: 16)
            else { return nil }
            bytes.append(byte)
        }
        return bytes
    }
}

/// Decoder for the JSON detail FFI result code 105 puts in the result
/// `message`: `{"keyIds":[<u32>,...],"networkVersion":<u32>}`.
private struct NewIdentityClassicalDashPayKeysDetail: Decodable {
    let keyIds: [UInt32]
    let networkVersion: UInt32

    static func decode(_ message: String?) -> NewIdentityClassicalDashPayKeysDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(NewIdentityClassicalDashPayKeysDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 106 puts in the result
/// `message`: `{"identityId":"<base58>","keyIds":[<u32>,...]}`.
private struct IdentityUpdateKeysAlreadyHeldDetail: Decodable {
    let identityId: String
    let keyIds: [UInt32]

    static func decode(_ message: String?) -> IdentityUpdateKeysAlreadyHeldDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(IdentityUpdateKeysAlreadyHeldDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 114 puts in the result
/// `message`:
/// `{"outPoint":"<txid>:<vout>","recordedIdentityIndex":<u32>,"requestedIdentityIndex":<u32>}`.
private struct AssetLockRegistrationSlotMismatchDetail: Decodable {
    let outPoint: String
    let recordedIdentityIndex: UInt32
    let requestedIdentityIndex: UInt32

    static func decode(_ message: String?) -> AssetLockRegistrationSlotMismatchDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(AssetLockRegistrationSlotMismatchDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 115 puts in the result
/// `message`: `{"outPoint":"<txid>:<vout>","identityIndex":<u32>,"keyIds":[<u32>,...]}`.
private struct IdentityKeysNotDerivedAtSlotDetail: Decodable {
    let outPoint: String
    let identityIndex: UInt32
    let keyIds: [UInt32]

    static func decode(_ message: String?) -> IdentityKeysNotDerivedAtSlotDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(IdentityKeysNotDerivedAtSlotDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 132 puts in the result
/// `message`: `{"outPoints":["<txid>:<vout>",...]}`.
private struct UnfinishedAssetLocksDetail: Decodable {
    let outPoints: [String]

    static func decode(_ message: String?) -> UnfinishedAssetLocksDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(UnfinishedAssetLocksDetail.self, from: data)
    }
}

/// Decoder for the JSON detail FFI result code 116 puts in the result
/// `message`: `{"feeCredits":<u64>,"maxFeeCredits":<u64>}`.
private struct AddressFeeDetail: Decodable {
    let feeCredits: UInt64
    let maxFeeCredits: UInt64

    static func decode(_ message: String?) -> AddressFeeDetail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(AddressFeeDetail.self, from: data)
    }
}

// MARK: - Invitation-claim error detail decoding

/// Decoder for the JSON detail FFI result codes 63/64 put in the result
/// `message`: `{"identityId":"<base58>"}`, with `null` when code 63 could not
/// name the identity.
private enum InvitationErrorDetail {
    struct Detail: Decodable {
        let identityId: String?
    }

    static func decode(_ message: String?) -> Detail? {
        guard let data = message?.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(Detail.self, from: data)
    }
}

// MARK: - Convenience extensions

extension PlatformWalletFFIResult {
    /// A result built from the `{ code, message }` pair alone, carrying no
    /// consensus verdict, no payment-delivery class (`None` on success,
    /// `Unknown` otherwise), no held asset lock, no retry and no Platform
    /// refusal marker: the same defaults Rust's own `ok()` / `err()`
    /// constructors fill in.
    ///
    /// Swift-side call sites that fabricate a result (the manager's
    /// null-pointer guard, the native call doubles in the tests) describe a
    /// failure this side invented, which by definition is not a Platform
    /// rejection, so they say only what they mean.
    init(code: PlatformWalletFFIResultCode, message: UnsafeMutablePointer<CChar>?) {
        self.init(
            code: code,
            message: message,
            consensus_code: 0,
            consensus_kind: PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_NONE,
            payment_delivery: code == PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS
                ? PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NONE
                : PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN,
            held_asset_lock: OutPointFFI(),
            retryable: false,
            platform_refusal: false,
            consensus_detail: nil
        )
    }

    @inline(__always)
    func check() throws {
        try PlatformWalletResult(self).throwIfError()
    }

    @inline(__always)
    func discard() {
        _ = PlatformWalletResult(self)
    }
}
