# Shielded Payments

A shielded payment pays the shielded address a profile publishes. The money moves inside
Platform's shielded pool, so the chain does not record who was paid. When the payer spends
funds that are already in the pool, the payer and the amount stay off the record as well.

The address is in the profile for everyone to read, like the public one. What differs is
that payments to it cannot be seen: an observer knows the name accepts shielded payments
and learns nothing about whether, when or how much it is paid. For most users this is the
right default.

This is the payment the reference wallets call a shielded tip.

## What it takes

A shielded payment is a Platform state transition that carries a zero-knowledge proof, so
it needs more than the lookup:

- **Funds in the shielded pool**, counted in credits (1,000 credits are one duff). They get
  there by shielding: from a Core asset lock, from an identity's balance or from a Platform
  address.
- **The Orchard prover.** The Rust, Swift and Kotlin SDKs include it. The JavaScript SDK
  does not: it reads the pool and cannot build a shielded transition. A JavaScript wallet
  makes shielded payments through a native module on the Swift and Kotlin SDKs (in React
  Native, [`@dashevo/react-native-sdk`](react-native.md)), or through the C interface.
- **A synced shielded wallet**, when it spends from the pool: the wallet scans the pool's
  notes with its viewing key to know what it holds.

Building a proof takes tens of seconds on a phone. Run it off the main thread and show
progress.

## The address

`shieldedAddress` is 43 bytes, a raw Orchard address: an 11-byte diversifier followed by a
32-byte transmission key.

The network checks only that the field is 43 bytes. Not every 43-byte value is an address,
so decode it before paying and treat a value that does not decode as absent. The SDKs do
this when they resolve a recipient. As text, a shielded address is bech32m with the prefix
`dash` on mainnet and `tdash` elsewhere, and begins `dash1z` or `tdash1z`. This text form is
Dash's own: it is not a Zcash unified address.

## Pay a name from the shielded pool

The Swift and Kotlin SDKs make the payment in three calls. They hold the rules that protect
the user, so a wallet built on them shows what they return and decides nothing itself.

1. **Parse the amount.** `parseShieldedTipAmount(text)` turns what the user typed, in DASH,
   into credits. Show the parsed amount in the confirmation, not the typed text.
2. **Review.** `reviewShieldedTip(walletId, source, username)` resolves the name and reads
   the profile, both with proof, and returns, for the account that will pay (`source`, as
   for the send):
   - `recipient`: the identity id and the 43-byte address;
   - `change`, against the recipient this payer last confirmed for this name: `new` when
     there is none, `unchanged`, `changed(previous)` when the name now points at another
     identity or publishes another address (`previous` can also be one an earlier tip may
     have paid, which does not prove it was), or `maybePaid(recipient)` when an earlier tip
     to the name may have been paid and the wallet can no longer tell whether it was (its
     saved transfer is gone without its outcome being known). The SDK confirms a recipient once
     the tip to it executed, whether the send saw it or a later shielded sync did, also
     after the app was stopped; a tip that could not execute leaves the recipient on file
     as it was. For `maybePaid`, show that the earlier tip may have gone and send again
     only if the user confirms;
   - `unresolved`: an earlier payment to this recipient may still execute, so a send now
     would be refused.

   Show the recipient, and show a change plainly.
3. **Send.** `sendShieldedTip(walletId, source, username, expectedRecipient, amount, memo)`
   takes the reviewed recipient back unchanged. It resolves the name once more and refuses
   if the recipient differs from the one the user saw, so nothing can redirect the payment
   between the two calls. `source` is the shielded account that pays: an identity's own
   account, or an account by number. Swift also takes a `resolver:` that gives the call
   the wallet's seed.

Before the first payment in a session the wallet binds its shielded accounts
(`bindShielded`) and lets the shielded sync run.

When the payment starts from a saved contact, pass the contact's identity id to both calls.
If the contact's name now belongs to someone else, the SDK refuses with a recipient
mismatch (`shieldedTipRecipientMismatch`) and sends nothing.

Three more refusals have their own error, so a wallet can say what is wrong with the name.
Nothing was sent in any of them, and repeating the same call does not help until the name
or its profile changes:

- `shieldedTipNameNotFound`: the name does not exist.
- `shieldedTipNoShieldedAddress`: no valid shielded address is published for the name. Its
  identity has no DashPay profile, or the profile carries none.
- `shieldedTipRecipientChanged`, from the send only: the name now resolves to another
  identity or another address than the user reviewed. Review again.

A lookup that failed is none of these: it arrives as another error, and says nothing about
the name.

A memo is optional: up to 32 bytes of UTF-8 text, readable only by the two parties.

The full call signatures, the balance states to show and every error are in the
[Swift doc comments](https://github.com/dashpay/platform/blob/v5.2-dev/packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerShieldedTips.swift)
and the
[Kotlin guide](https://github.com/dashpay/platform/blob/v5.2-dev/packages/kotlin-sdk/README.md#shielded-tips). In Rust the same three steps are `PlatformWallet::review_shielded_tip` and
`PlatformWallet::send_shielded_tip` in the `platform-wallet` crate, with
`resolve_shielded_tip` for the lookup alone.

### Outcomes that are not failures

Two results mean the payment may still happen. Treat them as pending, never as failed:

- **The spend is unconfirmed** (`shieldedSpendUnconfirmed`, and the broadcast variants named
  in the SDK guides). The payment may have left the wallet and may still execute. Do not
  send it again. It stays pending until a shielded sync sees it execute, or until the
  wallet releases its notes because it can no longer execute (its anchor was pruned). That
  can take more than one sync.
- **A payment to this recipient is pending** (`shieldedTipPending`). This call sent nothing,
  because an earlier payment to the same recipient is unresolved. That earlier payment may
  be the same one, submitted twice. Wait for a sync to settle it, and send again only when
  the earlier payment is known to have failed.

Every other error means the call sent nothing.

## Get funds into the pool

A wallet that holds only Core funds shields some first. Each of these is one call in the
Swift and Kotlin SDKs:

| From | Call | Notes |
|---|---|---|
| Core funds | `shieldedFundFromAssetLock` | Locks Dash on Core and credits a shielded address. Needs no identity |
| An identity's credits | `shieldedShieldFromIdentity` | From protocol version 14 |
| A Platform address | `shieldedShield` | Credits held at a Platform address |

`shieldedFundFromAssetLock` takes the address to credit. Pointing it at the wallet's own
address fills the wallet's shielded balance, from which later payments are fully private.
Pointing it at a recipient's address pays them in one step from Core funds, with no shielded
balance and no shielded sync on the payer's side. The call takes the lock's value, not
the amount the recipient gets: the recipient receives the value less the shielding fee,
priced when the funds are shielded. Lock the amount to pay plus the fee from the current
quote, and show the user what leaves the wallet and what the recipient should get. The
second is an estimate: if the network moves to a new fee schedule while the lock confirms,
the SDK prices the fee again and the recipient's amount moves with it. That one-step
payment hides the recipient and nothing else: the asset lock is a Core transaction, so its
amount and the coins that funded it are public. The review and the pending-payment checks above belong to the tip
calls, so a wallet that pays this way resolves, checks and compares the recipient itself.

How shielded fees are computed is in
[Shielded Transaction Fees](../fees/shielded-fees.md).

## Receive shielded payments

To be paid this way, the wallet's user publishes a shielded address in their profile
(see [Giving Your Users a Username](receiving.md)) and the wallet scans for it:

- **Use an address kept for this purpose.** The contract asks for a dedicated account. The
  reference wallets derive one shielded account per identity and publish its default
  address: `prepareShieldedIdentityAddress` returns the 43 bytes to publish and adds the
  account to the wallet's scan. A wallet that only receives still sets up its shielded
  wallet first (`configureShielded`, then `bindShielded`); without that the call refuses
  with `ShieldedNotBound`. In Kotlin it is
  `prepareShieldedIdentityAddress(walletId, identityId)`, and in Swift
  `prepareShieldedIdentityAddress(walletId:identityId:resolver:)`, with the `resolver` that
  gives the call the wallet's seed. Any valid Orchard address the wallet
  can spend from may be published; the dedicated account is the wallets' convention, not a
  rule of the network.
- **Keep scanning it.** A payment arrives as a note the wallet finds in its shielded sync.
  Nothing announces it. If the user changes the published address, keep scanning the old
  account: payers may hold the earlier address.
- **The payer is not identified.** A shielded payment to the profile address carries no
  sender. A wallet that needs to tell payers apart gives each of them their own address,
  which is what a [contact](contacts.md#a-shielded-address-for-one-contact) does.

One limit applies to identities created at protocol version 16. The Rust wallet proves
that an identity is the wallet's by its classical master key, which such an identity does
not have, and it publishes one of its own shielded addresses only from the identity's
dedicated account. Until that is changed
([#6651](https://github.com/dashpay/platform/issues/6651)),
`prepareShieldedIdentityAddress` refuses such an identity, so a wallet built on the Swift
or Kotlin SDK cannot publish a shielded address for it. A wallet that writes the profile
with its own code is not bound by this: the network takes any 43-byte value.
