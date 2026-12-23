# SwiftExampleApp

The reference app for [SwiftDashSDK](../README.md). The architecture rules in
[../CLAUDE.md](../CLAUDE.md) apply here too: no wallet or protocol decisions in
Swift.

## Where state lives

- `PlatformWalletManager` holds every wallet of one network. Views read wallet
  data with SwiftData `@Query` on the `Persistent*` models, which Rust's
  persistence callbacks fill.
- `WalletManagerStore` keeps one manager per network. To switch networks,
  activate another manager; never reconfigure one.
- `AppState` holds the `SDK` and the Platform identity, document and contract
  state.
- Private keys belong to a `PersistentPublicKey`, not to an identity, and are
  stored in the Keychain by `KeychainManager`.

## Testing

- To fund a testnet wallet, open **Wallet → Receive** and tap **Get 1 tDASH —
  Testnet Faucet**.
- [TEST_PLAN.md](TEST_PLAN.md) lists every testable action with its
  accessibility identifiers. Update its row when a flow changes.
- The `simulator-control` skill drives the app and reads its SwiftData store.

Split large SwiftUI views; the compiler times out on complex bodies.
