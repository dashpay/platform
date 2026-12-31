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
never hands the same address to two contacts, so it can also tell whose address was paid,
which a payment to the profile's shielded address cannot. That is not proof of who paid:
whoever has learned the address can pay it. `receivedShieldedPayments` lists each payment with
its contact ([Show what an identity received](shielded-payments.md#show-what-an-identity-received)).

The Rust wallet adds the address by itself, also in the first request of an identity that was
just registered or found. It leaves the field out only for a wallet with no shielded side, for
an identity the wallet's recovery phrase does not prove to be its own, and on a network whose
contract does not have the field, or where the user
[asks for a request without one](#a-request-without-a-shielded-address-on-purpose). If it
cannot make an address the request should carry, it refuses the request and sends nothing.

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
| Send a request | `sendContactRequest(senderIdentityId:recipientIdentityId:intent:...)` | `sendContactRequest(senderIdentityId, recipientIdentityId, intent, ...)` |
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

#### Sending a request again

The sends of a `contactRequest` and of a `privateContactRequest` take an `intent`, which is
the user's to say, and give an outcome (`ContactRequestIntent` and `ContactRequestOutcome`,
in Rust, Swift, Kotlin and React Native):

| Intent | A request from this identity to the contact exists | None exists |
|---|---|---|
| `first` | Nothing is published or paid: the outcome is `alreadySent`, with that request (React Native gives the outcome alone) | It is sent |
| `again` | Another one is sent, and paid for each time. Where the wallet finds one that it did not know of when the call was made, that one is the answer, as `alreadySent`, and nothing is paid | It is sent |

- The wallet reads, with a proof, what the identity sent before it decides. So `first` also
  finds a request that another device with the same phrase sent, whichever type it has. Where
  that cannot be read the call fails as not sent, and nothing is paid on a guess.
- Two devices with the same phrase that send privately at about the same time can both pay: a
  device cannot see the other one's request before it is on Platform, and proving a payment
  takes a minute or two.
- Of two calls of one wallet that overlap at most one is paid. The other one is refused, or answered with
  the request the first one sent. `again` is answered the same way with a request that was
  sent after the wallet last knew of one.
- Once a request between the two went privately, in either direction, the next one goes privately
  too: a public one is refused, as it would show that the two are connected.
- Use `first` where a user adds a contact. Offer `again` as a button of its own, with its
  price, for a contact whose payments do not arrive.
- A repeated request carries the same Core key as the one before it, so the contact gets no
  new Dash addresses. Only the shielded address in it is new.
- The contact replaces the earlier request with the repeated one. A request without a shielded
  address would take away the one an earlier public request gave them. So such a repeat is
  refused, with nothing sent, while the wallet's shielded side is not bound, and in a build
  without one.
- While another request to the contact is being sent or may still land, neither intent is
  answered with an older one: the call is refused, and a sync settles the other request.
- In Rust, a private send takes what `ask_for_private_contact_request` gave. Call that as soon
  as the user asked, before waiting for the wallet's seed: a request sent during that wait is
  then the answer, and not paid for again. The C interface does it before it asks the host for
  the mnemonic.
- One case is refused instead of answered: a private send that finds that a public request, whose
  outcome was open and which the caller does not know to have arrived, is on Platform. It gives
  wallet code 131 (`PublicContactRequestAlreadyDelivered`), with nothing sent or paid, as the two
  identities are linked on chain already. Tell the user; `again` then sends a private one as well.

Before version 5.2 these calls had no `intent` and sent and paid again each time.

#### When a request goes out without a shielded address

The wallet puts [a shielded address for the contact](#a-shielded-address-for-one-contact) in every
`contactRequest` and `privateContactRequest` it can, in a reply too. Where it cannot, the request
is sent all the same, and the result says why. The contact then has no address of the sender's to
pay them at privately. In Rust it is `missing_shielded_address` of `ContactRequestOutcome::Sent`
and of `AcceptedContactRequest`, in Swift and Kotlin `missingShieldedAddress` of the outcome of a
send and of what an accept returns, and in React Native `missingShieldedAddress` of what either
resolves with. It is empty where the request carries the address, and where
the call sent nothing because it found an earlier request.

| Reason | Meaning | Tell the user? |
|---|---|---|
| Network does not carry it | The network's contact requests have no field for it yet | No |
| Built without shielded | The library has no shielded support | No |
| Shielded not set up | The wallet's shielded side was not bound when the request was sent. A request sent again after it is can carry the address | Yes |
| Identity not proved | The wallet's seed derives none of the identity's master keys at the index the wallet holds it at. Finding the identity again helps where that index is wrong | Yes |
| Identity changed | The identity moved to another index in the wallet while the address was derived. A request sent again carries the address | Yes |
| No shielded account | The identity's index is past the ones that have a shielded account | Yes |
| Not wanted | The caller [asked for none](#a-request-without-a-shielded-address-on-purpose) | No |

Rust decides the last column and gives it with the reason (`is_expected`, `isExpected`): do not
derive it from the reason. The reason names no identity, key or account.

A request through a key exchange always carries the address. It is refused where there is none.

#### A request without a shielded address on purpose

A user who does not want a contact to pay them at a shielded address can say so for each request.
The older sends and the accepts with an older reply take the choice: `ShieldedAddressChoice` in
Rust, Swift and Kotlin (`Give` or `LeaveOut`) and `shieldedAddress` in React Native (`give` or
`leaveOut`). The default gives one. The example apps show it as **Don't allow shielded payments**.

- It is for that request alone. The wallet does not keep it: the next request, also one sent
  again, gives an address unless the caller says otherwise.
- It takes nothing back from a contact who read an address before, or who reads the one on the
  user's profile: whoever has an address can pay it.
- With `again` it replaces an earlier public request that gave an address. Without the choice
  such a repeat is refused, as it would take the address away by accident.
- A request through a key exchange has no such choice: the address is how the contact pays. An app
  that learns only after the tap that the contact is reached that way says so and sends nothing.
- The automatic answer to a request from a contact code gives an address.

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

### What a sender puts into a `privateContactRequestV2`

Every wallet of one recovery phrase has to compute the values below the same way. A wallet
restored from the phrase knows which requests it sent, and to which account they lead, by
these rules alone. Rust code calls `platform_encryption::ContactRequestV2Keys`, and for the
addresses `dpp::identity::dashpay_address_roots::derive_dashpay_address_roots`.

In the formulas, `H` is SHA-256, `HMAC(key, message)` is HMAC-SHA256, `||` is concatenation,
and an identity ID is its 32 raw bytes. Labels are ASCII, with no length and no terminator.
`R` is the sender recovery secret of the identity, the 32-byte private key at
`m/9'/coin_type'/5'/8'/identity_index'`
([Sender recovery](https://github.com/dashpay/platform/blob/v5.2-dev/docs/protocol/key-exchange.md#sender-recovery)).
It stays in the signer: a wallet needs the two keys derived from it, not `R`.

**The addresses** (`addressRoots`) are 16 Core addresses the contact is to pay the sender at,
each given by its 32-byte script tree root. The request of version *v* carries those at the
indexes 16*v* to 16*v* + 15, in that order. So versions 0 to 15 use the indexes 0 to 255, and
no two requests to one contact share an address.

Each address has two keys, both from the wallet's hardened tree
([dashpay/dips#206](https://github.com/dashpay/dips/pull/206)), at

```text
m/9'/coin_type'/15'/account'/key_type'/own identity ID'/contact's identity ID'/index'
```

- `key_type` is 5 for the ML-DSA-65 key and 8 for the SLH-DSA-SHA2-128s key. `account` is the
  account number below. The two identity IDs are 256-bit children.
- The root is that of a script tree of two leaves
  ([dashpay/dips#202](https://github.com/dashpay/dips/pull/202)), one for each key. Either
  leaf alone can spend the output. So if one of the two schemes is broken, the output is safe
  only once consensus refuses that scheme, and the other leaf keeps it spendable then.
- The path has no level for the form of the address. So a key at it goes into this tree of
  two leaves and into no other address.
- The tree has no extended public key, so only a wallet with its seed can derive the roots.

**Nobody may pay such an address yet.** Until Core activates the output type, anyone can
spend an output to it, whatever keys it names. Wallets refuse to pay every root until then. A
root of 32 zero bytes is never paid: requests written before wallets derived addresses carry
16 of them. Such a request is valid, and gives no Core address.

**The account reference** (`accountReference`, a 32-bit integer) carries the request's
version in clear and the sender's account number masked:

```text
key   = H("Dash/DashPay/v2/account-reference" || R)
mask  = the last 4 bytes of HMAC(key, recipient ID || H(addressRoots)), big endian,
        shifted right by 4
value = (version << 28) | (account number XOR mask)
```

- `recipient ID` is the contact the request goes to. `addressRoots` are the 16 roots in
  order, 512 bytes, also when they are zeros. A wallet derives them first. Each version has
  its own, so the masked part changes with the version too.
- The account number is 0: a wallet uses one DashPay account per identity today.
- The version is 0 for the first request to a contact and one more for each later one, so a
  sender can send one contact 16 requests, versions 0 to 15. What follows the sixteenth is
  not decided, and a wallet refuses to send it.
- A later version is a new request only if the user asked for it after they were told of the
  one before it. When a payment ends with no known outcome, or the app is ended while it is
  paid for, and the user asks again, the two are one wish. So a wallet reads its own requests
  before it pays. If it finds a later one that it has not told the user of, or found one since
  it last told them, that is the answer, and it pays for nothing. While one it paid for may
  still land, it refuses and sends none.
  The same goes for one that another device of the same phrase sent: the user is told that it
  is sent already, and pays for a new one by asking again.
- "Reads its own requests" means all of them: every exchange up to a block, every bucket the two
  have an exchange in up to that block, and each request found there told to be its own or
  not. An entry in a later block than the exchanges are read to cannot be judged yet, so a
  wallet that meets one reads once more, at or above that entry's block. Until nothing is
  left it sends nothing to that contact, of any type.
- A wallet reads for all of its contacts at once, and one request of one contact is enough for
  it not to be done. What an app says then is that some requests may not be shown yet. It
  can go on: a send to a contact with whom something is left refuses by itself.

**The salt** of the entry (its bytes 16 to 31) is computed, not random. The other party
holds the exchange's secret too and can write an entry in the sender's direction, but it
cannot compute this value:

```text
key  = H("Dash/DashPay/v2/own-entry" || R)
salt = the first 16 bytes of
       HMAC(key, exchange ID || bucket || counter || H(payload))
```

- `bucket` is one byte and `counter` is 8 bytes, little endian: the ones in the entry's tag
  and key.
- `payload` is what the entry opens to, the encoded properties, without the version byte,
  the length or the padding.

A wallet that opens an entry in its own direction computes the salt from the payload as it
was opened, not from a request it encoded again. If the salt differs, the wallet did not
write the entry. It must ignore it: it is no sent request, no reply that accepts a contact,
and no new version. To everyone else the salt looks random.

The same request sealed again for the same counter gives the same entry, which readers
ignore as a copy. This is the one exception to the rule that every entry takes fresh random
bytes.

**The shielded address** (`shieldedAddress`) is derived as for the older requests
(`platform_encryption::shielded_contact_index`), at 2^32 plus the account reference instead
of the account reference. So a request of this type never gives a contact an address that an
older request gave it.

These formulas have not been reviewed by a cryptographer. Neither have those of the contact code
[below](#the-contact-code).

#### Test vectors

The addresses, for the recovery phrase "abandon" × 11 + "about" without a passphrase, the own
identity ID 32 × `0x11`, the contact's 32 × `0x22`, mainnet and account 0:

| Value | Result |
|---|---|
| Root at index 0 | `0d084fab5f8958d59a4f4c787f6a87ff1fd9ed8ad0e3ad9ca71a7c60ab9a7f47` |
| Root at index 15 | `6cc57d3f897464b8a0600990c003051897cdb8857595eaf3d477acad56eabd58` |
| Root at index 16 | `42fd9a8c7569f0dd1872715a8f82f5e4cd16bd4eb06076403b968cd380e321f1` |
| Root at index 255 | `0de33c711b4b30c6bdfb0fc44fd7ea182c9396e438d748ad7a5353aceefdbacb` |
| Root at index 0, the two identity IDs swapped | `fb80c86a2c6092af8729e97130554c3f40176e758c3d74c9bd0d08fa3de924c9` |
| Root at index 17, testnet, account 3 | `e614ba6cd68438e54e5f154696cfa75501c6d6626b45573bcec27f10acb1e672` |
| SHA-256 of the 512 bytes of version 0 | `1518f065c22e09cf51e2ca6ea6825b739f76527acfded092988562a643b8656f` |
| SHA-256 of the 512 bytes of version 1 | `27cec63846648b25c8da582a43c97fde7255debf96843d9f6dced4831382ee3f` |

The account reference and the salt:

`R` is 32 × `0x11`, the recipient ID 32 × `0x44`, the exchange ID 32 × `0x55` and the bucket
`0x37`. The payload is the 64 bytes `0x00` to `0x3f`, a stand-in and not a real request.
"Real" roots are 32 × (`0xa0` + *i*) for root *i*, from 0: stand-ins too, not derived.

| Value | Result |
|---|---|
| Account reference key | `a4882b166b14e0e12b778370b416ef06dc11e9edbed2f81b449a737832543cf9` |
| Mask, zero roots | `0x0000e3d9` |
| Mask, real roots | `0x0aa9a520` |
| Account reference, zero roots, version 0, account 0 | `0x0000e3d9` |
| Account reference, zero roots, version 1, account 0 | `0x1000e3d9` |
| Account reference, zero roots, version 2, account 5 | `0x2000e3dc` |
| Account reference, real roots, version 0, account 0 | `0x0aa9a520` |
| Account reference, real roots, version 15, account 0 | `0xfaa9a520` |
| Own entry key | `841020bd04eb62eb1b498d5103bd3b46632559791fabc69aaf49029407744967` |
| SHA-256 of the payload | `fdeab9acf3710362bd2658cdc9a29e8f9c757fcf9811603a8c447cd1d9151108` |
| Salt, counter 0 | `058dfb4001d240b0fc71f9880c4073d5` |
| Salt, counter 258 | `ff73b848c5f4ffac52b65d6636806a31` |

The leading zeros of the first mask are chance.

### The contact code

An identity shows a contact code, usually as a QR code, to be added as a contact:
`dash:?du=<username>&dapk=<key>`, where `<key>` is 38 bytes in base58. It is valid for one hour. The
wallet that scans it sends a request with a proof made from the key. The first byte of the key says
which kind of request it is for:

| First byte | The key | The proof | For |
|---|---|---|---|
| `0x00` | A secp256k1 private key (DIP-15) | A signature with it, 70 bytes | `contactRequest`, `privateContactRequest` |
| `0x80` | A key derived for the identity that shows the code | An HMAC with it, 38 bytes | `privateContactRequestV2` |

`P` is the private key at `m/9'/coin_type'/16'/expiry'/0'` of the wallet that shows the code, and
`expiry` the Unix time in seconds the code is valid until. The sender is who scanned the code, the
recipient who showed it:

```text
code key = HMAC(H("Dash/DashPay/v2/auto-accept-key" || P), recipient ID)
code     = 0x80 || expiry (4 bytes, big endian) || 0x20 || code key
proof    = 0x80 || expiry (4 bytes, big endian) || 0x20
           || HMAC(code key, "Dash/DashPay/v2/auto-accept" || sender ID || recipient ID
                             || account reference (4 bytes, little endian))
```

- A contact code belongs to the identity that showed it. A proof made from it verifies for no other
  identity.
- A code of the first kind holds the private key at `m/9'/coin_type'/16'/expiry'`, one step above
  `P`. It does not lead to `P`: a hardened child takes the chain code of its parent as well, which no
  code holds. A wallet must not give that chain code away, as in an extended key of that path.
- The account reference is that of the request the proof is in.
- The proof compares in constant time, and counts only in a request sent before the code expired, by
  the time of the block that holds the request.
- A proof shows that whoever made it had the code. It does not show who the sender is: that comes
  from the exchange the request is written under.
- An identity that can use key exchanges shows a code of the second kind. **A wallet built before
  5.2 refuses it** as an unsupported key type, before it reads a key. Any other identity shows the
  first kind.

The kind of key does not decide which kind of request is sent: the keys of the two identities and
what went between them before do. Where the two kinds differ, the request is sent without a proof.

A code names its owner by username. An app looks the name up, asks its user about that identity, and
gives it to the send through a key exchange. The wallet looks the name up again there, and sends and
pays nothing where it belongs to another identity by then.

**What the recipient sees.** A wallet records each code of the second kind on the device before it
shows it: which identity showed it, until when it is valid, and the code. A pending
`privateContactRequestV2` whose proof verifies for a recorded code of the identity it is to is told
apart from other requests, so that an app can show it first. It waits for the user like any other:
nothing is paid without a tap. A request without such a proof, or from a code this device has no
record of, is an ordinary one. That is so on another device of the same recovery phrase and after a
restore. A record is kept for 30 days after its code expired, for requests that were sent in time and
are read later.

The check values, for `P` 32 × `0x66`, the sender ID 32 × `0x22`, the recipient ID 32 × `0x44`,
the expiry 1798243200 and the account reference `0x0000e3d9`:

| Value | Result |
|---|---|
| Code key | `1ab4dbbcc63e510a0dfb074cfd7f589e51eb8425d67c504c4555747a163617c7` |
| Code | `806b2f038020` followed by the code key |
| Proof | `806b2f038020af9323d33c03a737da73b1b99dc3071d9b79fd468b5282d9a3cda1bcb1127e59` |
| Code key of the recipient ID 32 × `0x45` | `2c1c1e68694124c9d034dc36a4c34459a66119cbd38f64dc4d600302f079bdac` |

With `P` from the path, for the recovery phrase `abandon` × 11 and `about` without a passphrase, the
same recipient ID and expiry:

| Coin type | Code key |
|---|---|
| `5'` (mainnet) | `27a4d4692fb61d952baa92ccfee0d7ba0f29e5954fc2d6ab2a08d7015d88ad74` |
| `1'` (every other network) | `a7dc18b4354c963bd2ec45fb3a83b9ebb965812480b31c07a109f79b16f60414` |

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
- **One payment from the shielded pool, also for a first contact.** One transition can carry
  the exchange and the first request written under it, and the reference wallet sends them so.
  Later requests use the newest exchange between the two identities, whichever of them wrote
  it, whose recipient still holds the key it was written to, neither disabled nor expired.
  Only when there is none does the next request carry a new exchange too, and cost more. A
  wallet needs shielded funds to make or accept a contact this way, and an identity balance
  alone does not pay for it.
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
| Adding the classical pair to an identity that lacks it, such as one created at version 16, by identity update (`classical_dashpay_key_slot`, `platform_wallet_classical_dashpay_keys`) | In the Rust wallet, its C interface and the Swift, Kotlin and React Native SDKs. Not yet exposed to JavaScript |
| Writing a key exchange (`send_key_exchange`) | In the Rust wallet and the Swift SDK. Not yet exposed to Kotlin or JavaScript |
| Reading key exchanges and the `privateContactRequestV2` written under them (`sync_private_contact_requests_v2`) | In the Rust wallet and the Swift, Kotlin and React Native SDKs. Not yet exposed to JavaScript |
| Tracking a received `privateContactRequestV2` as a contact request, with the `shieldedAddress` it carries | In the Rust wallet and the Swift, Kotlin and React Native SDKs |
| Which kind of request an identity sends a contact now (`contact_request_route`) | In the Rust wallet, its C interface and the Swift, Kotlin and React Native SDKs. Not yet exposed to JavaScript |
| How the latest requests between two identities went, and whether another one can follow (`latest_contact_requests`) | In the Rust wallet, its C interface and the Swift, Kotlin and React Native SDKs. Not yet exposed to JavaScript. For many contacts at once (`latest_contact_requests_with`), and in a build without shielded support: in the Rust wallet, its C interface and JNI. Not yet in the Swift, Kotlin and React Native SDKs |
| Sending a first `privateContactRequestV2`, accepting a request with one, and sending another to give the contact a new shielded address (`send_private_contact_request_v2`, `accept_contact_request_v2`) | In the Rust wallet, its C interface and the Swift, Kotlin and React Native SDKs. Not yet exposed to JavaScript |
| The same in an app | SwiftExampleApp and KotlinExampleApp: Add Contact, a scanned contact code, the contact step of an invitation, Accept, and a new shielded address on the contact's page. A request from a scanned code carries the code's proof, and its owner accepts it with a tap. The React Native example app: Add contact, a pasted contact code, Accept, and a new shielded address on the contact's page |
| Showing a contact code for requests through a key exchange (`show_contact_code`) | In the Rust wallet, its C interface and the Swift, Kotlin and React Native SDKs, with its kind, its expiry and whether it is recorded (`showContactCode`). Not yet exposed to JavaScript |
| Sending a `privateContactRequestV2` with a proof from a scanned code, and telling the pending requests that came from a code (`send_private_contact_request_v2_from_code`, `requests_from_contact_code`) | In the Rust wallet, its C interface and the Swift, Kotlin and React Native SDKs. Not yet exposed to JavaScript |
| Paying `addressRoots` | Waits on Core: the output type they use is not active on mainnet or testnet ([dashpay/dips#202](https://github.com/dashpay/dips/pull/202)). Until it is, a client must not pay them, and the Rust SDK gives out none to pay (`private_contact_request_v2_root_to_pay`). A request's `shieldedAddress` does not wait for it |

The work is tracked in
[#6804](https://github.com/dashpay/platform/issues/6804).

### What to build now

- **Paying names at their published addresses is unaffected.** A wallet can ship public and
  shielded payments on protocol version 15 and carry them across the upgrade by updating
  its SDK.
- **A wallet that adds contacts on protocol version 15** builds the flow above. Its users'
  existing contacts keep working after the upgrade. An identity created after it adds the
  classical pair by an identity update, and then uses the same flow.
- **A wallet that has no contacts yet** and will ship after protocol version 16 can go
  straight to the key exchange flow, once the pieces marked as not built are in the SDK it
  uses. Until then, and for contacts it must pay on Core, it adds the classical pair and
  uses the flow above.
