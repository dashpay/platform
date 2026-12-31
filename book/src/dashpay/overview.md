# Integrating DashPay into a Wallet

DashPay lets a user pay a name instead of an address. This chapter is for a wallet that
already sends and receives Dash and wants to add that: what a name resolves to, the ways a
payment can reach it, what each way needs from the wallet, and which SDK call does each step.

It is written for a wallet that is not built on the reference wallet's code. Each page says
what the network stores and checks, so the same steps can be built on any of the SDKs or on
the wallet's own stack.

## The model

Three things are stored on Platform, and a wallet needs to tell them apart.

- **An identity** is the account. It has an id (32 bytes, shown in Base58), keys and a
  balance of credits that pays for what it writes.
- **A name** is a lookup. `alice.dash` points at an identity the way a domain name points at
  a server. A name can be transferred to another identity or given up, and an identity can
  hold several names.
- **A profile** is a document an identity publishes about itself: a display name, an avatar,
  and the addresses it accepts payment at.

A payment is made to an identity. The name is how the user finds it. A wallet that saves a
recipient saves the identity id and shows the name as its label, and it resolves the name
again before each payment (see [Usernames and Profiles](usernames-and-profiles.md)).

## Four ways to pay a name

| | Where the money moves | Address | Needs a contact first | What everyone can see |
|---|---|---|---|---|
| [Public payment](public-payments.md) | Core chain, or Platform credits | One address in the profile, the same for every payer | No | The payment, its amount, and that it pays this name |
| [Shielded payment](shielded-payments.md) | Platform's shielded pool | One shielded address in the profile, the same for every payer | No | The address in the profile. Not the payer, the amount or which payment reached it |
| [Contact payment](contacts.md) | Core chain | A new address for every payment, from a key only the two contacts hold | Yes, one request each way | That the two identities exchanged requests. Not which Core payments are theirs |
| [Contact shielded payment](contacts.md#a-shielded-address-for-one-contact) | Platform's shielded pool | A shielded address given to one contact only | Yes | Nothing about the payment or the address |

The first two need no relationship: anyone who can read the profile can pay. They are also
called tips. The last two are what DashPay contacts add: addresses that are not published.

A wallet does not have to build all four. Each stands alone, and they share only the first
step, resolving the name.

## What each one needs from the wallet

| To do this | The paying wallet needs | The receiving wallet needs |
|---|---|---|
| Public payment to a Core address | To read Platform (no identity, no credits) and to send an ordinary Core transaction | An identity, a name and a profile that publishes a Core address |
| Shielded payment | To read Platform, funds in the shielded pool, and the Orchard prover that the Rust, Swift and Kotlin SDKs carry | An identity, a name and a profile that publishes a shielded address it scans for |
| Contact payment | An identity with DashPay keys and credits, and a contact request in each direction | The same |

Reading Platform is free. Writing (creating an identity, registering a name, publishing a
profile, sending a contact request) is paid in credits from the identity; 1,000 credits are
one duff. A wallet that only pays names by their published Core address never holds credits.

The shortest integration is therefore the first row from the payer's side: resolve the name,
read the profile, send a Core payment to the address it publishes. It is a read and a send
the wallet already knows how to make. Letting the wallet's own users be paid by name is the
second step, and it is the one that needs an identity
(see [Giving Your Users a Username](receiving.md)).

## What each SDK covers

All SDKs are thin layers over the same Rust code, so behaviour is the same where a call
exists. They do not all expose the same calls yet.

| | JavaScript (`@dashevo/evo-sdk`) | Swift (`SwiftDashSDK`) | Kotlin (`dash-sdk-android`) | Rust (`dash-sdk`, `platform-wallet`) | React Native (`@dashevo/react-native-sdk`) |
|---|---|---|---|---|---|
| Resolve and search names | Yes | Yes | Yes | Yes | Yes |
| Read a profile | Yes, as a document query | Yes | Yes | Yes | Yes |
| Render the published addresses | Yes | Yes | Yes | Yes | Yes |
| Send a shielded payment | No: it has no Orchard prover. It can read the pool | Yes | Yes | Yes | Yes, through the Swift and Kotlin SDKs |
| Contact requests (protocol version 15) | Building blocks: key derivation, field encryption, document writes | Yes | Yes | Yes | Yes |
| Create an identity, register a name, publish a profile | Yes | Yes | Yes | Yes | [Yes](react-native.md#giving-the-user-a-username) |

A wallet in another language can bind the C interface the Swift SDK is built on
(`rs-sdk-ffi` and `platform-wallet-ffi`, whose headers `cbindgen` writes at build time). The
Kotlin SDK reaches the same Rust code through JNI (`rs-unified-sdk-jni`). A React Native
wallet uses `@dashevo/react-native-sdk`, a module over the Swift SDK on iOS and the Kotlin SDK
on Android.

Where to start with each:

- JavaScript: [Evo SDK Getting Started](../evo-sdk/getting-started.md).
- React Native: [React Native](react-native.md).
- Swift: the
  [Swift SDK README](https://github.com/dashpay/platform/blob/v5.2-dev/packages/swift-sdk/README.md).
- Kotlin: the
  [Kotlin SDK README](https://github.com/dashpay/platform/blob/v5.2-dev/packages/kotlin-sdk/README.md)
  and its
  [publishing notes](https://github.com/dashpay/platform/blob/v5.2-dev/packages/kotlin-sdk/PUBLISHING.md).
- Rust: the
  [Rust SDK README](https://github.com/dashpay/platform/blob/v5.2-dev/packages/rs-sdk/README.md).

## Protocol versions 15 and 16

Protocol version 15 arrives with Platform 5.1 and protocol version 16 with Platform 5.2.
Version 16 moves identities, Platform addresses and DashPay contacts to post-quantum
cryptography. For a DashPay integration it changes this:

| | Protocol version 15 | Protocol version 16 |
|---|---|---|
| DashPay contract | version 3 | version 4 |
| `corePaymentAddress` in a profile | 21 bytes | Unchanged |
| `shieldedAddress` in a profile | 43 bytes | Unchanged |
| Platform address in a profile | `platformPaymentAddress`, 21 bytes | `postQuantumPlatformPaymentAddress`, 33 bytes. An older `platformPaymentAddress` can stay in a profile and can no longer be paid |
| Keys of a new identity | Classical (secp256k1) | Post-quantum, with two keys for key exchanges |
| Contact requests | `contactRequest`, encrypted with a secp256k1 key exchange | A key exchange between the two identities, then `privateContactRequestV2`. The earlier types still take new requests, between identities that hold the secp256k1 pair |
| SDK that reads the network | 5.1 or later | 5.2 or later |

Three consequences for planning:

1. **Ship a 5.2 SDK before protocol version 16 activates on the network the wallet uses.**
   At version 16 the stored contracts are rewritten in a form a 5.1 SDK does not decode, so
   from that block a wallet still on 5.1 can no longer fetch a contract, and what needs one
   first, such as reading profiles or registering a name, fails. A 5.2 SDK is built to read a
   network at version 15 and at 16, so the update can ship ahead of the activation.
   [Updating Apps for Protocol Version 16](../sdk/protocol-version-16-upgrade.md) lists what
   stops working and how much time there is. The same applied one version earlier:
   see [Updating Apps for Protocol Version 15](../sdk/protocol-version-15-upgrade.md).
2. **Paying a name at its Core address or its shielded address is the same on both
   versions.** Only the SDK version has to move.
3. **Contacts change.** A new integration should plan its contact support against protocol
   version 16 and read [what is in place for it](contacts.md#protocol-version-16).

Do not build the network's version into the wallet. Read it:

```typescript
const status = await sdk.system.status();
const protocolVersion = status.toJSON().version.protocol.drive.current; // 15 or 16
```

## Testing

Build and test against testnet first. Names, profiles and payments work there as on
mainnet, with test funds, and every example in this chapter runs against it with
`EvoSDK.testnetTrusted()`.

A network runs one protocol version at a time, so what can be tested where follows the
status call above:

- Everything that is the same on both versions (resolving, reading profiles, public and
  shielded payments) can be tested on any network.
- What protocol version 16 adds (the six-key identity, post-quantum Platform addresses, key
  exchanges) can be tested only on a network that has activated it. Before testnet does,
  that is a local network built from the `v5.2-dev` branch
  (see [Getting Started](../getting-started.md) and
  [Networks and Environments](../evo-sdk/networks-and-environments.md)) or a devnet.

Test the upgrade as well as each side of it: a wallet built on a 5.2 SDK should be run
against a network at version 15 and against one at version 16 before it ships.

## Rules that protect funds

These apply to every page of this chapter.

- **Ask for proofs.** A name, a profile and an address must come from a proved response:
  an unproved one is whatever the answering node says, and it decides where the user's
  money goes. In JavaScript that means a trusted or a verified connection
  (see [Trusted and Verified Mode](../evo-sdk/trusted-mode.md)). The Rust, Swift and Kotlin
  SDKs verify proofs by default.
- **Resolve again before every payment, and compare.** If the name now resolves to another
  identity, or the profile publishes another address than the one the user last paid, show
  that and ask again before sending.
- **Check the bytes before paying.** Each address has an exact length and a type byte, given
  on the page for its kind. Refuse anything else. Never guess a network: render and check
  the address for the network the wallet is on.
- **Never send again because a result is unknown.** A payment whose broadcast was not
  confirmed may still execute. Each page says how its outcome is resolved.
