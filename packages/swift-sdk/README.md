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

A write that waits for its result has a twin ending in `WithWaitResult`, with
the same parameters. It returns what the plain call returns and what Rust
verified about the wait: the proof's guarantee, the owner's balance, the
block, the receipt and, from protocol version 16, the state before the block.
An `SDK` write returns `TypedWaitResult` (its one wait, `WaitEvidence`). A
wallet write returns `WalletWriteResult`, with one step per state transition
in the order they were sent, each with its `WaitEvidence` or the reason this
call has none:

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

A thrown error means the write failed, as for the plain call. A returned value
means it succeeded, whether or not its evidence could be read.

## Schema changes

Changing a SwiftData model needs a new schema version. Read
[SCHEMA_RELEASES.md](SCHEMA_RELEASES.md) first.
