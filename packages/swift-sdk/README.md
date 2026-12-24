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

## Schema changes

Changing a SwiftData model needs a new schema version. Read
[SCHEMA_RELEASES.md](SCHEMA_RELEASES.md) first.
