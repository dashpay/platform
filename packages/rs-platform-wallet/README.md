# platform-wallet

`PlatformWalletManager` manages the Dash Core and Platform state of the wallets
on one network. Each registered `PlatformWallet` gives you the Core wallet,
Platform addresses, identities and DashPay, asset locks and, with the
`shielded` feature, shielded accounts. The crate decides; the FFI crates and
the Swift and Kotlin SDKs marshal its results.

The contracts are on the types they bind. These rules span more than one type:

- **One registration, one session.** Cloning a `PlatformWallet` shares its
  balances, keys, reservations and workers. A wallet removed and registered
  again keeps its wallet ID but is a new generation: compare handles with
  `CoreWallet::is_same_generation`.
- **A failed payment may still execute.** Read
  `PlatformWalletError::payment_delivery` and `is_retryable`; never derive
  either from a list of variants. `MaybeSent` waits for a sync and is never
  paid again. `LockHeld` resumes the asset lock it names.
- **The wallet picks a new identity's slot.** `IdentityWallet::provision_new_identity_keys`
  holds the lowest slot no stored identity, unconsumed registration lock or
  other hold takes and Platform has no identity at, and derives the keys there.
  The hold is in memory; the registration, claim or shielded-pool create at
  that slot ends it only when nothing was sent, and a host that registers
  nothing calls `release_provisioned_identity_slot`, so the next provisioning
  takes the slot again. A host that registers at a slot it chose itself gets
  no hold.
- **Core payments spend only final coins**, confirmed or InstantSend-locked,
  the wallet's own change included. `CoreFundsAwaitingFinality` tells the user
  to wait, not to add funds.
- **Configure shielded support before loading wallets.** Until
  `PlatformWalletManager::configure_shielded` succeeds, a wallet that may have
  an unresolved private payment refuses every contact request
  (`PrivateContactPaymentsNotRestored`).
- **Read the contact requests through key exchanges before an older one.** Where
  two identities may share a key exchange, a `contactRequest` or
  `privateContactRequest` to the contact, and the route that would name one, are
  refused (`PrivateContactStoreNotRead`) until
  `IdentityWallet::sync_private_contact_requests_v2` has run in this process: a
  restored wallet does not know what it sent. Ask
  `IdentityWallet::contact_request_route` which kind to send.
- **Recover with a resync, not a removal.** `PlatformWalletManager::resync_wallet`
  rewinds the scans and deletes nothing. Removing a wallet drops the signed
  records that resolve an uncertain shielded payment.
- **Shut down before releasing callbacks.** Await
  `PlatformWalletManager::shutdown` and check `all_clean()`. Dropping the
  manager requests cancellation and does not wait. After a timeout, call it
  again on the same manager.

Run the tests with `RUST_MIN_STACK=4194304`, as CI does; the default test
thread stack overflows.

[platform-wallet-storage](../rs-platform-wallet-storage) is the SQLite
persistence backend, and [platform-wallet-ffi](../rs-platform-wallet-ffi) the C
ABI.
