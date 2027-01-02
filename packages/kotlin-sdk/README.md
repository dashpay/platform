# Dash Kotlin SDK (Android)

Android SDK and example app for Dash Platform — the Kotlin counterpart of
[`packages/swift-sdk`](../swift-sdk). It combines:

- **Core SDK** (SPV wallet): key derivation, accounts, UTXOs, SPV sync
- **Platform SDK**: identities, DPNS names, data contracts, documents,
  tokens, DashPay
- **KotlinExampleApp**: a Jetpack Compose app demonstrating the full surface,
  a one-for-one port of SwiftExampleApp

## Layout

```
kotlin-sdk/
├── sdk/                 # Android library (org.dashfoundation.dashsdk)
├── KotlinExampleApp/    # Compose example app (org.dashfoundation.example)
├── build_android.sh     # builds libdash_sdk_jni.so via cargo-ndk
└── gradle…              # Gradle 8.14 / AGP 8.9 / Kotlin 2.1
```

The native layer is [`packages/rs-unified-sdk-jni`](../rs-unified-sdk-jni), a Rust JNI shim
over `rs-sdk-ffi` and `platform-wallet-ffi`. There is no C
glue and no generated headers on Android — the shim calls the FFI crates as
ordinary Rust dependencies and exposes JNI symbols directly.

## Atomic batches

Use `org.dashfoundation.dashsdk.batch` to submit document and token items
together on a network that allows multiple items. The example app opens
**Batch Transactions** from **Tokens** for a wallet identity.

```kotlin
val items = BatchBuilder()
    .add(BatchItem.DocumentCreate(contractId, "note", properties))
    .add(BatchItem.TokenTransfer(tokenContractId, 0u, amount, recipientId))
    .build()
when (val outcome = manager.executeBatch(walletId, identityId, items)) {
    is BatchOutcome.Available -> show(outcome.result)
    WalletWriteEvidenceResult.NotWritten -> showSentWithoutResult("no outcome came back")
    is WalletWriteEvidenceResult.Unreadable -> showSentWithoutResult(outcome.reason)
}
```

Identifiers inside items are base58 strings. The wallet chooses one signing
key for the entire batch.

The signer needs a credit reserve even for sponsored items. Rust checks a
floor locally and the node may require more at admission. A successful batch
can leave the reserve untouched when a sponsor covers every item and the
batch overhead, no item moves signer credits and there is no fee increase.
An app can fund the reserve once at registration or by transferring credits.
A local floor check or an unindexed admission check reports a shortfall as
`BatchError.InsufficientBalance`. If CheckTx identifies the first item whose
running reserve exceeds the balance, it returns `BatchError.Refused`.
Its `refusal.hints` carries the consensus error code and message, `itemIndex`,
`required` and `found`. The SDK never splits the batch.

A returned `BatchOutcome` means that the batch was sent and nothing refused it.
`NotWritten` and `Unreadable` are the reasons a wallet write gives for missing
evidence: the outcome could not be read, which only a fault in this SDK or in
Rust causes. They do not say whether the batch executed. Never sign its items
again, and read `listPendingBatches` for whether the wallet still holds it.

Read `result.items` in signing order and `result.batchEntries` as the final
snapshot at `result.metadata.height`. Only the separate receipt proves
execution (code zero) or a paid refusal (nonzero). A missing receipt leaves
execution unproved. The refusal's index and explanation are unverified node hints.
`result.stateBeforeBlock` is what the same keys held at the block before
(`StateBeforeBlockVerification.Verified`, from protocol version 16), or
`NotInResponse` when the node did not prove it, which is an ordinary result.

**Do not re-sign the batch or any of its items while its outcome is unknown.**
For a `BatchException`, `mayStillExecute` decides, also when the intent is null.
Rust gives that answer; the SDK passes it on. Do not read `underlying.delivery` for it: a batch that reached a node stays
`PaymentDelivery.MAYBE_SENT`, also after a block refused it and charged for it.
`false` means that no attempt can be included any more, not that nothing
executed: inspect `error.intent?.state`, since a `FailedAfterSigning` error can
carry an already included attempt. If any failure other than `BatchException`
occurs during or after submission, the batch may already have been signed and
sent.

The wallet keeps its signed batches in the shielded store of its manager:
`manager.configureShielded(dbPath)`, once per manager in every process, gives
the store to every wallet of the manager, with no `bindShielded`. Before it
the batch calls fail with native code 110 (`PendingBatchStoreUnavailable`).
After that call and loading the wallet, call
`manager.listPendingBatches(walletId, identityId)` to inspect unresolved
records, oldest first. The example app lists them on **Batch Transactions**.
Once submission has returned, **Resolve** checks the selected record by proof
without signing or sending anything.

```kotlin
val updated = manager.resolvePendingBatch(walletId, identityId, selected.intentId)
```

Pass the hex `intentId` from the list. `Included` carries a verified receipt.
`FirstNonceConsumed` means the batch's first nonce on at least one of its
contracts is used, so no attempt can still land, but does not establish which
transition consumed it. `Unresolved` keeps the reservation.
On failure inspect `BatchException.mayStillExecute` and `underlying`. An
unreadable report, a missing recovery record or a failed recovery beside a
settled record cannot rule out execution.

## Reading Core transaction history

In a store shared by several wallets, one transaction can be outgoing for one
wallet and incoming for another. Read amounts, directions and fees through
`WalletTransaction`, which takes the wallet id. The shared values on
`TransactionEntity` are internal.

```kotlin
database.transactionDao().observeWalletTransactions(walletId).collect { history ->
    for (entry in history) {
        println("${entry.record.context} ${entry.direction} ${entry.netAmount} ${entry.fee}")
    }
}
```

`observeWalletTransaction(walletId, txid)` reads one transaction and
`getWalletTransactions(walletId, txids)` a list of any length; both leave out a
transaction the wallet has no part in.

`netAmount` and `direction` are null while Rust has not worked out this
wallet's side: after an upgrade from a store without per-wallet accounting,
until the next `loadPersistedWallets()`, or while a funding transaction is
missing. Keep the transaction visible and show null as unavailable. A known
zero is `0`. `fee` is also null for a payment the wallet received or did not
fund alone.

## Event subscriptions

`Sdk.subscribeToEvents(filters, fromBlockHeight, config)` subscribes to
committed state transitions that match any of up to 16 filters (protocol
version 16). The Rust SDK decides the filter rules, the sources, reconnects,
proofs and checkpoints; the Kotlin SDK carries them across. The example app
opens **Live Events** from the Platform Queries list.

```kotlin
val subscription = sdk.subscribeToEvents(
    filters = listOf(SubscriptionFilter.Documents(contractId, documentTypeName = "note")),
    fromBlockHeight = savedResumeHeight, // null for a live start
)
subscription.events.collect { event ->
    when (event) {
        is SubscriptionEvent.StateTransition -> handle(event.parse())
        is SubscriptionEvent.Checkpoint -> save(subscription.resumeHeight.value)
        SubscriptionEvent.Interrupted -> pollInstead()
        SubscriptionEvent.Resumed -> stopPolling()
    }
}
```

- `events` is cold and collected once. It pulls one event from Rust per
  emission, so a slow collector slows the read. Opening and each read block a
  thread of the subscription's own, never a shared dispatcher's.
- `subscription.cancel()` (or `close()`) makes a blocked read return and the
  flow complete normally. Cancelling the collecting coroutine cancels the read
  too. The native handle is destroyed as the collection ends.
- An SDK error ends the flow with that `DashSdkError`, its code kept in
  `nativeResultCode`; the network refusing the request before protocol version
  16 is one. Errors are terminal: subscribe again from the resume height.
- `resumeHeight` is the height to subscribe from next time (the highest
  checkpoint + 1). It is read after every event and once more as the
  collection ends, after a cancel or an error too. Save it to continue after a
  restart.
- Delivery is at least once, a failed transition is never delivered, and
  `matchedFilters` is the node's word, not proved.

The wallet manager's own subscription, the state transition watch, wakes the
platform address and DashPay sync loops on a match.
`manager.setStreamPlatformAddresses(true)` adds the wallets' platform
addresses to it (off on every new manager). That tells the nodes streamed from
which addresses belong together, so the example app keeps it as an opt-in
preference on the Sync tab and applies it to each manager it builds.
`isStateTransitionWatchRunning()` and `isStateTransitionWatchStreaming()`
report the watch.

## The evidence of a write

These writes have a twin ending in `WithWaitResult`, with the same parameters.
Besides what the plain call returns, it returns what Rust verified about the
wait: the proof's guarantee, the owner's balance, the block, the receipt and,
from protocol version 16, the state before the block.

- The vote writes of `Sdk` (`decisionProposals`, `multipleChoiceProposals`,
  `emergencySwitches`, `VoteCasting`): the twin returns a `WaitEvidenceResult`,
  as the plain call returns nothing: `WaitEvidenceResult.Available` with the
  `WaitEvidence`, or why there is none, with the wallet writes' own two reasons
  (`WalletWriteEvidenceResult.NotWritten`, `WalletWriteEvidenceResult.Unreadable`).
  `evidenceOrThrow()` turns a missing or unreadable evidence into a failure of
  the class these twins threw before (Rust's handback failure: possibly sent,
  not retryable), for a caller that keeps that behaviour. For unreadable
  evidence its message carries the reason, with the exception's class, and its
  suppressed cause is not the original parse exception.
- The wallet's identity credit writes on `manager.identityCredits` and
  `manager.identityRegistration`: `transfer`, `transferToDestinations`,
  `withdraw`, `topUpIdentityFromAddresses`, `topUpIdentityFromAccountAddresses`,
  `topUpFromCore`, `resumeTopUpWithExistingAssetLock`, `reclaimInvitationAsTopUp`,
  `resumeTopUpToRecordedRecipient`, `registerWithWalletFunding`,
  `resumeWithExistingAssetLock`, `reclaimInvitationAsNewIdentity` and
  `registerFromAccountAddresses`. The twin returns `WalletWriteResult` (the value
  and its `evidence`), or the `WalletWriteEvidenceResult` alone for
  `transferWithWaitResult` and `withdrawWithWaitResult`, whose plain calls
  return nothing. `transferToAddresses`, the deprecated `topUpFromAddresses`,
  `topUpExternalIdentityFromCore`, `registerFromAddresses` and
  `registerFromAddressesAuto` have no twin yet.
- The wallet's token writes on `wallet.tokens` (`mint`, `burn`, `transfer`,
  `freeze`, `unfreeze`, `destroyFrozenFunds`, `pause`, `resume`, `setPrice`,
  `setPriceTiers`, `purchase`, `claim` and both forms of `updateConfig`), its
  document writes on `manager.documentTransactions` (`create`, `replace`,
  `delete`, `transfer`, `setPrice`, `purchase`, `eraseAndObserve`), its data
  contract writes on `wallet.dataContracts` (`create`, `update`) and
  `wallet.claimContractFees`. The twin returns `WalletWriteResult`, or the
  `WalletWriteEvidenceResult` alone for the token writes whose plain calls
  return nothing (all but `mint`, `burn`, `transfer` and `updateConfig`).
  `deleteByValues` and the app transition's `submit` have no twin yet.
- The wallet's identity key updates on `manager.identityUpdates` (`update`,
  `updateKeyLimitsAsReviewed`), its DPNS writes (`registerDpnsName` on
  `manager.identityRegistration`; `setPrice`, `delist`, `transfer`, `purchase`
  and `giveUpName` on `manager.dpnsMarketplace`), its proposal writes on
  `manager.decisionProposals` (`create`, `edit`) and
  `manager.multipleChoiceProposals` (`create`, `edit`, `enterChoice`), the
  contract moderation writes on the wallet (`moderateContractUser`,
  `deleteContractDocument`, `restoreContractDocument`,
  `changeContractDocumentFields`, `proposeSettledContractDocumentDeletion`,
  `approveContractTeamAction`), the fee share writes on the wallet
  (`transferFeeShares`, `offerFeeShares`, `withdrawFeeShareOffer`,
  `purchaseFeeShares`) and the manager's masternode writes
  (`castMasternodeContestedResourceVote`, `masternodeWithdraw`,
  `trackedMasternodeWithdraw`). The twin returns `WalletWriteResult`, or the
  `WalletWriteEvidenceResult` alone for the two key updates, whose plain calls
  return nothing. `updateKeyLimits`, the direct key limits update, has no twin
  yet.
- The wallet's Platform address writes: `fundFromAssetLockToDestinations`,
  `resumeFundFromAssetLockToDestinations`,
  `resumeFundFromAssetLockToRecordedRecipients` and `withdrawWithP2pqkh` with a
  fee limit (`withdrawWithP2pqkhWithWaitResult`) return `WalletWriteResult`
  with the updated balances; `refundUnpayableExternalFunding`, which returns
  nothing, returns the `WalletWriteEvidenceResult` alone. A refund called again
  after it executed and its record could not be stored sends nothing, and its
  evidence has no steps. The other address writes (the transfers, the other
  withdrawals and the fundings to fixed P2PKH rows or to someone else's
  address) have no twin yet.
- The manager's shielded spends and shields: `shieldedTransfer` (with and
  without a plan), `shieldedUnshield`, `shieldedWithdraw`,
  `shieldedIdentityTopUpFromPool` and `sendShieldedTip` (without a plan), and
  `shieldedShieldWithP2pqkh` within a fee limit
  (`shieldedShieldWithP2pqkhWithWaitResult`, whose limit is required) return
  the `WalletWriteEvidenceResult` alone, as their plain calls return nothing;
  `shieldedShieldFromIdentityWithWaitResult` and
  `shieldedIdentityCreateFromPoolWithWaitResult` return `WalletWriteResult`
  with the balance and the new identity's id. The plan forms of the unshield,
  the withdrawal, the top-up and the tip, `shieldedShield`,
  `shieldedShieldToRecipient`, `shieldedShieldFromIdentityToRecipient` and the
  shield from P2PQKH addresses without a fee limit have no twin yet.
- The writes of a token's shielded pool: `shieldedTokenPurchaseFromPool`,
  `shieldedTokenTransfer` and `shieldedTokenUnshield` (paid from the credit
  pool), and `shieldedTokenTransferFromIdentity`,
  `shieldedTokenUnshieldFromIdentity`, `shieldedTokenBurnFromPoolFromIdentity`,
  `shieldedTokenPurchaseToPoolFromIdentity` and
  `shieldedTokenMintToPoolFromIdentity` (signed and paid by an identity) return
  the `WalletWriteEvidenceResult` alone; `shieldedTokenShieldFromIdentityWithWaitResult`
  returns `WalletWriteResult` with the identity's token balance.
- The shielded writes that hold an asset lock: `shieldedFundFromAssetLock`,
  `shieldedResumeFundFromAssetLock` and `seedShieldedPoolNotes` return the
  `WalletWriteEvidenceResult` alone. `shieldedFundFromWalletDrainWithWaitResult`
  returns a `WalletDrainWithEvidence`: the outcome exactly as the plain call
  returns it, and the evidence only when that outcome has no error (null
  otherwise). The drain does not throw, it reports a failure in its outcome, and
  the wallet writes evidence only for a drain that succeeded, so it is the one
  twin that returns no `WalletWriteResult`. `shieldedFundFromCoinJoinDrain` has
  no twin yet.
- The DashPay writes that publish a document or claim an invitation:
  `sendContactRequest`, `sendContactRequestFromQr`, `acceptContactRequest`,
  `acceptIncomingRequest`, `setContactInfo` and `createOrUpdateProfile` on
  `wallet.dashpay`, and `claimInvitation` on `manager.identityRegistration`,
  return `WalletWriteResult` with what the plain call returns: the request, the
  contact (null from `acceptIncomingRequestWithWaitResult` where the plain call
  gives null), the contact info outcome, the profile or the new identity's id.
  The reason a request or a reply carries no shielded address comes back as the
  plain call gives it.
- The DashPay writes paid from the shielded pool, on the manager:
  `sendPrivateContactRequest`, `acceptPrivateContactRequest`,
  `sendKeyExchangeContactRequest`, `sendKeyExchangeContactRequestFromCode`,
  `acceptContactRequestThroughKeyExchange` and `createPrivateDocumentEntry`
  return `WalletWriteResult` with what the plain call returns: the request, the
  contact or the created entry. `acceptContactRequestReplyingInKind` has no twin
  yet (SwiftExampleApp does not call the Swift accept in kind), and the Kotlin
  SDK has no call that sends a key exchange alone.

A wallet write's evidence has one step per state transition, in the order they
were sent, each with its `WaitEvidence` or the reason this call has none. An
evidence with no steps is evidence too: this call holds no result of a wait (an
erase that submitted nothing). It never means by itself that nothing was sent,
and the write's value, not its evidence, decides whether to try again. Some
values say that this call sent nothing: a seed of the shielded pool that found
the pool at its target and a contact info write whose outcome is
`DEFERRED_UNTIL_TWO_CONTACTS` or `SKIPPED_WATCH_ONLY` (the edit is stored and
not published), whose evidence has no steps, and a contact request whose outcome
is `ALREADY_SENT`, whose evidence is described below.

Look a step up by its name (`WalletWriteEvidence.waitEvidenceFor`, which returns
the first step of that name), never by its position. A DPNS registration is made of up to three steps: `dpns_expiring_preorder_delete`,
only when a pending preorder about to expire was deleted first, then
`dpns_preorder` and `dpns_domain`. Its preorder step is absent with
`EarlierResultAdopted` when a preorder an earlier registration left was revealed
again: this call sent no preorder. That is the only absent reason these writes
give today; every other step of the key update, DPNS, proposal, moderation,
masternode and fee share writes holds what its wait established. The DPNS
marketplace and the proposal writes are document writes and name their steps as
those do, the six moderation writes all name `contract_user_moderation`, and a
masternode withdrawal names `identity_credit_withdrawal`. A Platform address
funding, its resume and a refund name `address_funding_from_asset_lock`, and
give no absent reason either; an address withdrawal names
`address_credit_withdrawal` and can give `ProvedByLaterRead` (below). Each
shielded write is one step: `shield`, `shield_from_identity`,
`shielded_transfer` (a tip too), `unshield`, `shielded_withdrawal`,
`identity_top_up_from_shielded_pool` or `identity_create_from_shielded_pool`.
The identity create's step is absent with `EffectProvedByLaterRead` when its
wait returned nothing and proved reads then found an identity at the id it
derives holding every submitted key. Those reads show that such an identity
exists, not which transition created it: another device with the same seed
spending the same notes for the same keys makes the same identity.

Two reasons say that this call sent the transition and its wait returned no
verified result, and differ in what the later read shows. With
`ProvedByLaterRead` a proved block made afterwards holds exactly the bytes this
call sent, with result code 0: it executed, and no other transition can be
meant. With `EffectProvedByLaterRead` proved reads show the state the
transition writes, and cannot tell this call's transition from another that
writes the same state (another device with the same seed, or an earlier
attempt). A write picks between them by how its success was proved. The forms
that can return either one, and whether each can also return
`EarlierResultAdopted` (an earlier attempt had done the write, so this call sent
nothing):

| Form | Later-read reasons | What the effect read shows | Also `EarlierResultAdopted` |
|---|---|---|---|
| `IdentityCredits.transferWithWaitResult` | `ProvedByLaterRead` only | | no |
| `IdentityCredits.transferToDestinationsWithWaitResult` (to Platform addresses) | `ProvedByLaterRead` only | | no |
| `withdrawWithP2pqkhWithWaitResult` (Platform addresses) | `ProvedByLaterRead` only | | no |
| `IdentityCredits.withdrawWithWaitResult` | both | the nonce used and the withdrawal document stored | no |
| `shieldedShieldFromIdentityWithWaitResult` | both | the nonce used and the bundle's nullifiers spent | no |
| `shieldedShieldWithP2pqkhWithWaitResult` | both | the nonces used and every nullifier of the bundle spent | no |
| `registerWithWalletFundingWithWaitResult` (a new lock) | both | an identity at the lock's id holding a key this call signed | no |
| `resumeWithExistingAssetLockWithWaitResult`, `reclaimInvitationAsNewIdentityWithWaitResult` | both | an identity at the lock's id holding a key this call signed | yes |
| `shieldedIdentityCreateFromPoolWithWaitResult` | `EffectProvedByLaterRead` only | an identity at the derived id holding every submitted key | no |
| `shieldedFundFromWalletDrainWithWaitResult`, and `shieldedResumeFundFromAssetLockWithWaitResult` for a drain's lock | `EffectProvedByLaterRead` only | the lock consumed | yes |
| `claimInvitationWithWaitResult` | `EffectProvedByLaterRead` only | an identity at the invitation's id with the submitted keys | yes |

No other form returns a later-read reason. A reason this version does not know
reads as `AbsentWait.Other`, with its tag and object kept; since a later version
can add a named reason, match `AbsentWait` with an `else` branch.

A write of a token's shielded pool is one step, named for its transition:
`token_purchase_from_shielded_pool`, `token_shielded_transfer_with_shielded_fee`
and `token_unshield_with_shielded_fee` (paid from the credit pool), or
`token_shield`, `token_direct_purchase_to_pool`, `token_mint_to_pool`,
`token_shielded_transfer`, `token_unshield` and `token_burn_from_pool` (paid by
an identity). Its step carries the wait as it came. The proof in that wait shows
the state the transition affects, which alone does not prove that this
transition executed; a verified receipt of its success, when the node sent one,
does (`WaitEvidence.executionProved` says which). The wallet keeps the write
pending until a shielded sync confirms it either way. So a returned result of
these writes means the write was submitted and its wait came back, not that it
executed.

A funding of the shielded pool from an asset lock, its resume and a wallet drain
are one `shield_from_asset_lock` step. A seed of the pool sends one transition
per batch, so its evidence has one `shield_from_asset_lock` step per batch, in
the order the batches were sent: read the whole list, since `waitEvidenceFor`
finds the first batch only. A seed that found the pool at its target sends
nothing and its evidence has no steps; a seed that fails throws its error and
hands out no evidence, also when earlier batches succeeded. A drain, or a
resume of a drain's lock, can complete with no wait of this call:
`EarlierResultAdopted` when, before anything was priced, proved or sent,
Platform proved the drain's lock consumed by an earlier attempt (this call sent
nothing), and `EffectProvedByLaterRead` when this call submitted the transition,
a node refused it as spending a lock that is already consumed, and a proved read
made afterwards showed the lock consumed. That read proves the lock is consumed;
it does not say which submission consumed it, this call's or an earlier
attempt's.

A DashPay contact request, sent by id or from a contact code, is one
`dashpay_contact_request` step, and so is the reply an accept sends. A request
this call sent (`ContactRequestOutcome.SENT`) holds its wait. With
`ALREADY_SENT` this call sent nothing: the step is absent with
`EarlierResultAdopted` where a proved read of this call returned the very
request handed back (the same sender, recipient, account reference and kind),
and the evidence has no steps where the wallet only tracked that request as sent
already. A send that read one request and is handed a newer one the wallet
tracked meanwhile returns the newer one with no step. An accept reads the same
way: a reply it sent holds its wait, a reply a proved read of this call found is
`EarlierResultAdopted`, and an accept whose reply the wallet tracked already has
no steps. Those empty steps say that this call holds no result of a wait, never
that nothing was sent, and not that any call waited for the request. A contact
info write that publishes is one `dashpay_contact_info_create` step (the contact
had no document yet) or `dashpay_contact_info_replace` step. A profile write is
one `dashpay_profile_create` or `dashpay_profile_replace` step, and its steps are
never empty.

An invitation claim is one `identity_create` step. It holds the wait where a
submission of this call created the identity. Where the wallet adopted a claim
that had landed already (Platform refused this one because the voucher is spent,
and a proved read found, at the invitation's id, an identity with exactly the
keys submitted), the step is absent: `EarlierResultAdopted` where this call's one
submission was refused outright, `EffectProvedByLaterRead` where the refusal
came after a submission of this call whose result is not known. Either read
shows that such an identity exists, not which transition created it, so in the
second case it may still be an earlier call's.

A DashPay write paid from the shielded pool is one state transition, a private
document create that appends what the write sends: `dashpay_private_contact_request`
for a private contact request or a private reply,
`dashpay_key_exchange_contact_request` for a request through a key exchange or
its accept (with the key exchange where the request starts one: one step, not
two), and `private_document_create` for a private document entry. A step that
holds a wait is a payment this call made. A private send or reply this call did
not pay for reads as a public send does: where a proved read of this call
returned the very request handed back, a public one (the same sender, recipient,
account reference and kind), the step is `dashpay_contact_request` with
`EarlierResultAdopted`; where the wallet only tracked the request as sent, the
evidence has no steps. An accept through a key exchange that adopts a request
sent before reads the same way, and a request through a key exchange the wallet
had sent has no steps. Those empty steps say that this call holds no result of a
wait, never that nothing was sent. A private document entry that returns always
paid and waited, so its steps are never empty. None of these writes reports a
later-read reason.

Where this call paid, which its evidence shows as a step under the write's own
name holding a wait, the wait proves the notes the payment spent; that alone
does not prove that its transition executed, and a verified receipt of its
success, when the node sent one, does (`WaitEvidence.executionProved`). So such
a result means the payment was submitted and its wait came back. Some calls
return with nothing paid by this call (above): a private send, a private accept
or an accept through a key exchange that adopted a public request, and any of
the sends and accepts where the wallet tracked the request already. After a
successful wait the wallet marks the payment's notes spent, but they stay
reserved until a later shielded sync settles them in two cases: the confirmed
activity row did not reach the host, or the local spent-state update failed (the
wallet logs it).

```kotlin
val topUp = manager.identityCredits.topUpFromCoreWithWaitResult(
    walletHandle, identityId, amountDuffs = 500_000, accountIndex = 0, manager.mnemonicResolverHandle,
)
println(topUp.value) // the new balance, as the plain call returns it
when (val evidence = topUp.evidence) {
    is WalletWriteEvidenceResult.Available ->
        evidence.evidence.steps.forEach { println("${it.step.name} ${it.wait}") }
    WalletWriteEvidenceResult.NotWritten -> println("succeeded, no evidence handed back")
    is WalletWriteEvidenceResult.Unreadable -> println("succeeded, evidence unreadable: ${evidence.reason}")
}
```

A returned result means the write succeeded, whether or not its evidence could
be read: evidence that is missing or unreadable is never thrown, by a vote or by
a wallet write. The write's value is returned either way, and the evidence
says whether it is there. A thrown error
does not by itself mean that nothing was sent, for a twin as for the plain
call: read the error's payment class (`DashSdkError.delivery`). Run the write
again only when it is `NOT_SENT` and `isRetryable` is true. Under `MAYBE_SENT`
the payment may execute or already has; under `LOCK_HELD` it goes on only by
resuming that asset lock (`heldAssetLock`); no class at all is not proven safe
to retry. A write whose outcome is not known stays a pending operation
(`manager.pendingOperations(walletId)`): resolve it before sending another.
A panic in the native call is such an error too, classed as possibly sent
(`MAYBE_SENT`), in the plain call and the twin alike. For a shielded write it is
`ShieldedSpendUnconfirmed`, which must never be sent again. A spend from the
pool keeps its notes reserved until a shielded sync resolves it. A shield, from
addresses or from an identity, spends no notes: once sent, it is one of the
wallet's pending operations until its outcome is known, and its activity row
stays pending until the shielded scan sees its note. The token pool writes
paid from the credit pool keep their credit notes reserved, and the transfer
and the unshield their token notes too; the transfer, the unshield and the burn
an identity pays for keep their token notes reserved; the shield, the purchase
and the mint into a token's pool spend no notes, and while one is unsettled a
later deposit of that token from that identity is refused with
`ShieldedIdentityDebitPending` and never sent. A write that holds an asset lock
reports a panic as `TransactionBroadcastUnconfirmed` (`MAYBE_SENT`, not
retryable, no lock named): reconcile the lock before sending a replacement, and
under `LOCK_HELD` finish the named lock with `shieldedResumeFundFromAssetLock`,
never by funding again. A wallet drain throws none of these: its outcome
carries the error, and its status and recovery are read by its operation id.
The DashPay sends, the accept, the contact info write and the invitation claim
report a panic as `TransactionBroadcastUnconfirmed` (`MAYBE_SENT`, not
retryable): sync the contact requests, or read the invitation's claim status
(the identity it names is there once a claim went through), before writing
again. For contact info, run a DashPay sync and read the contact before deciding
to save again, and do not take matching details alone as proof that the
document was published: the wallet stores the edit locally before it sends and
keeps it when the send fails, and a sync applies only documents it could fetch
and decrypt. The profile write reports one as
`WalletOperation` (`MAYBE_SENT`, not retryable): sync profiles before writing it
again. The DashPay writes paid from the shielded pool report a panic as
`ShieldedSpendUnconfirmed` (`MAYBE_SENT`, not retryable), the error they give a
payment that may be on chain. Do not start another write for it: not seeing it
after a shielded sync does not prove it failed. The wallet saved the transition
before broadcasting it and may broadcast the same saved bytes again during a
later shielded sync while the spend is still eligible, so the write can still
land later; that is not a second payment. For that error thrown without a panic,
the wallet keeps the payment's notes reserved until a shielded sync settles it.
These writes, and the shielded writes declared in `PlatformWalletManager`
itself (the spends, the shields, the token pool writes paid from the credit pool
and the writes that hold an asset lock), refuse a native library built without
shielded support with `DashSdkError.InvalidState` before anything else runs.

These writes cannot see a coroutine's cancellation while the native call runs,
so one can complete after its caller was cancelled. Each of them, plain call and
twin alike, then still returns its result to the immediate caller; the caller's
coroutine stays cancelled, so record the result before suspending again. The
payments without a twin (such as `sendToAddresses`, `broadcastSigned`,
`createInvitation` and `registerFromAddresses`) do the same.

## Prerequisites

- JDK 17+
- Android SDK with platform 35 + NDK r28+ (`sdkmanager "ndk;28.1.13356709"`)
- Rust (workspace toolchain) + `cargo install cargo-ndk`
- Rust targets: `rustup target add aarch64-linux-android x86_64-linux-android`

## Build

```bash
# 1. Native library → sdk/src/main/jniLibs/{arm64-v8a,x86_64}/
./build_android.sh --verify

# 2. SDK + example app
./gradlew :sdk:assembleDebug :app:assembleDebug

# 3. Tests
./gradlew :sdk:testDebugUnitTest                 # JVM/Robolectric
./gradlew :sdk:connectedDebugAndroidTest         # instrumented (emulator)
```

Supported ABIs: `arm64-v8a` (devices) and `x86_64` (emulator). minSdk 29,
targetSdk 35. The `shielded` (Orchard) feature is enabled by default; build
with `./build_android.sh --no-shielded` for a slim transparent-only library.

## Architecture

See [CLAUDE.md](CLAUDE.md) for the layering rules (persist / load / bridge —
all orchestration lives in the Rust `platform-wallet` crate) and
[../swift-sdk/CLAUDE.md](../swift-sdk/CLAUDE.md) for the reference doctrine.

## Shielded tips

A shielded tip pays a DashPay username at the shielded address its profile
publishes. Rust decides everything; a screen shows what it returns.

1. Parse the typed amount with `manager.parseShieldedTipAmount(text)`, which
   returns credits. Show the parsed amount in the confirmation, not the typed
   text.
2. Call `manager.reviewShieldedTip(walletId, source, username)` with the
   `source` the send will pay from. Show the recipient and the change: `New`
   when this payer confirmed no recipient for the name before, `Unchanged`,
   `Changed(previous)` when the name now pays another identity or address, or
   `MaybePaid(recipient)` when an earlier tip from this payer to the name may
   have been paid and the wallet can no longer tell (its saved transfer is
   gone without its outcome being known): show that the earlier tip may have gone,
   and send again only if the user confirms. A recipient is confirmed once a
   tip to it executed; a tip proven unable to execute leaves the recipient on
   file as it was.
   `unresolved` means an earlier payment to the recipient may still execute, so
   a send would be refused.
3. Send with `manager.sendShieldedTip(walletId, source, username,
   expectedRecipient, amount, memo)`, passing the review's `recipient` back
   unchanged. `source` is `ShieldedTipSource.Identity(id)` to pay from an
   identity's own shielded account, or `ShieldedTipSource.Account(n)` for an
   account by number. Rust resolves the name again and refuses a recipient that
   changed, so the user reviews again.

When the tip starts from a saved contact, pass the contact's identity id as
`contactIdentityId` to the review and the send. Rust refuses with
`ShieldedTipRecipientMismatch` when the contact's name now belongs to another
identity, with nothing sent; the user picks the recipient again. Leave it out
when the user typed the name, and do not compare the ids on the host.

The review and the send refuse a name that does not exist with
`ShieldedTipNameNotFound`, and an identity for which no valid shielded address
is published with `ShieldedTipNoShieldedAddress`. The send refuses a name that
now resolves to another identity or address than the reviewed one with
`ShieldedTipRecipientChanged`, and the user reviews again. None sent anything.

`DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed` means the tip may have
left the wallet and may still execute: never send it again; a shielded sync
resolves it. Read `TransactionBroadcastUnconfirmed` and
`DashSdkError.StateTransitionResultUnconfirmed` the same way.

`ShieldedTipPending` means this call sent nothing, because another tip is being
sent or an earlier payment to the recipient is unresolved. It says nothing
about that earlier payment, which may be this same tip submitted twice and may
pay the recipient. A shielded sync resolves it as executed or as unable to
execute, and the refusal ends either way, so do not send the tip again because
the refusal ended or a new review says `unresolved == false`. Send it again
only once the earlier payment is known to have failed: its shielded activity
entry reads failed, not confirmed. The send returns no id for that entry, and
entries with the same account, recipient, amount and memo can have different
outcomes, so an entry that merely looks like the payment is not that evidence.
When the exact attempt cannot be identified, treat its outcome as unknown and
do not send again.

Any error other than these means the call sent nothing.

To show what an identity can tip from, call
`manager.shieldedIdentityBalance(walletId, identityId)` and show its state
instead of summing notes: `Unverified` until `prepareShieldedIdentityAddress`
proves the identity's account in this session, `Unavailable(account)` while the
account's ledger is not established (not known, which is not zero), and
`Available(account, credits)`. The read is local and is given 100 ms as a
whole. `ShieldedBalanceBusy` means it did not finish in that time (the wallet's
state or its shielded store was held): it is the only error that means keep the last state and read again later. Any other
error is a failure to show.

To show what an identity received there, tips and payments from contacts, call
`manager.receivedShieldedPayments(walletId, identityId)`. Each payment names whom
the address it was paid to was given to (`paidTo`), which is not proof of who
paid, and says whether it can be spent on its own. The result's `movableCredits`
is what a shielded transfer of the whole account would deliver: plan it with
`shieldedPlanSpend` from the balance's `account`, show the plan, and pass it to
`shieldedTransfer` to the wallet's own `shieldedDefaultAddress`. The read is
local and is given the same 100 ms, with the same `ShieldedBalanceBusy`.

### After a shielded transfer of unknown outcome

A shielded transfer that may have been sent (`ShieldedSpendUnconfirmed`) holds
its wallet, and the hold is the wallet's own: it reads it from the record it
saved before sending. Keep no record of it in the app.

- While it is on, the wallet refuses another shielded transfer, whoever it
  pays, the wallet itself included. It also refuses a payment into the
  shielded pool (from Platform addresses, an identity or a Core asset lock)
  that pays the same recipient, unless that is the wallet itself. Both fail
  with `DashSdkError.PlatformWallet.ShieldedTransferUnresolved` (code 133),
  with nothing sent. Only a payment into the pool goes through for an address
  of the wallet itself: a shielded transfer to its own address is refused as
  any other.
- Read it with `manager.shieldedTransferHold(walletId)`: each open transfer
  with its account, history id, recipient, amount, fee and start time, as far
  as the wallet knows them, and `unreadable` when a saved spend does not read
  back. Read it when a screen opens, on resume, after every shielded sync and
  after every send, and before a wallet is deleted.
- It ends by the wallet's proof, by itself: a shielded sync sees the transfer
  executed, or proves that it never can. It does not end by a balance, a
  restart or the wallet's deletion: a wallet added again from its phrase is
  still held, by an open transfer and by a saved spend that does not read
  back alike.
- The user can release it:
  `manager.releaseShieldedTransferHold(walletId, accountIndex, activityId, acknowledgePossibleExecution = true)`,
  and for a saved spend that does not read back
  `manager.releaseUnreadableShieldedTransferHold(walletId, acknowledgePossibleExecution = true)`.
  A release cancels nothing: the transfer may have executed, or may still, so
  a payment made after it can pay twice. Ask the user to sync first, and pass
  `true` only after they were told so.
  The wallet refuses a release while a shielded transfer or a tip from it is
  being sent. The second call releases the records that hold the wallet at
  that moment: one that stops reading back later holds it again.

## Tracked masternodes

A tracked masternode is one the user follows without a wallet that owns it.
Rust finds it, keeps the list and signs; the SDK copies values
(`wallet/PlatformWalletManagerTrackedMasternodes.kt`).

- `manager.locateMasternode(query, searchPlatform)` finds masternodes by
  service address, proTxHash or private key. With `searchPlatform` a node is
  asked about the key's hash, so leave it off unless the user asks for it.
- `manager.trackMasternode(proTxHash, label)`, `untrackMasternode`,
  `setTrackedMasternodeLabel`, `trackedMasternodes()` and
  `refreshTrackedMasternode` manage the list. It is stored per network and is
  still there after a restart when `manager.trackedMasternodesAreDurable`.
- `MasternodeCapabilities.holding(roles)` says what a set of key roles can do.
  Read it instead of deciding from the roles.
- `manager.trackedMasternodeWithdraw(proTxHash, amountCredits, role, key,
  destinationAddress)` withdraws the credits of the masternode's owner
  identity with a key the user supplies, in WIF or as 64 hex characters, and
  returns the new balance. `MasternodeKeyRole.OWNER` pays the registered
  payout address and takes no destination; `OWNER_PAYOUT` takes an optional
  one. Refresh the masternode first: Rust refuses an owner-key withdrawal
  until it knows the owner key hash.

The key is used for the one call and stored nowhere. The SDK zeroes the copy
it hands to native code, and the JNI layer zeroes the one it reads. The wallet
function behind it copies the text once more for the call and does not zero
that copy, and the `String` passed in cannot be zeroed, so drop it once the
call returns. The same holds for a key passed to `locateMasternode`.

- `manager.verifyMasternodeKey(proTxHash, role, key)` checks a key against a
  role of a masternode, locally: `MATCHES`, `DOES_NOT_MATCH`, or
  `UNVERIFIABLE` when the reference for that role is not known, which is not a
  pass. It throws for text that is not a key of the role's kind and for a WIF
  of another network.

`DashSdkError.PlatformWallet.MasternodeWithdrawalUnconfirmed` (code 42) means
the withdrawal may have executed. Do not send it again: check whether the
withdrawal went through first. The balance alone does not prove it, since
other activity on the identity changes it too. Read every error of the withdraw call by its `delivery`, never
by its type or text. `MAYBE_SENT` and no `delivery` at all read the same way
as code 42: no class says nothing about whether the withdrawal was sent. Only
`NOT_SENT` is an ordinary error that can be corrected and sent again. The call
gives that class to text that is not a key or a key of another network, a key
that is not the chosen role's, a role that cannot withdraw and a destination of
another network.

`verifyMasternodeKey` reads the key text without a withdrawal: it is local and
throws for a mistyped key. Do not act on its verdict before a withdrawal. It
reads a loaded wallet's record of the masternode before the tracked one, and
that record can be out of date; the withdraw call checks the key against the
tracked record.

Swift's `trackedMasternodeUpdateService` and the update-registrar calls are
not bridged.

## Identity-funded shield recovery

The wallet records a shield from an identity as a pending operation
(`PendingOperationKind.ShieldFromIdentity`) before it first sends it. Read it with
`manager.pendingOperations(walletId)`: the wallet looks for its outcome by
itself, also after a restart, and until it is known refuses another shield from
the same identity with `DashSdkError.PlatformWallet.PendingOperationInProgress`.

The rest of this section is only about shields that a build of the app from
before the pending operations sent. An unresolved one blocks another shield from
the same identity with
`DashSdkError.PlatformWallet.ShieldedIdentityDebitPending`. Call
`manager.shieldedIdentityDebitRecoveryRecords(walletId)` to inspect active and
archived records; a shield sent now is never among them. Each record is scoped by
that wallet id plus `accountIndex` and `activityId`; unreadable identity, nonce
and amount fields are null. The statuses are `RETRYING`, `PARKED`, and `UNKNOWN`
(explicitly abandoned).

After explaining the risk and obtaining the user's acknowledgement, call
`manager.abandonShieldedIdentityDebit(walletId, accountIndex, activityId, acknowledgePossibleExecution)`
for the selected record. The final argument has no default and must be true.
This stops future automatic retry and permits another debit after durable
archival succeeds. It **does not cancel** an already relayed or in-flight
payment, even if the original nonce is still usable. A new payment could be an
additional debit. The complete signed record remains archived for later scan
confirmation and audit. Its activity outcome is Unknown (raw status 3), never
Failed merely because retry was abandoned.

`ShieldedRecoveryCorrupted` identifies malformed or invalid durable data;
`ShieldedRecoveryKeysRequired` identifies an account/key compatibility problem,
which damaged ciphertext can also cause. Retain these records for diagnosis.
