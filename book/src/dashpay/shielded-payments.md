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

### After a transfer of unknown outcome, the wallet holds itself

A shielded transfer that ended unconfirmed holds its wallet until it is settled. The wallet
keeps this hold itself, from the record it saved before sending. An app shows it and keeps no
record of its own.

- **What is refused.** Another shielded transfer from the wallet, whoever it pays, and a payment
  into the pool (from Platform addresses, an identity or a Core asset lock) for the address the
  open transfer pays. Both fail with `shieldedTransferUnresolved` (code 133) and send nothing. A
  payment into the pool for an address of the wallet itself goes through; a shielded transfer to
  one does not.
- **How to show it.** Read the hold (`shielded_transfer_hold` in Rust,
  `platform_wallet_manager_shielded_transfer_hold` in C, `shieldedTransferHold` in Swift,
  Kotlin and React Native). It lists each open transfer with its recipient, amount, start time
  and history id. Read it again after a shielded sync and after every send.
- **What ends it.** The wallet's own proof does, with nothing to tap: a sync sees the transfer
  execute, or proves that it never can. The user can also release it
  (`release_shielded_transfer_hold`, `releaseShieldedTransferHold` in the three SDKs) after
  acknowledging that the transfer may have executed or may still. Ask for that only after a
  sync. A release cancels nothing, so a payment made after it can pay twice.
- **What does not end it.** A balance, a restart, or deleting the wallet. A wallet that is
  deleted and added again from its phrase is still held, so read the hold before a wallet is
  deleted and tell the user.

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

### Show what an identity received

The money of both kinds of payment, one to the profile's address and one to the address a
contact was given, is in the identity's own shielded account. That account is not part of the
wallet's shielded balance, and an ordinary shielded send does not spend from it, so a wallet has
to show it on its own:

- **The balance.** `shieldedIdentityBalance(walletId, identityId)` answers `unverified` until
  `prepareShieldedIdentityAddress` has proved in this session which account is the identity's,
  and `unavailable` until the account was scanned or restored. Neither means zero.
- **The payments.** `receivedShieldedPayments(walletId, identityId)` lists each payment with its
  credits, its note commitment, whether it was spent, and whom the address it was paid to was
  given to: a contact, a contact the wallet cannot name, or nobody in particular, as the profile's
  address. It reads local state only. Until `prepareShieldedIdentityAddress` has proved the
  account in this session (`isAccountProved`) it has the payments to a known contact's address
  only, so an empty list does not mean that nothing was received.

What the list does not say:

- **It names whom the address was given to, not who paid.** A contact can pass the address on.
- **The height is when the wallet saw the payment**, not when it was made. The payment is in that
  block or an earlier one, and a wallet restored later has another height for it.
- **A contact can be missing for a while.** After a start the wallet knows the address in the
  newest request it sent to each contact. The addresses of earlier requests sent through a key
  exchange are known once those requests were read again
  (`syncKeyExchangeContactRequests`). Of the older kinds of request only the newest is kept, so a
  payment to the address of an earlier one stays without a name. `isEveryContactKnown` says whether
  there is such a payment, also while the list leaves it out. While it is false, do not say that a
  contact paid nothing.

### Use what was received

A shielded spend draws from one account. To make the money part of the wallet's shielded
balance, plan a shielded transfer from the identity's account (`shieldedPlanSpend` with the
`account` the balance names, for all of it), show its amount and fee, and send it to the wallet's
own shielded address. That stays inside the pool. `movableCredits`, which comes with the list of
payments, is 0 when there is nothing to move or the fee would take all of it. An unshield or a withdrawal from that account
works too, and makes the amount and the destination public.

A payment that holds no more than the fee of a shielded transfer cannot be spent on its own. The
list marks each such payment and gives the fee. It can still be spent together with others that
the same identity received.

An identity a restored wallet finds after its shielded side was bound is watched from then on:
the search that finds it adds its account, and the next shielded sync finds what it was paid
before. For that the search needs the wallet's seed (its seed variants take one). Without a seed,
or when adding the account fails, the search still finds the identity, and the next bind adds the
account.

The Rust wallet publishes one of its own shielded addresses only from the identity's
dedicated account, after it has proved with the seed that the identity is the wallet's. This
works for identities created at protocol version 16 too, whose master key is post-quantum. A
wallet that writes the profile with its own code is not bound by this: the network takes any
43-byte value.
