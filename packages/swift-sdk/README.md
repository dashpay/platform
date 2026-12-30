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

- The `SDK` writes that wait: the twin returns `TypedWaitResult` (the value and
  its one wait, `WaitEvidence`), or the `WaitEvidence` alone when the plain
  call returns nothing.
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
  enter a choice); and submitting an app's signed transition. Of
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
  and the tip, with and without a plan. The twin returns `WalletWriteResult`
  (the value and its `evidence`), or the evidence alone when the plain call
  returns nothing, as for `transferCreditsWithWaitResult`,
  `updateIdentityWithWaitResult`, `refundUnpayableExternalFundingWithWaitResult`
  or `shieldedTransferWithWaitResult`. The two deprecated address top-ups have
  no twin, and the wallet's other writes, such as a DashPay contact request,
  the token pool writes or a shield from an asset lock, have none yet.

A wallet write's evidence has one step per state transition, in the order they
were sent, each with its `WaitEvidence` or the reason this call has none. A
DPNS registration has up to three: `dpnsExpiringPreorderDelete` (only when a
pending preorder about to expire was deleted first), `dpnsPreorder` and
`dpnsDomain`; look a step up by its name (`waitEvidence(for:)`), not by its
position. A Platform address transfer, withdrawal or funding has one step,
`addressFundsTransfer`, `addressCreditWithdrawal` or
`addressFundingFromAssetLock`, and a funding submitted again with a ChainLock
proof holds the wait of that submission. A shielded write has one step too:
`shield` (to the wallet or to a recipient), `shieldFromIdentity`,
`shieldedTransfer` (a tip included), `unshield`, `shieldedWithdrawal`,
`identityCreateFromShieldedPool` or `identityTopUpFromShieldedPool`. Each holds
what its wait established, except that a shield from an identity and an
identity create from the pool can hold `.absent(.provedByLaterRead)`: the wait
returned nothing, and proved reads then showed that this shield executed, or
found an identity with the derived id holding every submitted key. The latter
does not show which transition created the identity; whether this case
gets a reason of its own is open
([#8218](https://github.com/dashpay/platform/issues/8218)).

A call that returns a value and no result of a write has evidence with no
steps: an erase that submitted nothing, an app transition whose outcome is not
confirmed, or a refund of an unpayable funding called again only to store the
record of the refund an earlier call sent. No steps means this call holds no
result of a wait. It does not mean that nothing was sent: an app transition
that is `pending` may have reached a node, and that refund went through. That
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

A returned result means the write succeeded, whether or not its evidence
could be read. A thrown error does not by itself mean that nothing was sent,
for a twin as for the plain call: read the error's payment class
(`PlatformWalletError.payment`). Run the write again only when its `delivery`
is `.notSent` and `isRetryable` is true. Under `.maybeSent` the payment may
execute or already has; under `.lockHeld` it goes on only by resuming that
asset lock; an unclassified error (`payment == nil`) is not proven safe to
retry. A credit transfer, a withdrawal or a shield from an identity whose
outcome is not known stays a pending operation
(`PlatformWalletManager.pendingOperations(walletId:)`): resolve it before
sending another. A shielded write whose wait failed throws
`.shieldedSpendUnconfirmed` (an identity create from the pool
`ShieldedIdentityCreateUnconfirmedError`): the notes it spent, if any, stay
reserved until a shielded sync resolves them, and the write must not be sent
again. Where Rust's panics
unwind (not in the iOS builds, which abort on one), a panic inside a Platform
address transfer, withdrawal or funding comes back as an error classed
`.maybeSent` and not retryable, and one inside a shielded write as
`.shieldedSpendUnconfirmed`, never as one that sent nothing.

## Schema changes

Changing a SwiftData model needs a new schema version. Read
[SCHEMA_RELEASES.md](SCHEMA_RELEASES.md) first.
