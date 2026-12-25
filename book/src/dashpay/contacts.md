# Contacts

A profile publishes one address for everyone. A contact gets addresses nobody else is given.
Two identities become contacts by exchanging requests, and each request hands the other side
a key from which it derives a new Core address for every payment.

This is the part of DashPay that needs an identity on the paying side too, and the part
that protocol version 16 changes. Read [Protocol version 16](#protocol-version-16) before
planning the work.

## What a contact gives

- **A new address for every payment.** No address is published and none is used twice, so
  the payments cannot be found from the name's profile, and no two of them share an
  address. This removes address reuse, not every link: Core transactions remain public, and
  a later transaction that spends a contact payment together with other coins can tie them
  together.
- **Payments the receiver can attribute.** Each contact pays addresses only they were given,
  so the receiving wallet knows who paid.
- **Optionally, a shielded address for one contact**, for payments that leave no trace.

What a contact costs: both sides need an identity with credits, each request is a paid
write, and the relationship has to exist before the first payment.

## How a contact is made (protocol version 15)

Call the two identities A and B.

1. **Both hold the DashPay key pair.** Each identity registers two keys of type
   `ECDSA_SECP256K1`, one with purpose `ENCRYPTION` and one with purpose `DECRYPTION`, at
   security level `MEDIUM`, bound to the DashPay contract's `contactRequest` document type.
   The reference wallets add the pair when they create an identity.
2. **A sends B a contact request.** It is a `contactRequest` document owned by A with
   `toUserId` set to B. It carries A's extended public key for this contact, encrypted so
   that only B reads it.
3. **B finds the request** by querying `contactRequest` documents whose `toUserId` is B,
   newest last, and decrypts the key.
4. **B answers with a request of its own**, owned by B with `toUserId` set to A, carrying
   B's key for this contact.

A request lets its recipient pay its sender: after step 2, B can pay A. After step 4 each
can pay the other, and the wallets show the contact as established. A wallet treats an
incoming request without an answer as pending, and its user accepts or ignores it.

Contact requests cannot be changed or deleted, and one identity can send another only one
request per account. Ignoring a request is local to the wallet: nothing is written.

### What the request holds

| Field | Holds |
|---|---|
| `toUserId` | The recipient identity. The network checks that it exists and is not the sender |
| `encryptedPublicKey` | 96 bytes: a 16-byte initialization vector and the AES-256-CBC ciphertext of the sender's 69-byte compact extended public key (parent fingerprint 4, chain code 32, public key 33) |
| `senderKeyIndex`, `recipientKeyIndex` | The ids of the two identity keys the shared secret was made from |
| `accountReference` | Which of the sender's accounts the key belongs to |
| `encryptedAccountLabel` | Optional. The sender's label for the account |
| `autoAcceptProof` | Optional. Lets the recipient's wallet accept without asking, when the sender scanned the recipient's QR code |
| `encryptedShieldedAddress` | Optional. A shielded address for this contact only |

The shared secret is an ECDH between the sender's `ENCRYPTION` key and the recipient's
`DECRYPTION` key. The extended public key is derived at
`m/9'/coin_type'/15'/account'/(sender id)/(recipient id)`, and the addresses the recipient
pays are its children, as P2PKH.

The byte-level recipe, with the checks the network makes, is in
[DashPay Contact Requests](../evo-sdk/dashpay-contact-requests.md). Two details break
interoperability when they are wrong: the plaintext is the 69-byte compact form and not
the key's full serialization (107 bytes in the DIP-14 form this key takes), and the two key
ids must name keys of the right purpose.

### Paying a contact

The payer derives the next unused address from the key the contact sent, and sends a
normal Core transaction to it.

- **Never pay the same address twice.** Take the next index for every payment, and treat an
  address as used from the moment a payment to it is broadcast.
- **Keep a gap of 10.** The reference wallets watch 10 addresses past the last one they saw
  used, for each contact, as DIP-15 recommends. A payer that skips further than that pays
  an address the receiver is not watching.
- **The receiver watches each contact's addresses** like any other account of the wallet,
  and labels an incoming payment with the contact whose key the address came from.

### A shielded address for one contact

A request can also carry `encryptedShieldedAddress`: a shielded address the sender derives
for this contact alone, encrypted with the same shared secret. The contact pays it from the
shielded pool with an ordinary shielded transfer to that address (`shieldedTransfer` in the
Swift and Kotlin SDKs, with the address read from the established contact). What a shielded
payment needs is described in [Shielded Payments](shielded-payments.md).

It gives the privacy of a shielded payment without publishing an address. The receiver
never hands the same address to two contacts, so it can also tell who paid, which a payment
to the profile's shielded address cannot.

### Requests nobody else can see

A `contactRequest` is a public document: its contents are encrypted, and that A sent B a
request is not. DashPay also has `privateContactRequest`, an entry of 589 bytes encrypted
to the recipient and paid for from the shielded pool, so no identity appears on chain.
Only the recipient learns that it exists, who sent it and what it holds. It carries the
same things as the public request, and the recipient finds it by trying its DashPay key on
the entries of the type.

### SDK calls

| Step | Swift (`ManagedPlatformWallet`) | Kotlin (`ManagedPlatformWallet.dashpay`) |
|---|---|---|
| Send a request | `sendContactRequest(senderIdentityId:recipientIdentityId:...)` | `sendContactRequest(senderIdentityId, recipientIdentityId, ...)` |
| Read requests | `syncContactRequests()` | `syncContactRequests()`, then `contacts(identityId)` |
| Accept | `acceptContactRequest(_:signer:)` | `acceptContactRequest(request, ...)` |
| Pay | `sendDashPayPayment(fromIdentityId:toContactIdentityId:amountDuffs:memo:)` | `sendPayment(fromIdentityId, toContactIdentityId, amountDuffs, ...)` |
| Get the next address only | `reserveDashPayPaymentAddress(fromIdentityId:toContactIdentityId:)` | `reservePaymentAddress(fromIdentityId, toContactIdentityId, coreSignerHandle)` |
| Private requests | `syncPrivateContactRequests` here; `sendPrivateContactRequest` and `acceptPrivateContactRequest` on `PlatformWalletManager` | `syncPrivateContactRequests` here; `sendPrivateContactRequest` and `acceptPrivateContactRequest` on `PlatformWalletManager` |

To accept an incoming request of either kind, both SDKs offer
`acceptContactRequestReplyingInKind` on `PlatformWalletManager`. It replies the way the
request came: privately, paid from a shielded account, to a private request without a
reply, and with a `contactRequest` otherwise. The SDK decides which reply a request takes,
so this is the accept a wallet calls.

Both SDKs keep contacts, their keys and the address indexes in the wallet's store and do
the encryption in Rust. In Rust the calls are on the `platform-wallet` crate's identity
wallet, over `dash_sdk::platform::dashpay`.

The JavaScript SDK has the pieces and no contact flow: `wallet.deriveKeyFromSeedWithExtendedPath`
derives the extended public key a request carries, at the path above,
`sdk.encryptedFor` encrypts and decrypts the fields, `sdk.documents` writes and queries
the documents, and `sdk.privateDocuments` seals and scans private requests. Publishing a
private request is a transition paid from the shielded pool, which needs the Orchard prover
the JavaScript SDK does not have, so the JavaScript seal is not enough to send one. A
JavaScript wallet that sends private requests does it through a native module on the Swift
or Kotlin SDK (in React Native, [`@dashevo/react-native-sdk`](react-native.md#contacts)),
whose `sendPrivateContactRequest` signs, seals and publishes the request in one call. A
JavaScript wallet that wants contacts keeps the contact list, the address indexes and the
gap itself.

`wallet.deriveDashpayContactKey` derives one payment key below that path (its
`addressIndex` is the last segment). Its `xpub` is one level too deep for a request: a
contact that derives addresses from it pays addresses the sender's wallet does not watch.

## Protocol version 16

Version 16 replaces the secp256k1 key exchange, which a quantum computer could undo for
every request recorded today, with a post-quantum one. The pieces:

- **A key exchange contract.** Two identities first establish one shared secret through an
  entry in the key exchange system contract. The entry is private: it names neither
  identity, and it is paid for from the shielded pool. One exchange serves the pair in both
  directions and for every application. The format is in the repository's
  [`docs/protocol/key-exchange.md`](https://github.com/dashpay/platform/blob/v5.2-dev/docs/protocol/key-exchange.md).
- **Two more identity keys.** An identity is written exchanges at an `ML_KEM_768_ECDH_P384`
  key with purpose `DECRYPTION`, and signs the ones it sends with an `ECDSA_P384` key with
  purpose `AUTHENTICATION` at the `MEDIUM` level, with no expiry. Both are bound to the key exchange
  contract's `keyExchange` type. The shared secret is post-quantum. The signature, which
  says who sent the exchange, is classical and 96 bytes; an exchange carries its block
  time, so one appended while P-384 holds stays proved. Once the evonodes turn the
  `KeyTypeEcdsaP384` [emergency switch](../architecture/emergency-switches.md) off, wallets
  refuse every exchange appended from that block's time on and keep the earlier ones. From version 16 the SDKs' key set for a new identity holds six keys,
  these two among them
  (see [Wallet Utilities](../evo-sdk/wallet-utilities.md#post-quantum-identity-keys)), and
  an identity created earlier adds them with an identity update.
- **A new request type.** `privateContactRequestV2` in DashPay version 4 is a private entry
  of 784 bytes, encrypted with a key from the exchange. Instead of an extended public key
  it carries `addressRoots`: 16 Core post-quantum addresses the recipient pays, plus the
  optional label, auto-accept proof and per-contact shielded address.

### What stays

- `contactRequest` and `privateContactRequest` are unchanged in DashPay version 4, and
  both still take new requests. They are the only contact requests that carry a key Core
  can pay today: a `privateContactRequestV2` carries post-quantum Core addresses, which
  Core does not pay yet. Contacts made before the upgrade keep working: the keys they
  exchanged still derive addresses, and paying them is a Core transaction.
- An identity that holds the classical pair keeps it, and the network still admits the
  pair by an identity update.
- Both older types exchange keys over secp256k1 alone, and a `contactRequest` names both
  identities on chain. A later protocol version is expected to close them to new requests
  once Core pays the new addresses. A wallet should not treat them as permanent.

### What changes for a wallet

- **New identities have no classical pair at creation.** Where the network has the key
  exchange contract, the reference wallets create identities with the six post-quantum
  keys, which fill an identity create, and refuse to add the secp256k1 pair at creation
  (`takesClassicalDashPayKeys` tells a host which applies). Such an identity holds no key a
  `contactRequest` or a `privateContactRequest` can be encrypted with or to until it adds
  the pair by an identity update. Without the pair its contacts are made through key
  exchanges.
- **Three request types.** An identity that holds the classical pair can still send a
  `contactRequest` or a `privateContactRequest` to one that holds it too, and a contact
  made that way can be paid on Core. A contact made with a `privateContactRequestV2` can be
  paid only at the shielded address it carries until Core pays `addressRoots`.
- **Which one the reference wallet sends.** `contact_request_route` answers for an identity
  and a contact, and an accept follows it too: an older type where DashPay takes it and both
  identities hold the classical pair, because only that gives a key Core can pay, and a key
  exchange otherwise.
- **A pair that used a key exchange stays with it.** A `privateContactRequestV2` ranks above
  every older request of the same sender, whenever each was sent. Block times cannot decide
  it: anyone can append an old `privateContactRequest` entry again, and a later block would
  then bring back a replaced key. So the wallet refuses to send an older type to a contact it
  knows it sent a `privateContactRequestV2`, which the contact would pass over. A wallet
  restored from its seed knows after it has read its requests
  (`sync_private_contact_requests_v2`).
- **One payment from the shielded pool, also for a first contact.** The first request to an
  identity goes out in one transition with the exchange it is written under: both land in one
  block or neither does, for one bundle's fee. Later requests to it are written under the same
  exchange. A wallet needs shielded funds to make or accept a contact this way, and an
  identity balance alone pays for neither.
- **The shielded address is what a contact pays for now.** The Core addresses below are not
  active, so the reference wallet writes 16 all-zero `addressRoots`, which no client may pay,
  and refuses to send a request without a `shieldedAddress`. Sending another request to the
  same contact is a rotation: it gives them a new address. Once Core has the output type, a
  wallet gives its contacts Core addresses the same way.
- **A request you sent is known by its address.** Both parties hold the exchange's secret, so
  either can write in either direction. The reference wallet takes an entry in its own
  direction as one it sent only when it carries the shielded address it derives for that
  contact, which is also how a wallet restored from its seed finds its sent requests. A
  contact can repeat an address it was given, so the request with the highest
  `accountReference` is the latest one, not the one appended last.
- **Sixteen addresses, not a key.** A payer pays the lowest of the 16 addresses it has seen
  no payment to, and once all 16 have been paid picks one at random for each payment. The
  receiver watches all 16 for as long as the contact lasts.

### What is in place

Protocol version 16 support for contacts is being built in the `v5.2-dev` branch. An
integrator should check the state of the SDK it targets. As this page is written:

| Piece | State |
|---|---|
| Key exchange contract and `privateContactRequestV2` type | In the protocol |
| Sealing and opening exchanges and requests (`dash_sdk::platform::key_exchange`, `dash_sdk::platform::dashpay`) | In the Rust SDK |
| The six-key identity set | In the Rust, JavaScript, Swift and Kotlin SDKs |
| Adding the classical pair to an identity that lacks it, such as one created at version 16, by identity update (`classical_dashpay_key_slot`, `platform_wallet_classical_dashpay_keys`) | In the Rust wallet and its C interface. Not yet exposed to Swift, Kotlin or JavaScript |
| Writing a key exchange (`send_key_exchange`) | In the Rust wallet and the Swift SDK. Not yet exposed to Kotlin or JavaScript |
| Reading key exchanges and the `privateContactRequestV2` written under them (`sync_private_contact_requests_v2`) | In the Rust wallet and the Swift and Kotlin SDKs. Not yet exposed to JavaScript |
| Tracking a received `privateContactRequestV2` as a contact request, with the `shieldedAddress` it carries | In the Rust wallet and the Swift and Kotlin SDKs |
| Sending and accepting with a `privateContactRequestV2`, sending one again to rotate, and sending from an auto-accept QR (`send_private_contact_request_v2`, `accept_contact_request_v2`) | In the Rust wallet and the Swift and Kotlin SDKs. Not yet exposed to React Native or JavaScript |
| Which request type an identity sends a contact now (`contact_request_route`) | In the Rust wallet and the Swift and Kotlin SDKs |
| Accepting on its own a request that carries a valid auto-accept proof | Not built yet for this type: the user accepts it |
| Paying `addressRoots` | Waits on Core: the output type they use is not active on mainnet or testnet ([dashpay/dips#202](https://github.com/dashpay/dips/pull/202)). Until it is, a client must not pay them. A request's `shieldedAddress` does not wait for it |

The work is tracked in
[#6804](https://github.com/dashpay/platform/issues/6804).

### What to build now

- **Paying names at their published addresses is unaffected.** A wallet can ship public and
  shielded payments on protocol version 15 and carry them across the upgrade by updating
  its SDK.
- **A wallet that adds contacts on protocol version 15** builds the flow above. Its users'
  existing contacts keep working after the upgrade, and identities created after it need
  the key exchange flow.
- **A wallet that has no contacts yet** and will ship after protocol version 16 can go
  straight to the key exchange flow, once the pieces marked as not built are in the SDK it
  uses.
