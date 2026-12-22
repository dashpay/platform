# Platform Wallet API Documentation

## Overview

The Platform Wallet module provides Swift bindings for managing Dash Platform identities and DashPay contacts. It wraps the Rust FFI layer to provide a memory-safe, Swift-idiomatic API.

## Quick Start

```swift
import SwiftDashSDK

// Create a Platform Wallet from mnemonic
let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
let wallet = try PlatformWallet.fromMnemonic(mnemonic)

// Get identity manager for testnet
let identityManager = try wallet.getIdentityManager(for: .testnet)

// Check identity count
let count = try identityManager.getIdentityCount()
print("Total identities: \(count)")
```

## Core Components

### PlatformWallet

The main entry point for Platform Wallet functionality.

#### Initialization

**From Mnemonic:**
```swift
static func fromMnemonic(_ mnemonic: String, passphrase: String? = nil) throws -> PlatformWallet
```

Creates a Platform Wallet from a BIP39 mnemonic phrase with optional passphrase.

Example:
```swift
let wallet = try PlatformWallet.fromMnemonic("word1 word2 ... word12")
let walletWithPassphrase = try PlatformWallet.fromMnemonic(
    "word1 word2 ... word12",
    passphrase: "my-secret-passphrase"
)
```

**From Seed:**
```swift
static func fromSeed(_ seed: Data) throws -> PlatformWallet
```

Creates a Platform Wallet from a 64-byte seed.

Example:
```swift
let seed = Data(count: 64)  // Your seed bytes
let wallet = try PlatformWallet.fromSeed(seed)
```

#### Identity Manager Access

```swift
func getIdentityManager(for network: Network) throws -> IdentityManager
```

Gets or creates an identity manager for a specific network. Results are cached per network.

Example:
```swift
let mainnetManager = try wallet.getIdentityManager(for: .mainnet)
let testnetManager = try wallet.getIdentityManager(for: .testnet)
```

```swift
func setIdentityManager(_ manager: IdentityManager, for network: Network) throws
```

Sets a specific identity manager for a network.

---

### IdentityManager

Manages a collection of identities for a specific network.

#### Identity Management

**Create Manager:**
```swift
static func create() throws -> IdentityManager
```

**Add Identity:**
```swift
func addIdentity(_ identity: ManagedIdentity) throws
```

**Get Identity:**
```swift
func getIdentity(_ identityId: Identifier) throws -> ManagedIdentity
```

**Remove Identity:**
```swift
func removeIdentity(_ identityId: Identifier) throws
```

Example:
```swift
let manager = try IdentityManager.create()

// Add an identity
let identity = try ManagedIdentity.fromIdentityBytes(identityBytes)
try manager.addIdentity(identity)

// Get it back
let retrievedIdentity = try manager.getIdentity(identityId)

// Remove it
try manager.removeIdentity(identityId)
```

#### Query Operations

**Get All Identity IDs:**
```swift
func getAllIdentityIds() throws -> [Identifier]
```

**Get Identity Count:**
```swift
func getIdentityCount() throws -> Int
```

**Primary Identity:**
```swift
func getPrimaryIdentityId() throws -> Identifier?
func setPrimaryIdentity(_ identityId: Identifier) throws
```

Example:
```swift
// List all identities
let allIds = try manager.getAllIdentityIds()
print("Found \(allIds.count) identities")

// Set primary identity
try manager.setPrimaryIdentity(allIds[0])

// Get primary identity
if let primaryId = try manager.getPrimaryIdentityId() {
    let primaryIdentity = try manager.getIdentity(primaryId)
}
```

---

### ManagedIdentity

Represents a Platform identity with DashPay contact metadata.

#### Creation

```swift
static func fromIdentityBytes(_ bytes: Data) throws -> ManagedIdentity
```

Creates a ManagedIdentity from serialized DPP identity bytes.

#### Identity Information

```swift
func getId() throws -> Identifier
func getBalance() throws -> UInt64
func getLabel() throws -> String?
func setLabel(_ label: String) throws
```

Example:
```swift
let id = try identity.getId()
let balance = try identity.getBalance()
print("Identity \(id.hexString) has \(balance) credits")

try identity.setLabel("My Main Identity")
```

#### Block Time Tracking

```swift
func getLastUpdatedBalanceBlockTime() throws -> BlockTime?
func setLastUpdatedBalanceBlockTime(_ blockTime: BlockTime) throws
func getLastSyncedKeysBlockTime() throws -> BlockTime?
```

#### Contact Requests

**Send Contact Request:**
```swift
func sendContactRequest(
    recipientId: Identifier,
    senderKeyIndex: UInt32,
    recipientKeyIndex: UInt32,
    accountReference: UInt32,
    encryptedPublicKey: Data
) throws
```

Example:
```swift
let recipientId = try Identifier(hexString: "abcd...")
let encryptedKey = // ... ECDH encrypted public key

try identity.sendContactRequest(
    recipientId: recipientId,
    senderKeyIndex: 0,
    recipientKeyIndex: 0,
    accountReference: 0,
    encryptedPublicKey: encryptedKey
)
```

**Accept / Ignore Requests:**
```swift
func acceptContactRequest(senderId: Identifier) throws
func ignoreContactSender(senderId: Identifier) throws   // per-sender, reversible
func unignoreContactSender(senderId: Identifier) throws
```

**Query Contact Requests:**
```swift
func getSentContactRequestIds() throws -> [Identifier]
func getIncomingContactRequestIds() throws -> [Identifier]
func getSentContactRequest(recipientId: Identifier) throws -> ContactRequest?
func getIncomingContactRequest(senderId: Identifier) throws -> ContactRequest?
```

Example:
```swift
// Get all incoming requests
let incomingIds = try identity.getIncomingContactRequestIds()
for senderId in incomingIds {
    if let request = try identity.getIncomingContactRequest(senderId: senderId) {
        let sender = try request.getSenderId()
        print("Request from \(sender.hexString)")

        // Accept or ignore
        try identity.acceptContactRequest(senderId: senderId)
    }
}
```

#### Established Contacts

```swift
func getEstablishedContactIds() throws -> [Identifier]
func getEstablishedContact(contactId: Identifier) throws -> EstablishedContact?
func isContactEstablished(contactId: Identifier) throws -> Bool
```

Example:
```swift
// List all contacts
let contactIds = try identity.getEstablishedContactIds()

for contactId in contactIds {
    if let contact = try identity.getEstablishedContact(contactId: contactId) {
        let alias = try contact.getAlias()
        print("Contact: \(alias ?? contactId.hexString)")
    }
}
```

---

### ContactRequest

Represents a contact request between two identities.

#### Creation

```swift
static func create(
    senderId: Identifier,
    recipientId: Identifier,
    senderKeyIndex: UInt32,
    recipientKeyIndex: UInt32,
    accountReference: UInt32,
    encryptedPublicKey: Data,
    createdAt: UInt64
) throws -> ContactRequest
```

#### Properties

```swift
func getSenderId() throws -> Identifier
func getRecipientId() throws -> Identifier
func getSenderKeyIndex() throws -> UInt32
func getRecipientKeyIndex() throws -> UInt32
func getAccountReference() throws -> UInt32
func getEncryptedPublicKey() throws -> Data
func getCreatedAt() throws -> UInt64
```

Example:
```swift
let senderId = try request.getSenderId()
let recipientId = try request.getRecipientId()
let encryptedKey = try request.getEncryptedPublicKey()
let timestamp = try request.getCreatedAt()

print("Request from \(senderId.hexString) to \(recipientId.hexString)")
print("Created at: \(Date(timeIntervalSince1970: Double(timestamp) / 1000))")
```

---

### EstablishedContact

Represents a bidirectional friendship in DashPay.

#### Contact Information

```swift
func getContactIdentityId() throws -> Identifier
```

#### Alias Management

```swift
func getAlias() throws -> String?
func setAlias(_ alias: String) throws
func clearAlias() throws
```

Example:
```swift
// Set a friendly name
try contact.setAlias("Alice")

// Get the alias
if let alias = try contact.getAlias() {
    print("Contact name: \(alias)")
}

// Clear it
try contact.clearAlias()
```

#### Notes

```swift
func getNote() throws -> String?
func setNote(_ note: String) throws
func clearNote() throws
```

Example:
```swift
try contact.setNote("Met at conference 2024")
let note = try contact.getNote()
try contact.clearNote()
```

#### Visibility

```swift
func isHidden() throws -> Bool
func hide() throws
func unhide() throws
```

Example:
```swift
// Hide contact
try contact.hide()
print("Is hidden: \(try contact.isHidden())")

// Show contact again
try contact.unhide()
```

---

## Supporting Types

### Identifier

32-byte identifier for identities and documents.

```swift
struct Identifier {
    let bytes: [UInt8]
    var hexString: String

    init(bytes: [UInt8]) throws
    init(hexString: String) throws
    static func random() throws -> Identifier
}
```

Example:
```swift
// From hex string
let id = try Identifier(hexString: "abcd1234...")

// From bytes
let bytes: [UInt8] = [0x01, 0x02, ...]
let id2 = try Identifier(bytes: bytes)

// Generate random
let randomId = try Identifier.random()

// Convert to hex
print(randomId.hexString)
```

### BlockTime

Platform block information.

```swift
struct BlockTime {
    let height: UInt32
    let coreHeight: UInt32
    let timestamp: UInt64

    init(height: UInt32, coreHeight: UInt32, timestamp: UInt64)
}
```

### Network

Available network types.

```swift
enum Network: UInt32 {
    case mainnet = 0
    case testnet = 1
    case devnet = 2
    case local = 3
}
```

### PlatformWalletError

Error types thrown by Platform Wallet operations.

```swift
enum PlatformWalletError: Error {
    case nullPointer
    case invalidHandle
    case invalidParameter
    case invalidIdentifier
    case invalidNetwork
    case walletOperation(String)
    case identityNotFound
    case contactNotFound
    case utf8Conversion
    case serialization
    case deserialization
    case unknown(String)
}
```

---

## Usage Patterns

### Complete Contact Request Flow

```swift
// Alice sends request to Bob
let aliceIdentity = try ManagedIdentity.fromIdentityBytes(aliceBytes)
let bobId = try Identifier(hexString: "bob-id-hex")

try aliceIdentity.sendContactRequest(
    recipientId: bobId,
    senderKeyIndex: 0,
    recipientKeyIndex: 0,
    accountReference: 0,
    encryptedPublicKey: encryptedKey
)

// Bob receives and accepts
let bobIdentity = try ManagedIdentity.fromIdentityBytes(bobBytes)
let aliceId = try Identifier(hexString: "alice-id-hex")

// Check for request
if let request = try bobIdentity.getIncomingContactRequest(senderId: aliceId) {
    // Accept it
    try bobIdentity.acceptContactRequest(senderId: aliceId)

    // Now they're contacts!
    let isEstablished = try bobIdentity.isContactEstablished(contactId: aliceId)
    print("Contact established: \(isEstablished)")
}
```

### Managing Contact Metadata

```swift
let contacts = try identity.getEstablishedContactIds()

for contactId in contacts {
    if let contact = try identity.getEstablishedContact(contactId: contactId) {
        // Set alias and note
        try contact.setAlias("Alice Smith")
        try contact.setNote("Friend from university")

        // Later, hide temporarily
        try contact.hide()

        // Check visibility
        let isVisible = !(try contact.isHidden())
    }
}
```

### Multi-Network Identity Management

```swift
let wallet = try PlatformWallet.fromMnemonic(mnemonic)

// Separate managers for each network
let mainnetManager = try wallet.getIdentityManager(for: .mainnet)
let testnetManager = try wallet.getIdentityManager(for: .testnet)

// Add identities to appropriate networks
try testnetManager.addIdentity(testIdentity)
try mainnetManager.addIdentity(mainnetIdentity)

// Set primary identity per network
try testnetManager.setPrimaryIdentity(testIdentityId)
try mainnetManager.setPrimaryIdentity(mainnetIdentityId)
```

---

## Memory Management

All classes (PlatformWallet, IdentityManager, ManagedIdentity, ContactRequest, EstablishedContact) automatically manage their FFI handles through Swift's `deinit`. You don't need to manually free resources.

```swift
do {
    let wallet = try PlatformWallet.fromMnemonic(mnemonic)
    let manager = try wallet.getIdentityManager(for: .testnet)
    // Use manager...
} // wallet and manager are automatically freed here
```

---

## Thread Safety

Most operations are synchronous and not inherently thread-safe. Use appropriate synchronization when accessing from multiple threads:

```swift
actor PlatformWalletActor {
    let wallet: PlatformWallet

    init(mnemonic: String) throws {
        self.wallet = try PlatformWallet.fromMnemonic(mnemonic)
    }

    func getManager(for network: Network) throws -> IdentityManager {
        try wallet.getIdentityManager(for: network)
    }
}
```

---

## Error Handling

All throwing functions use Swift's error handling. Always wrap in `do-catch`:

```swift
do {
    let wallet = try PlatformWallet.fromMnemonic(mnemonic)
    let manager = try wallet.getIdentityManager(for: .testnet)
    let count = try manager.getIdentityCount()
} catch PlatformWalletError.invalidParameter {
    print("Invalid input")
} catch PlatformWalletError.identityNotFound {
    print("Identity not found")
} catch {
    print("Other error: \(error)")
}
```

---

## Shielded balances pushed by Rust

Rust reads each wallet's shielded balance state at points such as a first
bind, a scan ending (also when it fails), a spend, a rebind, a Clear or
unregister, and emits an update when what it read differs from what it last
emitted. Rust counts an update as emitted once it has called the host
callback; it does not know whether the host accepted it, and it does not
resend an unchanged state. An update carries the latest state Rust read, not
every transition: a spend that reserves notes and releases them again before
Rust next reads produces no update. `manager.shieldedBalances[walletId]`
holds the latest `ShieldedBalanceUpdate` the manager accepted for each
wallet. Its `revision` identifies an emitted state, not a ledger change; the
manager accepts an update only when its revision is higher than the held
one's, and drops updates once shutdown has started. Hosts show this and hold no
balance of their own; do not add up `PersistentShieldedNote` rows or
snapshot accounts.

- `update.ordinaryBalance` is what the wallet holds (its ordinary accounts;
  identity accounts left out), or `nil` when it is not a known balance: the
  state is `unbound` or `restoreIncomplete`, or the ready ledger is not
  established yet (a wallet restored without history reads 0 before its
  first scan).
- `update.accountBalance(account)` is what one account can spend, or `nil`
  when the account is not bound or Rust did not establish its amount. Rust
  sends that decision per account (`ShieldedBalanceAccount.established`);
  the account's `source` is for diagnostics only. A screen that spends from
  one account shows this.
- `unbound` means Rust read nothing for the wallet; it is not a known zero.

Stopping shielded sync and Clear do not touch the dictionary (Clear's outcome
arrives as an update). Shutdown empties it and drops any update still queued.

## Local shielded balance snapshots

After configuring and binding shielded state, call
`await manager.localShieldedBalanceSnapshot(walletId:)` to read the local,
reservation-aware account balances without starting a network scan. Each
invocation performs one native read. `unbound` and `restoreIncomplete` do not
provide a numeric balance; `ready` includes each bound account and its scan
provenance. A `noHistory` zero does not establish that the wallet has no funds.

If a successful bind overlaps Swift delivery, the call throws
`ShieldedLocalBalanceReadError.bindingChanged`. The host owns whether and when
to request another snapshot, including its launch retry budget. This error is
specific to a read and does not report a failed transaction. Clear, stop,
failed bind, and task cancellation discard obsolete delivery with
`CancellationError`; native failures retain their existing error mapping.
Retain the last usable amount when a read fails. Starting shutdown rejects
new reads, including caller-requested retries, and drains admitted reads before
releasing the native handle.

## Identity shielded accounts

Each wallet-owned identity has a dedicated shielded account that Rust derives
from the identity's index. After `bindShielded`, call
`await manager.prepareShieldedIdentityAddress(walletId:identityId:resolver:)`
to prove the identity's slot with the seed, bind its account and receive the
account's default 43-byte raw Orchard address. The call publishes nothing and
moves no funds, and repeating it is harmless. A contact request sent from that
identity carries the sender's per-contact shielded address only once the
identity was prepared in the session. Pass only ordinary accounts to
`bindShielded`: Rust adds identity accounts itself and refuses one requested
by number.

The call throws `identityNotFound` when the wallet holds no such identity,
`shieldedRecoveryCorrupted` or `shieldedRecoveryKeysRequired` when the bind
meets unusable persisted shielded state, and `walletOperation` for every other
failure, such as a wallet that was not bound or a seed that does not derive the
identity's key.

## Shielded tips

A shielded tip pays a DashPay username at the shielded address its profile
publishes. Rust decides everything; the screen only shows what it returns.

1. Parse the typed amount with
   `PlatformWalletManager.parseShieldedTipAmount(_:)`, which returns credits.
   Show the parsed amount in the confirmation, not the typed text.
2. Call `await manager.reviewShieldedTip(walletId:username:)`. Show the
   recipient and the change: `.new` when no recipient was confirmed for the
   name from this wallet before, `.unchanged`, or `.changed(previous:)` when
   the name now pays another identity or address. A recipient is confirmed when
   a send to it is admitted, so none of these says a tip was paid. `unresolved` means an earlier payment to the recipient
   may still execute, so a send would be refused.
3. Send with `await manager.sendShieldedTip(walletId:source:username:expectedRecipient:amount:memo:resolver:)`,
   passing the review's `recipient` back unchanged. `source` is
   `.identity(id)` to pay from an identity's own shielded account, or
   `.account(n)` for an account by number. Rust resolves the name again and
   refuses a recipient that changed, so the user reviews again.

`shieldedSpendUnconfirmed` means the tip may have left the wallet and may still
execute: never send it again; a shielded sync resolves it. Read
`transactionBroadcastUnconfirmed` the same way.

`shieldedTipPending` means this call sent nothing, because another tip is being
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

A tip started from a saved contact passes the contact's identity id as
`contactIdentityId` to both `reviewShieldedTip` and `sendShieldedTip`. When
the contact's name now belongs to another identity, Rust refuses with
`shieldedTipRecipientMismatch` and nothing is sent: the user picks the
recipient again, and a tip to the name's new owner starts from the name. Pass
`nil` when the user typed the name.

Any error other than these means the call sent nothing.

To show what an identity can tip from, call
`await manager.shieldedIdentityBalance(walletId:identityId:)` and show its
state instead of summing notes: `.unverified` until
`prepareShieldedIdentityAddress` proves the identity's account in this session,
`.unavailable(account:)` while the account's ledger is not established (not
known, which is not zero), and `.available(account:credits:)`. The read is
local and is given 100 ms as a whole. `shieldedBalanceBusy` means it did not
finish in that time (the wallet's state or its shielded store was held), or a
shielded Clear was running: it is the only error that means keep the last state
and read again later. Any other error is a failure to show.

## Identity-funded shield recovery

An unresolved identity-funded shield blocks another debit from the same identity
with `PlatformWalletError.shieldedIdentityDebitPending`. Inspect its durable
records with `await manager.shieldedIdentityDebitRecoveryRecords(walletId:)`.
Each record is scoped by that wallet id plus `accountIndex` and `activityId`.
`retrying` means automatic recovery remains active; `parked` means it needs
attention; `unknown` means automatic retry was explicitly abandoned. Identity,
nonce and amount are optional when a record cannot be read.

After explaining the risk and obtaining the user's acknowledgement, call
`await manager.abandonShieldedIdentityDebit(walletId:accountIndex:activityId:acknowledgePossibleExecution:)`
for the selected record. The acknowledgement argument has no default and must
be true. This stops future automatic retry and permits another debit after
archival succeeds. It **does not cancel** an already relayed or in-flight
payment, even if the original nonce is still usable. A new payment could be an
additional debit. The complete signed record remains archived for later scan
confirmation and audit; its activity outcome is Unknown (raw status 3), never
Failed merely because retry was abandoned.

`shieldedRecoveryCorrupted` identifies malformed or invalid durable data.
`shieldedRecoveryKeysRequired` identifies an account/key compatibility problem;
damaged ciphertext can produce the same symptom. Keep the record for diagnosis
instead of blindly submitting a replacement payment.

## Identity key usage limits

Protocol version 14 lets an authentication key carry usage limits: a
`totalBudget`, the credits the key may take from its identity over its whole
lifetime, and an `expiresAt`, the block time in milliseconds from which it can
no longer sign. A key with either is registered as an `IdentityPublicKey::V1`;
a key with neither stays a version 0 key with the same bytes as ever.

Register a limited key by setting the two optional fields on the
`ManagedPlatformWallet.IdentityPubkey` rows passed to identity registration,
invitation claim or `updateIdentity(identityId:addPublicKeys:...)`:

```swift
let key = ManagedPlatformWallet.IdentityPubkey(
    keyId: 3,
    keyType: .ecdsaSecp256k1,
    purpose: .authentication,
    securityLevel: .high,
    pubkeyBytes: pubkey,
    totalBudget: 100_000_000,      // credits, for the key's whole lifetime
    expiresAt: 1_800_000_000_000   // block time in milliseconds
)
```

Read a key's limits back from `ManagedIdentity.getPublicKeys()`
(`totalBudget` / `expiresAt` on each `IdentityPublicKeyInfo`), or from the
persisted `PersistentPublicKey` row (`totalBudgetCredits` / `expiresAtMillis`).

**Raise a key's limits:**
```swift
func updateIdentityKeyLimits(
    identityId: Identifier,
    keyId: UInt32,
    addBudget: UInt64? = nil,      // credits ADDED to the total budget
    expiresAt: UInt64? = nil,      // new expiry, block time in milliseconds
    signer: KeychainSigner
) async throws
```

Limits only ever go up, and at least one of the two must be given. The
transition is signed by the identity's MASTER key or by a CRITICAL
authentication key that carries no limits and no contract bounds. No identity
revision is claimed.

**Ask first what a raise would do:**
```swift
func previewIdentityKeyLimitsUpdate(
    identityId: Identifier,
    keyId: UInt32,
    addBudget: UInt64? = nil,
    expiresAt: UInt64? = nil,
    signer: KeychainSigner
) async throws -> IdentityKeyLimitsUpdatePreview
```

Signs and sends nothing. The result carries `signingKeyId`, the limits the key
carries now (`currentTotalBudget` / `currentExpiresAt`) and the ones the update
would set (`newTotalBudget` / `newExpiresAt`). With neither argument it answers
whether the key can be raised at all; a refusal is thrown with Rust's reason as
its `localizedDescription`. `updateIdentityKeyLimits` runs the same preview.
`updateIdentityKeyLimits(asReviewed:signer:)` signs exactly
what a preview showed, or throws before signing when the wallet's identity moved
since. `refreshIdentity(identityId:)` folds a proved fetch of the identity into
the wallet first, so a key added on another client is known.

**Read what is left of a key's budget:**
```swift
func fetchKeysRemainingBudgets(
    identityId: String,
    keyIds: [UInt32]
) async throws -> [UInt32: UInt64?]
```

Defined on `SDK`. Each value is the credits left to that key, or `nil` for a
key that carries no budget or that the identity does not have. The network
read runs on the SDK's query queue, so awaiting it does not hold the caller's
actor.

## Signing a transition an app built

An app that cannot sign a state transition itself hands the wallet the unsigned
one (App Connect `dashpay://sign`). Three calls on `ManagedPlatformWallet`:

```swift
let review = try await wallet.reviewAppTransition(st, signer: signer)
// show review.summary and review.signingKey, ask the user, then
let signed = try await wallet.signAppTransition(
    st,
    expectedKeyId: review.signingKey.id,
    expectedHash: review.transitionHash,
    signer: signer
)
// store signed.signedBytes before the first submission, then
let outcome = try await wallet.submitAppTransition(signed.signedBytes, mayHaveBeenSent: false)
```

`reviewAppTransition` signs and sends nothing. It throws `AppTransitionError`
for a transition the wallet cannot sign as given. When `summary.complete` is
`false`, render its `details` before approval, and for a `.batch` the `details`
of each row: a change can be described only there. `signAppTransition` runs the
same checks and signs with the reviewed key or throws `.keyChanged`. Other bytes
than the reviewed ones throw `.invalid`.

`submitAppTransition` sends exactly those bytes. Pass `mayHaveBeenSent: true`
unless it is known to be their first submission. `.pending` means a copy may
have landed: submit the same bytes again later, and never sign the transition a
second time. Once a copy may have reached a node, every other outcome rests on a
proof: that the transition executed, or that a block holds these exact bytes with
an error. After a confirmed identity update, call `refreshIdentity(identityId:)`,
and again if it throws: the wallet's own copy does not follow by itself.

## BIP-39 passphrase

A wallet can be created with a BIP-39 passphrase (the "25th word"). The
passphrase is part of the seed, so the same phrase with a passphrase is a
different wallet with a different id. Rust does not keep it: the app stores it
in the Keychain beside the mnemonic, and every `MnemonicResolver` hands it to
Rust together with the mnemonic.

```swift
let walletId = try Mnemonic.walletId(for: mnemonic, passphrase: passphrase, network: .testnet)
try WalletStorage().storeMnemonic(mnemonic, passphrase: passphrase, for: walletId)
let wallet = try await manager.createWallet(
    mnemonic: mnemonic, passphrase: passphrase, network: .testnet)
```

`nil` and `""` mean no passphrase and behave as before. A wallet stored
without one needs no migration. A wallet whose passphrase should be in the
Keychain and is missing or unreadable derives nothing from the mnemonic,
instead of deriving the keys of the wallet without it. Signing that needs
such a derivation fails; an identity private key already stored in the
Keychain still signs. Which passphrases are accepted (fewer than 1024 UTF-8
bytes) is checked in Rust.

## State transition watch

The manager runs an event subscription of its own (protocol version 16), the state transition
watch, that wakes the platform address and DashPay sync coordinators on a match, so their
timers are only a backstop while it streams. Rust decides what it subscribes to and when it
runs; the coordinators start it when their loops start.

- `try manager.isStateTransitionWatchRunning()`: whether the watch's thread runs.
- `try manager.isStateTransitionWatchStreaming()`: whether a working stream covers at least
  one running coordinator.
- `try manager.setStreamPlatformAddresses(_:)` and `try manager.streamsPlatformAddresses()`:
  whether the watch streams the wallets' platform addresses too, so platform address sync runs
  on a match. Off by default on every new manager: an app that keeps the choice sets it again
  each time it creates one (SwiftExampleApp does this in `WalletManagerStore.activate`).

Privacy: with platform addresses streamed, the subscription names every address a wallet has
derived, used or not, in one request to each node it streams from, for as long as it runs, so
those nodes learn which addresses belong together. Platform address sync on its own reads
balances in chunks of the address tree that hide each address among others. A transition that
failed is never streamed, though it can still change a balance; the backstop pass shows it.

For subscriptions of an app's own, see "Event Subscriptions" in the package README
(`SDK.subscribeToEvents`).

## See Also

- [SwiftExampleApp Integration](../../../SwiftExampleApp/SwiftExampleApp/Services/DashPayService.swift) - Real-world usage example
- [Unit Tests](../../../SwiftTests/SwiftDashSDKTests/PlatformWalletTests.swift) - Comprehensive test examples
- [Integration Tests](../../../SwiftTests/SwiftDashSDKTests/PlatformWalletIntegrationTests.swift) - Full workflow examples
