# SwiftDashSDK

Swift bindings for Dash Core (SPV wallet) and Dash Platform, for iOS 18 and
macOS 15. [SwiftExampleApp](SwiftExampleApp) shows them in use.

The Rust crates decide and this package persists, loads and bridges; the rules
are in [CLAUDE.md](CLAUDE.md). The doc comments are the API reference. Start
with `SDK` for Platform queries, `PlatformWalletManager` for wallets and
`ManagedPlatformWallet` for what one wallet can do.

## Build

Requires macOS with Xcode and Rust.

```bash
rustup target add aarch64-apple-ios-sim     # once
./build_ios.sh --target sim                 # DashSDKFFI.xcframework for the simulator
./build_ios.sh --target sim --profile dev   # faster; local use only, debug assertions abort the app
./build_ios.sh --help                       # every target
```

Rebuild the framework after changing Rust or switching branches. Then open
`SwiftExampleApp/SwiftExampleApp.xcodeproj`, or:

```bash
xcodebuild -project SwiftExampleApp/SwiftExampleApp.xcodeproj \
  -scheme SwiftExampleApp -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' EXCLUDED_ARCHS=x86_64 build
```

## Test

```bash
./run_tests.sh               # package tests and the example app's unit tests
./run_integration_tests.sh   # against a local dashmate network
```

The integration tests need a local network created once with
`yarn dashmate setup local`. They replace the framework with a macOS-only one,
so build the simulator framework again before building the app.

[SwiftExampleApp/TEST_PLAN.md](SwiftExampleApp/TEST_PLAN.md) lists the manual
app tests.

## Core transaction history

In a shared SwiftData store, one transaction can be outgoing for one wallet and
incoming for another, so read amounts, fees and directions through
`WalletTransaction`:

```swift
let history = try WalletTransaction.fetch(for: walletId, in: context)
for entry in history {
    print(entry.record.txidHex, entry.displayDirection, entry.formattedAmount)
}
```

A `nil` amount or fee is not known yet. It is not zero.

## Event subscriptions

From protocol version 16, `SDK.subscribeToEvents` delivers committed state
transitions that match any of up to 16 filters:

```swift
let subscription = try await sdk.subscribeToEvents(
    filters: [.addresses(AddressEventFilter(addresses: ["tdash1..."], role: .recipient))],
    fromBlockHeight: savedResumeHeight  // nil starts live
)
for try await event in subscription {
    switch event {
    case .stateTransition(let transition): handle(transition)
    case .checkpoint: save(try subscription.resumeHeight)
    case .interrupted, .resumed: break
    }
}
```

Delivery is at least once. Save `resumeHeight` and pass it back after a
restart. While interrupted, read what you watch another way.

## The evidence of a write

The writes below have a twin ending in `WithWaitResult`, with the same
parameters. Besides what the plain call returns, it returns what Rust verified
about the wait: the proof's guarantee, the owner's balance, the block, the
receipt and, from protocol version 16, the state before the block.

- The `SDK` writes that wait: the twin returns `TypedWaitResult` (the value and,
  beside it, its one wait's `WaitEvidence` or the reason there is none), or
  that evidence or reason alone when the plain call returns nothing, as for
  the votes and `documentDeleteWithWaitResult`.
- These writes of `ManagedPlatformWallet`: the identity credit writes
  (registration, top-up, credit transfer, withdrawal); the identity update and
  the raise of a key's limits; the document writes (create, replace, delete by
  id or by values, erase, transfer, set price, purchase); the token writes
  (claim, mint, burn, freeze, unfreeze, destroy frozen funds, pause, resume,
  direct purchase, set price or price tiers, transfer, configuration update);
  data contract create and update; the contract fee claim; the fee share
  writes (transfer, offer, withdraw an offer, purchase); a contract's user and
  document moderation; DPNS registration, and a name's sale, delist, transfer,
  purchase and give-up; decision and multiple choice proposals (create, edit,
  enter a choice); submitting an app's signed transition; and the DashPay
  writes that publish a document or claim an invitation (a public contact
  request, also from a contact code, the accept that replies to one, the
  contact info, the profile create and update, and the claim of an
  invitation). Of
  `PlatformWalletManager`: a masternode's vote and its withdrawals, the
  tracked masternodes' included. Of `ManagedPlatformAddressWallet`: the
  Platform address transfers and withdrawals, those that also spend from
  P2PQKH addresses (`transferWithP2pqkh`, `withdrawWithP2pqkh`) included, and
  the fundings from an asset lock: fresh, resumed, to an external recipient,
  to the recipients a lock recorded, and the refund of a funding that can no
  longer be paid. Of `PlatformWalletManager` again: the shielded writes,
  that is the shields (from Platform addresses, P2PQKH ones included, and from
  an identity, each to the wallet or to a recipient), the shielded transfer,
  unshield and withdrawal, the identity create and top-up paid from the pool,
  and the tip, with and without a plan; the token pool writes (paid from the
  pool: purchase, transfer, unshield; signed by an identity: shield, purchase
  and mint into the pool, transfer, unshield and burn from it); and the
  writes that hold an asset lock (a shield from an asset lock and its resume,
  the CoinJoin drain, the wallet drain and the seed pool); and the DashPay
  writes paid from the shielded pool (a private contact request and its
  private accept, the accept that replies in kind, a request through a key
  exchange, also from a contact code, and its accept, the key exchange, and a
  private document entry). The twin returns `WalletWriteResult` (the value and
  its `evidence`), or the evidence alone when the plain call returns nothing,
  as for `transferCreditsWithWaitResult`,
  `updateIdentityWithWaitResult`, `refundUnpayableExternalFundingWithWaitResult`
  or `shieldedTransferWithWaitResult`. The wallet drain does not throw: its
  twin returns its outcome and an evidence that is `nil` whenever the outcome
  holds an error. The two deprecated address top-ups have no twin; they call
  the evidence form of their export with no slot.

Every wallet write this SDK calls hands out its evidence through a twin. The
wallet's evidence forms that no Swift method calls, because the SDK does not
call their plain form either, are `platform_address_wallet_withdraw` (Swift
withdraws to a Core address through `withdraw_to_address`),
`platform_wallet_create_or_update_dashpay_profile_with_signer` (Swift writes a
profile through its `_with_addresses` sibling) and
`platform_wallet_manager_shielded_identity_create_from_pool` (Swift creates
through its `_typed` sibling).

A wallet write's evidence has one step per state transition, in the order they
were sent, each with its `WaitEvidence` or the reason this call has none. A
DPNS registration has up to three: `dpnsExpiringPreorderDelete` (only when a
pending preorder about to expire was deleted first), `dpnsPreorder` and
`dpnsDomain`; look a step up by its name (`waitEvidence(for:)`), not by its
position. A Platform address transfer, withdrawal or funding has one step,
`addressFundsTransfer`, `addressCreditWithdrawal` or
`addressFundingFromAssetLock`, and a funding submitted again with a ChainLock
proof holds the wait of that submission. A transfer or a withdrawal can succeed
though the wait returned nothing: its step then carries `.provedByLaterRead`
instead of a wait. A shielded write has one step too: `shield` (to the wallet
or to a recipient), `shieldFromIdentity`, `shieldedTransfer` (a tip included),
`unshield`, `shieldedWithdrawal`, `identityCreateFromShieldedPool` or
`identityTopUpFromShieldedPool`. Each holds what its wait established, except
that a shield (`shield` and `shieldFromIdentity`) and an identity create from
the pool can succeed though the wait returned nothing. The step then carries a
reason a later read gave instead of a wait. The table below lists the reasons
for each write.

A token pool write has one step too (`tokenPurchaseFromShieldedPool`,
`tokenShieldedTransferWithShieldedFee`, `tokenUnshieldWithShieldedFee`,
`tokenShield`, `tokenDirectPurchaseToPool`, `tokenMintToPool`,
`tokenShieldedTransfer`, `tokenUnshield`, `tokenBurnFromPool`), and it carries
the wait as it came. The proof in that wait shows the state the transition
affects, which alone does not prove that this transition executed; a verified
receipt of its success, when the node sent one, does, and the wait's
`executionProved` says which. The wallet keeps the write pending until a
shielded sync confirms it either way.

A write that holds an asset lock has `shieldFromAssetLock` steps, which hold
the state the lock's transition affects (the lock, consumed) under the same
rule. A seed pool run sends one transition per batch, so its evidence has one
step per batch, in send order, all named `shieldFromAssetLock`: read the list,
since `waitEvidence(for:)` finds the first batch only. A run that found the
pool at its target sends nothing and has no steps; a run that fails throws and
hands out no evidence, also when earlier batches succeeded. A wallet drain, or
a resume of its lock, can complete with no wait of this call: its step is
`.absent(.earlierResultAdopted)` when Platform proved the lock consumed by an
earlier attempt before anything was priced, proved or sent (this call sent
nothing), and `.absent(.effectProvedByLaterRead)` when this call's submission
was refused as spending a lock already consumed and a proved read then showed
the lock consumed. That read proves the lock is consumed; it does not say which
submission consumed it, this call's or an earlier attempt's.

A DashPay contact request, or an accept's reply, has one step,
`dashpayContactRequest`, when this call waited for it or found it: a request
sent before (`.alreadySent`) carries `.absent(.earlierResultAdopted)` where a
proved read of this call returned the very request the call hands out (the
same sender, recipient, account reference and kind). The contact info has
`dashpayContactInfoCreate` or `dashpayContactInfoReplace`, a profile
`dashpayProfileCreate` or `dashpayProfileReplace`, which is never missing from
a profile write that succeeded. A claimed invitation has `identityCreate`:
waited where this call's submission created the identity, and for a claim
that had landed already `.absent(.earlierResultAdopted)` where this call's one
submission was refused outright, `.absent(.effectProvedByLaterRead)` where the
refusal came after a submission of this call whose result is not known. Either
read shows the identity with the submitted keys, not which transition created
it.

A DashPay write paid from the shielded pool has one step:
`dashpayPrivateContactRequest` for a private request or a private reply,
`dashpayKeyExchangeContactRequest` for a request through a key exchange or its
reply (with the key exchange, where the request starts one), `keyExchange` and
`privateDocumentCreate`, the last two never missing from a write that
succeeded. A step under the write's own name that holds a wait means this call
paid: the payment was submitted and its wait came back.
`.absent(.earlierResultAdopted)` or no steps mean that this call paid nothing:
a private send or reply that a public request answered carries
`dashpayContactRequest` with `.absent(.earlierResultAdopted)` where a proved
read of this call returned that very request, kind included, and has no steps
where the wallet only tracked it. The accept that replies in kind names its
reply's kind by its step: `dashpayPrivateContactRequest` for a private reply,
paid, `dashpayContactRequest` for a public one, not paid from the pool. The
proof in a paid step's wait shows the notes spent, which alone does not prove
that this transition executed; a verified receipt of its success, when the node
sent one, does (`executionProved`). Once the wait came back, the wallet marks
the payment's notes spent. They stay reserved until the next scan or shielded
sync settles them in two cases: the confirmed activity row did not reach the
host, or that local spent-state update failed. After a thrown
`.shieldedSpendUnconfirmed` the notes stay reserved until a shielded sync
settles them. The app must not start another write for it, but the wallet may
rebroadcast the same saved transition during a later shielded sync, so it can
still land later; that is not a second payment. None of these writes reports
`.provedByLaterRead` or `.effectProvedByLaterRead`.

A step this call sent, whose wait returned no verified result and which proved
reads made afterwards showed landed, carries one of two reasons, picked by what
those reads showed and not by which write it is:

- `.provedByLaterRead`: a proved block holds exactly the transition this call
  sent, with result code 0. It executed, and no other transition can be meant.
- `.effectProvedByLaterRead`: the reads show the state the transition writes,
  and cannot tell this call's transition from another that writes the same
  state (another device with the same seed, or an earlier attempt). The effect
  is proved; which transition caused it is not.

| Write | Reasons it can carry | What the read shows |
| --- | --- | --- |
| Submit of an app transition, identity credit transfer (to an identity or to Platform addresses), transfer and withdrawal from Platform addresses (P2PQKH ones included) | `.provedByLaterRead` only | A proved block holds its transition with result code 0; no read of state stands in for it |
| Identity credit withdrawal | `.provedByLaterRead` or `.effectProvedByLaterRead` | The block, or the nonce it signed used and a withdrawal document with its amount and script stored |
| Shield from an identity, shield from Platform addresses (P2PQKH ones included), to the wallet or to a recipient | `.provedByLaterRead` or `.effectProvedByLaterRead` | The block, or the nonces it signed used and the nullifiers of its bundle recorded as spent |
| Registration paid by an asset lock, and its resume | `.provedByLaterRead` or `.effectProvedByLaterRead`; the resume (an invitation taken back through it included) also `.earlierResultAdopted`, where an earlier attempt registered the identity and this call sent nothing, and the fresh registration never does | The block, or an identity at the lock's id that holds a key this call signed |
| Identity create from the shielded pool | `.effectProvedByLaterRead` only | An identity at the id the spent notes derive, holding every submitted key |
| Wallet drain, and a resume of its lock | `.effectProvedByLaterRead`; `.earlierResultAdopted` where the lock was proved consumed before this call sent anything | The lock consumed, after a node refused this call's submission as spending a consumed lock |
| Invitation claim | `.effectProvedByLaterRead`; `.earlierResultAdopted` where this call's one submission was refused outright | An identity at the invitation's id with exactly the submitted keys |

A reason this SDK version does not know reads as `.other`, with its name and
tag kept.

A call that returns a value and no result of a write has evidence with no
steps: an erase that submitted nothing, an app transition whose outcome is not
confirmed, a refund of an unpayable funding called again only to store the
record of the refund an earlier call sent, a seed pool run that found the pool
at its target, a DashPay contact request, public, private or through a key
exchange, the wallet tracked as sent already (a send that read one request and
is handed a newer one tracked meanwhile included), an accept whose reply the
wallet tracked already, or a contact info
edit stored and not published (deferred until two contacts, or a watch-only
identity, where nothing was sent). No steps means this call holds no
result of a wait. It does not mean that nothing was sent, nor that any call
waited: an app transition that is `pending` may have reached a node, that
refund went through, and that request or reply was sent by some call. That
is evidence, not missing evidence, and it never decides a retry: read the
write's value (`DocumentEraseOutcome`, `AppTransitionOutcome`) for whether
anything was sent and whether to submit again.

For example:

```swift
let topUp = try await wallet.topUpIdentityWithFundingWithWaitResult(
    identityId: identityId, amountDuffs: 500_000, accountIndex: 0)
print(topUp.value)  // the new balance, as the plain call returns it
switch topUp.evidence {
case .success(let evidence):
    for step in evidence.steps { print(step.step.name, step.wait) }
case .failure(let reason):
    print("succeeded, no readable evidence:", reason)
}
```

Every twin, of the `SDK` and of the wallet, gives its evidence the same way:
`.success` with what Rust verified, or `.failure` with the reason there is
none (`WaitEvidenceError`, which the wallet's results name
`WalletWriteEvidenceError`). `.notWritten` means the call succeeded and wrote
no evidence, a bug on the Rust side that Rust logs; `.unreadable` means this
SDK could not read what it wrote, and says what did not read. Neither is
thrown, and neither takes the write back: the value is there either way, as
the identity a registration from Platform addresses created
(`createIdentityFromAddressesWithWaitResult`), so a missing evidence is no
reason to send the write again.

The atomic batch calls (`SDK.executeBatch`, `ManagedPlatformWallet.executeBatch`)
return their outcome the same way: `.success` with the `BatchResult`, or
`.failure` with one of the same two reasons when the batch was sent and nothing
refused it, but its outcome could not be read. A `.failure` does not say whether
the batch executed: never sign its items again, and read
`listPendingBatches(identityId:)` for whether the wallet still holds it as
unresolved.

A returned result means the write succeeded, whether or not its evidence
could be read. A thrown error does not by itself mean that nothing was sent,
for a twin as for the plain call: read the error's payment class
(`PlatformWalletError.payment`). Run the write again only when its `delivery`
is `.notSent` and `isRetryable` is true. Under `.maybeSent` the payment may
execute or already has; under `.lockHeld` it goes on only by resuming that
asset lock; an unclassified error (`payment == nil`) is not proven safe to
retry. A credit transfer, a withdrawal or a shield (from an identity or from
Platform addresses) whose outcome is not known stays a pending operation
(`PlatformWalletManager.pendingOperations(walletId:)`): resolve it before
sending another. A shielded write whose wait failed throws
`.shieldedSpendUnconfirmed` (an identity create from the pool
`ShieldedIdentityCreateUnconfirmedError`): the notes it spent, if any, stay
reserved until a shielded sync resolves them, and the write must not be sent
again. A token write signed by an identity that deposits into a pool (shield,
purchase, mint) spends no notes; one that spends from a pool keeps its token
notes reserved. A write that holds an asset lock reports `.lockHeld` while the
lock exists: go on by resuming it, never by funding again. Where Rust's panics
unwind (not in the iOS builds, which abort on one), a panic inside a Platform
address transfer, withdrawal or funding comes back as an error classed
`.maybeSent` and not retryable, one inside a shielded spend, shield or token
pool write as `.shieldedSpendUnconfirmed`, and one inside a write that holds
an asset lock as `.maybeSent` with guidance to resume the lock. One inside a
DashPay contact request, accept or contact info comes back as `.maybeSent`
and not retryable, one inside a profile write as a wallet error classed
`.maybeSent` (sync the profiles before retrying), and one inside an invitation
claim as `.maybeSent` with guidance to read the invitation's claim status
before claiming again. One inside a DashPay write paid from the shielded pool
comes back as `.shieldedSpendUnconfirmed`, not retryable; never as one that
sent nothing.

### After a shielded transfer of unknown outcome, the wallet holds itself

A shielded transfer that ended `.shieldedSpendUnconfirmed` holds its wallet
until it is settled. The wallet keeps this hold itself, from the record it
saved before sending, so an app shows it and keeps no record of its own.

- **Read it** with `PlatformWalletManager.shieldedTransferHold(walletId:)`. It
  returns a `ShieldedTransferHold`: each open transfer
  (`UnresolvedShieldedTransfer`) with its account, history id, recipient,
  amount, fee and start time, each `nil` where the wallet cannot read it, and
  `unreadable`, which is true when a saved shielded spend does not read back.
  A transfer's `rebroadcasts` says how far its re-broadcasts have come: 0
  until a shielded sync claimed the first one. It is not a number of sendings:
  a sync after a long absence sends once and moves it past every sending it
  missed, so show whether it is above 0, not the number. Read the hold when a
  screen appears, after every shielded sync (`lastShieldedSyncEvent`) and
  after every send.
- **What is refused** while it lists a transfer or `unreadable` is true:
  another shielded transfer, whoever it pays, and a shield to a recipient or a
  funding from an asset lock that pays the recipient of a listed transfer.
  Both throw `PlatformWalletError.shieldedTransferUnresolved` (code 133),
  classed `.notSent` and not retryable: nothing was sent, and the same call is
  refused again until the earlier transfer settles. Such a payment into the
  pool goes through when it pays an address of the wallet itself; a shielded
  transfer to one is refused like any other.
- **What ends it:** a shielded sync that sees the transfer executed or proves
  that it never can, with nothing to call. The user can also release it:
  `releaseShieldedTransferHold(walletId:accountIndex:activityId:acknowledgePossibleExecution:)`
  for a listed transfer, and
  `releaseUnreadableShieldedTransferHold(walletId:acknowledgePossibleExecution:)`
  for a saved spend that does not read back, which no sync can settle. That
  one releases the records that hold the wallet at that moment: a record that
  stops reading back later holds it again. Ask the user first, after a sync:
  a release cancels nothing, so a payment made after it can pay twice. The
  acknowledgement has no default, and `false` is refused. Both are refused as
  an invalid parameter while a shielded transfer or a tip from the wallet is
  being sent.
- **What does not end it:** a balance, a restart, or deleting the wallet. A
  wallet deleted and added again from its phrase is still held, by a listed
  transfer and by an unreadable record alike, so read the hold before a wallet
  is deleted and tell the user.

## Schema changes

Changing a SwiftData model needs a new schema version. Read
[SCHEMA_RELEASES.md](SCHEMA_RELEASES.md) first.
