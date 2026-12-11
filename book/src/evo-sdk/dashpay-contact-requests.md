# DashPay Contact Requests

DashPay contact requests are `contactRequest` documents in the DashPay data
contract. The document links the sender identity to `toUserId` and carries the
sender's DIP-15 contact payment public key encrypted for the recipient.

From protocol version 16 a new contact request is a `contactRequestV2` document
instead, and `contactRequest` takes no new document: see
[Contact requests from protocol version 16](#contact-requests-from-protocol-version-16).
The requests already stored stay as this page describes them.

The Evo SDK exposes the DIP-15 derivation primitive through
`wallet.deriveDashpayContactKey`. Applications still need to encrypt the
derived contact xpub before submitting the document.

## Document fields

The `contactRequest` document requires these fields:

```typescript
type DashpayContactRequestDocument = {
  $createdAt: number;
  $createdAtCoreBlockHeight: number;
  toUserId: Uint8Array;
  encryptedPublicKey: Uint8Array;
  senderKeyIndex: number;
  recipientKeyIndex: number;
  accountReference: number;
};
```

The current DashPay contract schema requires the system field
`$createdAtCoreBlockHeight`. Older external references may use
`coreHeightCreatedAt`; do not submit that name to the current contract.

`encryptedPublicKey` is exactly 96 bytes:

- 16 bytes: AES-CBC initialization vector
- 80 bytes: AES-CBC ciphertext for the sender's 69-byte compact contact xpub

The compact xpub is the parent fingerprint (4 bytes), chain code (32 bytes)
and public key (33 bytes), without the version, depth and child number of a
full 78-byte BIP32 serialization. Receivers, including the reference mobile
wallets and the Rust, Swift and Kotlin SDKs, refuse any other plaintext
length. Both 69 and 78 bytes pad to the same 80-byte ciphertext, so the
contract cannot catch the mistake: a request that encrypts the full 78 bytes
is stored on chain, and the recipient's wallet then drops it.

The sender derives the contact xpub from the sender identity, recipient
identity, account, and address index. The sender then encrypts that xpub with an
ECDH shared secret from the sender's identity encryption private key and the
recipient's identity decryption public key.

## What consensus checks

From protocol version 15 a contact request may also carry the optional
`encryptedShieldedAddress`: the sender's shielded payment address for this
contact, encrypted with the same shared secret. Wallets write it in 64 bytes:

- 16 bytes: AES-CBC initialization vector, drawn at random for this field
- 48 bytes: AES-CBC ciphertext of the 43-byte address (an 11-byte diversifier
  followed by a 32-byte transmission key)

That is the current encoding, not the only length the contract accepts: it
takes 64 or 80 bytes, the two lengths in its range that are an IV plus whole
blocks, and wallets keep 80 for a later encoding. A reader that cannot decode
a value ignores it instead of refusing the contact request. A sender gives
each contact a different address, so a payment that arrives on one is
attributed to that contact.

From protocol version 15 the DashPay contract (v3) states these checks in its
schema, and a contact request that fails one is refused (and the fee charged):

| Rule | Declared as | Error |
| --- | --- | --- |
| `toUserId` is not the sender | `distinctFrom: "$ownerId"` on `toUserId` | `DocumentPropertyNotDistinctError` (10419) |
| The recipient identity exists | `refersTo` of type `identity` on `toUserId` | `ReferencedEntityNotFoundError` (40120) |
| `encryptedPublicKey`, `encryptedAccountLabel` and `encryptedShieldedAddress` are a 16-byte IV plus whole 16-byte blocks | `encryptedFor` with scheme `ecdh-secp256k1-aes256-cbc` | `InvalidEncryptedPropertyShapeError` (10420) |

Up to protocol version 14 a data trigger made only the first two checks and
reported both as a `DataTriggerConditionError` (40500). Neither version checks
that the two key indexes name keys the identities hold, the purpose of those
keys, or that the bytes decrypt. Wallets and SDKs can read the encryption
recipe from the contract (`encrypted_properties()` in Rust).

## Contact requests from protocol version 16

The key exchange above rests on secp256k1 alone: whoever can recover a secp256k1
private key from its public key can read every contact request ever stored. From
protocol version 16 the key of a contact request comes from a key exchange that
combines ML-KEM-768 with ECDH on P-384, and the exchange is a document of its
own, in its own system contract:

- A **key exchange** is a `keyExchange` document of the key exchange contract
  (`8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu`). One identity writes it to
  another. It carries `kemCiphertext` (1137 bytes, a ciphertext to the other
  identity's `ML_KEM_768_ECDH_P384` key, which `recipientKeyIndex` names) and
  `senderRecovery` (60 bytes, the secret sealed to its writer). It establishes one
  secret between the two and says nothing about its use.
- A **contact request** is a `contactRequestV2` document of DashPay (v4). It
  names the exchange and is encrypted under a key derived from the exchange's
  secret. `contactRequest` takes no new document.

A first contact is therefore two documents and two state transitions, the
exchange and then the request: a batch holds one document transition. The answer
needs no second exchange. The other identity opens the ciphertext with its key,
which gives it the same secret, and names the same exchange in its own request.

`contactRequestV2` has these properties:

| Property | Required | Holds |
| --- | --- | --- |
| `toUserId` | yes | The recipient, as in `contactRequest` |
| `encryptedPublicKey` | yes | 96 bytes, as in `contactRequest`, under the request key |
| `accountReference` | yes | As in `contactRequest` |
| `encryptedAccountLabel` | no | 48 to 80 bytes, under the request key |
| `autoAcceptProof` | no | As in `contactRequest` |
| `encryptedShieldedAddress` | no | 64 to 80 bytes, under the request key |
| `keyExchangeId` | yes | The id of the key exchange between the two identities |

It has no `senderKeyIndex` and no `recipientKeyIndex`: the exchange names the
key, and whoever writes an exchange needs no key of its own. The type has the
four indices of `contactRequest` and its documents are never changed or deleted.

`contactRequest` stays in the contract, closed to new documents: its
`creationRestrictionMode` is 2 in DashPay v4, so from protocol version 16 a
create of one is refused (`DocumentCreationNotAllowedError`, 10416). The node
refuses it when it is submitted, so nothing is charged and the nonce is not
used; only a block that holds one anyway refuses it there, for a fee. Nothing
else of the type changes. Every request stored before protocol
version 16 reads back as it was written and is found by the same queries, and it
was already never changed or deleted. A wallet lists its contacts from both
document types, and sends `contactRequestV2`. Below protocol version 16 only
`contactRequest` exists, and it is created as before.

What consensus checks for a `contactRequestV2`:

| Rule | Declared as | Error |
| --- | --- | --- |
| `toUserId` is not the sender | `distinctFrom: "$ownerId"` on `toUserId` | `DocumentPropertyNotDistinctError` (10419) |
| The recipient identity exists | `refersTo` of type `identity` on `toUserId` | `ReferencedEntityNotFoundError` (40120) |
| `keyExchangeId` is present, and the type takes no key index | `required`, `additionalProperties` | `JsonSchemaError` (10101) |
| The exchange exists | `refersTo` of type `permanentDocument` on `keyExchangeId` | `ReferencedEntityNotFoundError` (40120) |
| The exchange is between the request's writer and its recipient, written by either | `where` on each of the reference's two operands | `ReferencedDocumentPropertyMismatchError` (40127) |
| The three encrypted properties are within their sizes | `minItems` and `maxItems` | `JsonSchemaError` (10101) |

The reference is what keeps a request from borrowing an exchange: a request to
Bob cannot name an exchange Alice made with Carol, nor one two other identities
made.

The rules a node checks from the request alone (10101 and 10419) refuse it when
it is submitted: nothing is charged and the nonce is not used. The references
(40120 and 40127) are checked against stored state in a block, and that refusal
is paid for and uses the nonce.

The three encrypted properties declare no `encryptedFor` in this type. The
keyword knows one scheme, `ecdh-secp256k1-aes256-cbc`, which is not how these
bytes are made, so nothing in the contract claims it is. One check goes with the
declaration: consensus does not hold these properties to an IV plus whole
blocks, only to their sizes. A value of another length within the sizes is
stored, and a reader fails on it as on any bytes that are no ciphertext.

Like every ciphertext, consensus does not check that an exchange's
`kemCiphertext` is a ciphertext for the key it names. It does check that the key
exists, is a DECRYPTION key and is bound to the `keyExchange` document type; it
does not check the key's type.

The unique index over the sender, the recipient and the account reference is
each type's own. A `contactRequestV2` to a contact does not collide with a
`contactRequest` stored to the same contact, which is how an existing contact is
requested again under the new encryption.

### The key of a request

`H` is SHA-256 and `||` is concatenation. The writer of a key exchange runs the
key encapsulation `id-MLKEM768-ECDH-P384-SHA3-256` of the IETF Composite ML-KEM
specification on the other identity's key, which gives `kemCiphertext` and a
32-byte secret `ss`. The other identity decapsulates `kemCiphertext` with its
private key and gets the same `ss`.

Every use of the secret has a key of its own. A use is a document type of some
contract, written by one of the two identities:

```text
key = H("Dash/KeyExchange/v1/use" || ss || exchange document id || contract id
        || u32le(len(document type)) || document type || writer id)
```

For a contact request the contract is DashPay, the document type is
`contactRequestV2` and the writer is the request's `$ownerId`. `key` is used
wherever DIP-15 uses the shared key of its key exchange: it encrypts
`encryptedPublicKey`, `encryptedAccountLabel` and `encryptedShieldedAddress`
exactly as before. The request Alice writes to Bob and the one Bob writes back
name the same exchange and have two keys, and a document of another contract
between the same two has a third.

The secret of an encapsulation is bound to the other identity's key and the
ciphertext and to nothing else, and the same key can be registered by more than
one identity. The exchange's id in the hash is what ties the key to this pair:
an exchange has one writer and one other identity, and consensus stores a
request only when it names an exchange between its own two.

A key encapsulation leaves its writer nothing to compute `ss` from again, so the
exchange carries it for the writer:

```text
rk             = H("Dash/KeyExchange/v1/recovery" || recovery secret || $ownerId || toUserId)
senderRecovery = nonce (12 bytes) || ChaCha20-Poly1305(rk, nonce, aad kemCiphertext, ss)
```

`$ownerId` and `toUserId` are the exchange's. The recovery secret is 32 bytes a
wallet derives from its seed by hardened derivation, never from a key whose
public half is published. It opens every exchange the wallet wrote, so it is as
sensitive as the seed. The nonce is 12 fresh random bytes for every exchange
built, a retry included: `rk` is one key for every exchange of a pair, and a
nonce used twice under it exposes both secrets.

The key encapsulation is a standard one. The use key and the `senderRecovery`
field around it are new compositions of standard parts, and they have not been
reviewed by a cryptographer.

### In the Rust SDK

`dash_sdk::platform::key_exchange` (feature `key-exchange-contract`) writes,
finds and opens key exchanges, and `dash_sdk::platform::dashpay` builds and reads
both kinds of contact request.

To send a request, find an exchange between the two identities, or write one:

```rust
use dash_sdk::platform::dashpay::EcdhProvider;
use dash_sdk::platform::key_exchange::{
    key_exchange_recipient_keys, KeyExchangeInput, SenderRecovery,
};

let recovery = SenderRecovery::Secret(recovery_secret);

// Newest first, written by either of the two. Only one whose recipient still holds
// the key it was written to, enabled, keys a new request: whoever holds a disabled
// key's private half opens every exchange written to it.
let stored = sdk.fetch_key_exchanges_between(me, them).await?;
let usable = stored.iter().find(|exchange| {
    let recipient = if exchange.to_user_id == me { &my_identity } else { &their_identity };
    exchange.is_usable_for_new_documents(recipient)
});
let (key_exchange_id, shared_secret) = match usable {
    // I wrote it: the secret is in its senderRecovery
    Some(exchange) if exchange.owner_id == me => {
        (exchange.id, exchange.shared_secret_for_writer(&recovery)?)
    }
    // They wrote it to my key `exchange.recipient_key_index`
    Some(exchange) => (
        exchange.id,
        exchange.shared_secret_for_recipient(&my_private_key)?,
    ),
    // None yet, or none usable: write one to a key of theirs, and wait until it is
    // stored
    None => {
        let key = key_exchange_recipient_keys(&their_identity)
            .next()
            .ok_or("they hold no key a key exchange is written to")?;
        let sent = sdk
            .send_key_exchange(KeyExchangeInput {
                owner_id: me,
                recipient_key_id: key.id(),
                recipient: their_identity.clone(),
                sender_recovery: recovery,
                identity_public_key: my_signing_key.clone(),
                signer: &signer,
            })
            .await?;
        (sent.key_exchange.id, sent.shared_secret)
    }
};

let prepared = sdk.prepare_contact_request_v2(None).await?;
let signed = sdk
    .sign_prepared_contact_request(
        prepared,
        input, // its sender_key_index and recipient_key_index are not read
        EcdhProvider::key_exchange(key_exchange_id, shared_secret),
        get_extended_public_key,
    )
    .await?;
```

The exchange and the request are two state transitions, and the request is
refused until the exchange is stored. `sign_key_exchange` signs an exchange
without sending it, for a caller that keeps the signed transition and sends the
same bytes again on a retry; it returns the id the exchange will have. Every
call encapsulates anew, so two calls are two exchanges.

Only an identity that is written to needs a key. A key exchange is written to an
enabled `ML_KEM_768_ECDH_P384` DECRYPTION key whose contract bounds are the
`keyExchange` document type of the key exchange contract.
`key_exchange_recipient_keys_in` lists an identity's under the `keyExchange`
type an exchange is written as (`key_exchange_recipient_keys` under the one this
SDK bundles, for a caller without the contract), and the SDK refuses to write
to any other key, checking it again against the type it builds the exchange
from: consensus checks the purpose and the bounds and not the type, and an
exchange written to a key of another type can never be opened.

`SenderRecovery::Key` takes the recovery key `rk` of the pair in place of the
secret, for a wallet that keeps the secret away from the SDK. A party whose
private key stays in a signer has the signer decapsulate
`KeyExchange::kem_ciphertext` itself.

`EcdhProvider::key_exchange` does not read the exchange. Consensus refuses a
request that names an exchange between other identities, or none, after the fee
is charged, so name one that `fetch_key_exchanges_between` returned for the two
or that was just stored. Consensus does not check that the key the exchange was
written to is still enabled, so a sender checks it
(`KeyExchange::is_usable_for_new_documents`) before it names an exchange in a
new request, whichever of the two wrote it. A provider that does not match the
kind the request was prepared as is refused before anything is built.

`send_key_exchange` and `submit_contact_request` refuse before anything is
signed if the SDK's context provider cannot resolve the document type the
write creates: the proof that confirms it is verified with the provider's
contract, and a stored write the SDK cannot confirm would be paid for with
nothing returned to resume from.

A classical request is built with `prepare_contact_request` and
`EcdhProvider::ClientSide` or `SdkSide`, on a network below protocol version 16.
From 16 the network's DashPay takes no new `contactRequest`, and
`prepare_contact_request` (with `create_contact_request` and
`send_contact_request`, which prepare one) returns `Error::InvalidRequest`
before the host is asked for a key, in place of a create the network refuses.
The SDK reads this from the contract's `creationRestrictionMode`. Whether the
network takes a classical request or a `contactRequestV2` is what the network's
DashPay declares, so when the DashPay the SDK's context provider holds has no
`contactRequestV2`, preparing a request reads the network's DashPay again and
uses it. A context provider keeps serving the DashPay it was given before an
upgrade that replaced it (#6871), so its copy alone cannot answer. Preparing is
rare, and keeps no answer: on a network below protocol version 16 each prepare
reads DashPay once. The read asks for a proof whatever the SDK's own proof
setting: an SDK built without proofs still reads DashPay proved, with its context
provider's quorum keys, and the call fails when it cannot, rather than using the
provider's copy. Building a `contactRequestV2` also needs an SDK that builds at
protocol version 16 or later: one pinned below it is refused before the host is
asked for anything, and an unpinned one below it asks the network with a proved
query first.

The prepared request names its document type
(`PreparedContactRequest::contact_request_document_type`), which the key that
signs the document must be allowed to sign: an authentication key bound to
`contactRequest` does not sign a `contactRequestV2`.

A query names one document type, so the `contactRequestV2` documents of an
identity are read by helpers of their own, each with its own `$createdAt`
cursor:

```rust
use dash_sdk::platform::dashpay::ContactRequestKind;

// The requests stored before protocol version 16, which stay readable.
let classical = sdk.fetch_received_contact_requests_resumable(me, classical_cursor).await?;
let v2 = sdk.fetch_received_contact_requests_v2_resumable(me, v2_cursor).await?;
// and fetch_sent_contact_requests_resumable, fetch_sent_contact_requests_v2_resumable

assert_eq!(ContactRequestKind::KeyExchange.document_type_name(), "contactRequestV2");
```

When the provider's DashPay has no `contactRequestV2`, the `contactRequestV2`
helpers read the network's DashPay too. If it has no such type, they return an
empty, complete result, and keep that answer for
`DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL` (five minutes): until protocol version
16 activates every wallet's poll would otherwise read the contract again each
time, also with a provider that keeps no contract. Across activation a poll
reads the first `contactRequestV2` documents at most one TTL late, and sooner
once any verified answer shows the network at protocol version 16. An empty
answer reads no document, so a caller's `contactRequestV2` cursor does not move.
A read that fails is an error, never an empty inbox. An SDK that verifies no
proofs reads no contract from the network: its provider's DashPay decides.

To read a request, take its kind, derive its key, and decrypt the fields with
`platform_encryption` as for a classical request. `ContactRequestKind::of` tells
the kind of a request in hand from its properties, for code that no longer
knows which query returned it:

```rust
use dash_sdk::platform::dashpay::{
    contact_request_key_exchange_id, contact_request_v2_key, ContactRequestKind,
};

let key = match ContactRequestKind::of(&document) {
    // The DIP-15 shared key, as before
    ContactRequestKind::Classical => derive_shared_key_ecdh(&my_private_key, &their_public_key),
    ContactRequestKind::KeyExchange => {
        let exchange = sdk
            .fetch_key_exchange(contact_request_key_exchange_id(&document)?)
            .await?
            .ok_or("the exchange a stored request names is stored")?;
        // Whoever wrote the exchange, which need not be who wrote this request
        let shared_secret = if exchange.owner_id == me {
            exchange.shared_secret_for_writer(&recovery)?
        } else {
            exchange.shared_secret_for_recipient(&my_private_key)?
        };
        *contact_request_v2_key(&document, &shared_secret)?
    }
};
let xpub = decrypt_extended_public_key(&key, &encrypted_public_key)?;
```

A private key that is not the one the exchange was written to gives a secret and
no error, because a ciphertext made for another key still decapsulates, to a
secret that is nobody's. It shows when `encryptedPublicKey` does not decrypt to
a 69-byte key, which a reader checks for both kinds. `senderRecovery` is
authenticated: a wrong recovery secret is refused and never gives a wrong
secret.

The generic `encryptedFor` helpers (`dash_sdk::platform::encrypted_for`, and
`sdk.encryptedFor` in the JavaScript SDK, which calls them) go by a property's
declaration. `contactRequestV2` declares none, so they report that the property
declares no `encryptedFor` (`EncryptedForError::NotDeclared`) before they use a
key, and never run the secp256k1 key exchange on such a request.

The JavaScript SDK does not write key exchanges or build and read
`contactRequestV2` yet.

### In the wallet

`platform-wallet` asks the SDK which kind of request the network takes
(`Sdk::new_contact_request_kind`, read from the DashPay contract) and sends that
kind. Below protocol version 16 nothing changes. From 16:

- To send, the wallet reads the key exchanges between the two identities and
  names the newest one it can open, whichever of the two wrote it. With none, it
  writes one to the recipient's first enabled `ML_KEM_768_ECDH_P384` decryption
  key bound to `keyExchange`, waits until it is stored, and then signs the
  request. That is two state transitions, and the sender pays both.
- A recipient that holds no such key and has written no exchange to the sender
  is refused before anything is signed. The sender needs no key of its own.
- A retry after an exchange write whose outcome is unknown finds the exchange
  stored and names it. At worst a second exchange is written.
- The sender recovery secret is the 32-byte private key at
  `m/9'/coin'/5'/65538'/identity_index'`, a DIP-9 sub-feature of the identities
  feature of its own (`dash_sdk::platform::identity_keys::sender_recovery_path`).
  It is no identity key and no child of one, so exporting an identity key never
  hands it out. It stays in the signer, which gives the wallet the
  recovery key of one pair at a time. The request's account reference is masked
  with the same secret in place of the sender's secp256k1 encryption key, and
  its version follows the previous `contactRequestV2` to the contact, not a
  classical one.
- The extended public key the request carries is the pair's receiving key, as
  in a classical request. A `contactRequestV2` to a contact that already holds a
  classical one therefore repeats a key that request carried.
- The sweep reads both document types in each direction from one `$createdAt`
  cursor, which advances no further than both types were read. A
  `contactRequestV2` from a contact supersedes the classical one it follows.
- To read a received request the wallet fetches the exchange it names and opens
  it in the signer: with the identity's own key where the contact wrote the
  exchange (`ContactCryptoProvider::key_exchange_shared_secret`), with the
  recovery key of the pair where the wallet did
  (`key_exchange_sender_recovery_key`). An exchange that names a key of another
  type, or a disabled one, is a permanent fault of the channel. An exchange that
  cannot be read yet leaves the request queued.

`ContactRequest` keeps `key_exchange_id`, which the SQLite store persists. A
`contactRequestV2` has no key indexes, so the wallet records `0x7FFFFFFF` for
both: a store that keeps the indexes and not the id still tells such a request
from a classical one, and never runs the secp256k1 key exchange on it. The FFI
persistence structs, and so the Swift and Kotlin stores, do not carry the id
yet: on those hosts such a request is left queued after a restart.

The live stream watches both document types, so an incoming `contactRequestV2`
wakes the sync as a classical one does. A document filter names one type, so
the watch covers half as many identities as it did.

The key a key exchange is written to is an `ML_KEM_768_ECDH_P384` DECRYPTION key
of MEDIUM security level, bound to the key exchange contract's `keyExchange`
documents and derived in the hardened tree at the slot of its key id
(`platform_wallet::key_exchange_key`). Only an identity that wants to be
reached first needs it: writing an exchange, and answering one, takes no key. A
host registers it after the identity's other keys, and adds it with an identity
update to an identity that predates it;
`IdentityWallet::identity_needs_key_exchange_key` tells which identities still
lack it. Its private key is not stored: the wallet's signer derives it from the
seed when it opens an exchange, so the key must be registered under the key id
it was derived for. The funding minimum of a new identity with its DashPay keys
counts it.

## Derive the contact payment xpub

```typescript
import { wallet } from '@dashevo/evo-sdk';

const senderKeyIndex = 0;
const recipientKeyIndex = 0;
const addressIndex = 0;

const contactKey = await wallet.deriveDashpayContactKey({
  mnemonic: senderMnemonic,
  network: 'testnet',
  senderIdentityId,
  receiverIdentityId: recipientIdentityId,
  account: 0,
  addressIndex,
});

// contactKey.xpub is encrypted into contactRequest.encryptedPublicKey.
```

`senderKeyIndex` and `recipientKeyIndex` identify the identity public keys used
for ECDH. `addressIndex` is the DIP-15 child index used for contact payment key
derivation and is independent from those identity key indexes.

## Build the encrypted public key

The following helper shows the byte-level encryption shape. It uses the same
secp256k1 primitives exposed by `@dashevo/dashcore-lib` and Node.js `crypto`
for AES-CBC.

```typescript
import crypto from 'node:crypto';
import dashcore from '@dashevo/dashcore-lib';

function fixed32(value): Buffer {
  return Buffer.from(value.toArray('be', 32));
}

function deriveSharedKey({
  privateKeyWif,
  publicKeyBytes,
}: {
  privateKeyWif: string;
  publicKeyBytes: Uint8Array;
}): Buffer {
  const privateKey = dashcore.PrivateKey.fromWIF(privateKeyWif);
  const publicKey = dashcore.PublicKey.fromBuffer(Buffer.from(publicKeyBytes));
  const sharedPoint = publicKey.point.mul(privateKey.toBigNumber());

  if (sharedPoint.isInfinity()) {
    throw new Error('ECDH shared point is invalid');
  }

  const x = fixed32(sharedPoint.getX());
  const y = fixed32(sharedPoint.getY());
  const compressedPrefix = Buffer.from([2 | (y[31] & 1)]);

  return crypto.createHash('sha256').update(Buffer.concat([compressedPrefix, x])).digest();
}

function compactXpubPayload(xpub: string): Buffer {
  const payload = dashcore.encoding.Base58Check.decode(xpub);

  if (payload.length !== 78) {
    throw new Error(`Invalid DashPay contact xpub length: ${payload.length}`);
  }

  // BIP32 layout: version(4) depth(1) parentFingerprint(4) childNumber(4)
  // chainCode(32) publicKey(33). DIP-15 encrypts only the parent
  // fingerprint, chain code and public key: 69 bytes.
  return Buffer.concat([payload.subarray(5, 9), payload.subarray(13, 78)]);
}

function encryptContactXpub({
  contactXpub,
  senderEncryptionPrivateKeyWif,
  recipientDecryptionPublicKeyBytes,
}: {
  contactXpub: string;
  senderEncryptionPrivateKeyWif: string;
  recipientDecryptionPublicKeyBytes: Uint8Array;
}): Uint8Array {
  const aesKey = deriveSharedKey({
    privateKeyWif: senderEncryptionPrivateKeyWif,
    publicKeyBytes: recipientDecryptionPublicKeyBytes,
  });
  const payload = compactXpubPayload(contactXpub);
  const iv = crypto.randomBytes(16);
  const cipher = crypto.createCipheriv('aes-256-cbc', aesKey, iv);
  const encrypted = Buffer.concat([
    cipher.update(payload),
    cipher.final(),
  ]);

  const encryptedPublicKey = Buffer.concat([iv, encrypted]);

  if (encryptedPublicKey.length !== 96) {
    throw new Error(`DashPay encryptedPublicKey must be 96 bytes, got ${encryptedPublicKey.length}`);
  }

  return encryptedPublicKey;
}
```

## Submit the document

```typescript
const encryptedPublicKey = encryptContactXpub({
  contactXpub: contactKey.xpub,
  senderEncryptionPrivateKeyWif,
  recipientDecryptionPublicKeyBytes,
});

const accountReference = 0;

const document = {
  $createdAt: Date.now(),
  $createdAtCoreBlockHeight: platformCoreHeight,
  toUserId: recipientIdentityIdBytes,
  encryptedPublicKey,
  senderKeyIndex,
  recipientKeyIndex,
  accountReference,
};
```

`accountReference` above is a placeholder for the current Platform field
accepted by the `contactRequest` schema. It is not a complete implementation of
any ASK/HMAC-based account-reference obfuscation described in older DIP text.

When querying received requests through the JavaScript SDK, pass identity IDs in
the representation expected by the SDK call being used. The contract stores
`toUserId` as a 32-byte identifier, while some high-level JavaScript query
helpers accept the base58 identity string and perform the conversion
internally.

## Current SDK boundary

`wallet.deriveDashpayContactKey` handles DIP-15 path derivation. It does not
currently submit DashPay documents or encrypt/decrypt `encryptedPublicKey`.
Applications need to combine the wallet helper with identity encryption keys
until a higher-level DashPay contact request helper is added to the JavaScript
SDK.

Treat the example as a byte-level reference. A production application should add
contract validation, decrypt round-trip tests, and checks that the selected
identity keys are active secp256k1 keys bounded for DashPay contact requests.
