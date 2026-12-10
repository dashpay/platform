# DashPay Contact Requests

DashPay contact requests are `contactRequest` documents in the DashPay data
contract. The document links the sender identity to `toUserId` and carries the
sender's DIP-15 contact payment public key encrypted for the recipient.

From protocol version 16 a new contact request is a `contactRequestV2` document
instead, and `contactRequest` takes no new document: see
[Hybrid contact requests](#hybrid-contact-requests). The requests already stored
stay as this page describes them.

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

## Hybrid contact requests

The key exchange above rests on secp256k1 alone: whoever can recover a secp256k1
private key from its public key can read every contact request ever stored. From
protocol version 16 the DashPay contract (v4) has a second document type,
`contactRequestV2`, the hybrid contact request, and a new contact request has to
be one: `contactRequest` takes no new document. Its key comes from a key
encapsulation that combines ML-KEM-768 with ECDH on P-384.

`contactRequestV2` has every property of `contactRequest`, with the same sizes,
the same four indices and the same rules for a stored request (it is never
changed or deleted), and two more properties, both required:

| Property | Size | Holds |
| --- | --- | --- |
| `kemCiphertext` | exactly 1137 bytes | The ciphertext of the encapsulation to the recipient's key: the 1088-byte ML-KEM-768 ciphertext, then the 49-byte compressed ephemeral P-384 point |
| `senderRecovery` | exactly 60 bytes | The encapsulated secret, encrypted to the sender: a 12-byte nonce, the 32-byte secret and a 16-byte tag. A wallet restored from its seed reads the requests it sent with it |

A `contactRequestV2` without either of them, or with either at another size, is
refused by the schema (`JsonSchemaError`, 10101, and the fee charged).

In a hybrid request:

- `recipientKeyIndex` is the id of the recipient's `ML_KEM_768_ECDH_P384` key,
  the key the ciphertext is for.
- `senderKeyIndex` is the id of the sender's own `ML_KEM_768_ECDH_P384`
  decryption key, the key the recipient encrypts its answer to. It takes no part
  in the request's key.
- `encryptedPublicKey`, `encryptedAccountLabel` and `encryptedShieldedAddress`
  have the format and sizes they have in `contactRequest`: a 16-byte IV and
  AES-256-CBC blocks. Only their key differs.

`contactRequest` stays in the contract, closed to new documents: its
`creationRestrictionMode` is 2 in DashPay v4, so from protocol version 16 a
create of one is refused (`DocumentCreationNotAllowedError`, 10416, and the fee
charged). Nothing else of the type changes. Every request stored before protocol
version 16 reads back as it was written and is found by the same queries, and it
was already never changed or deleted. A wallet lists its contacts from both
document types, and sends `contactRequestV2`. Below protocol version 16 only
`contactRequest` exists, and it is created as before.

What consensus checks for a `contactRequestV2`:

| Rule | Declared as | Error |
| --- | --- | --- |
| `toUserId` is not the sender | `distinctFrom: "$ownerId"` on `toUserId` | `DocumentPropertyNotDistinctError` (10419) |
| The recipient identity exists | `refersTo` of type `identity` on `toUserId` | `ReferencedEntityNotFoundError` (40120) |
| `kemCiphertext` is 1137 bytes and `senderRecovery` is 60 bytes, and both are present | `required`, `minItems` and `maxItems` | `JsonSchemaError` (10101) |
| The three encrypted properties are within their sizes | `minItems` and `maxItems` | `JsonSchemaError` (10101) |

The three encrypted properties declare no `encryptedFor` in this type. The
keyword knows one scheme, `ecdh-secp256k1-aes256-cbc`, which is not how a hybrid
request is encrypted, so nothing in the contract claims it is. One check goes
with the declaration: consensus does not hold these properties to an IV plus
whole blocks, only to their sizes. A value of another length within the sizes is
stored, and a reader fails on it as on any bytes that are no ciphertext.

Like every ciphertext, consensus does not check that `kemCiphertext` is a
ciphertext for the key `recipientKeyIndex` names, nor the type of the keys the
two indexes name.

An identity binds an `ML_KEM_768_ECDH_P384` encryption or decryption key to
`contactRequestV2` the way it binds a secp256k1 one to `contactRequest`. Keys
are bound per document type, so a lookup of an identity's keys for
`contactRequestV2` gives the keys it chose for hybrid requests. The bound-key
rules read a key's purpose and never its type.

The unique index over the sender, the recipient and the account reference is
each type's own. A hybrid request to a contact does not collide with a
`contactRequest` stored to the same contact, which is how an existing contact is
requested again under the new encryption.

A hybrid request stores 1197 bytes more than a `contactRequest` with the same
optional properties, the two new ones, and pays for them at the storage rates.

### The key of a hybrid request

`H` is SHA-256 and `||` is concatenation. The sender runs the key encapsulation
`id-MLKEM768-ECDH-P384-SHA3-256` of the IETF Composite ML-KEM specification on
the recipient's key, which gives `kemCiphertext` and a 32-byte secret `ss`, and
derives the request key:

```text
key = H("DashPay/contact-request/v2/key" || ss || kemCiphertext || $ownerId || toUserId)
```

`key` is used wherever DIP-15 uses the shared key of its key exchange: it
encrypts `encryptedPublicKey`, `encryptedAccountLabel` and
`encryptedShieldedAddress` exactly as before. The recipient decapsulates
`kemCiphertext` with its private key, gets `ss`, and derives the same `key`.

The secret of an encapsulation is bound to the recipient's key and the
ciphertext and to nothing else, and the same key can be registered by more than
one identity. The two identity ids in the hash are what tie the key to this
sender and this recipient.

A key encapsulation leaves the sender nothing to compute `ss` from again, so the
request carries it for the sender:

```text
rk             = H("DashPay/contact-request/v2/recovery" || recovery secret || $ownerId || toUserId)
senderRecovery = nonce (12 bytes) || ChaCha20-Poly1305(rk, nonce, aad kemCiphertext, ss)
```

The recovery secret is 32 bytes a wallet derives from its seed by hardened
derivation, never from a key whose public half is published. It opens every
hybrid request the wallet sent, so it is as sensitive as the seed. The nonce is
12 fresh random bytes for every request built, a retry included: `rk` is one key
for every request of a pair, and a nonce used twice under it exposes both
secrets.

The key encapsulation is a standard one. The request key and the
`senderRecovery` field around it are new compositions of standard parts, and
they have not been reviewed by a cryptographer.

### In the Rust SDK

`dash_sdk::platform::dashpay` builds and reads both kinds. A request prepared
with `prepare_hybrid_contact_request` is built as a `contactRequestV2` document.
It is keyed by the key encapsulation provider, and the two keys it names must be
`ML_KEM_768_ECDH_P384` decryption keys:

```rust
use dash_sdk::platform::dashpay::{EcdhProvider, SenderRecovery};

let prepared = sdk.prepare_hybrid_contact_request(None).await?;
let signed = sdk
    .sign_prepared_contact_request(
        prepared,
        input, // sender_key_index and recipient_key_index name the two hybrid keys
        EcdhProvider::key_encapsulation(SenderRecovery::Secret(recovery_secret)),
        get_extended_public_key,
    )
    .await?;
```

`SenderRecovery::Key` takes the recovery key `rk` of the pair in place of the
secret, for a wallet that keeps the secret away from the SDK. A provider that
does not match the kind the request was prepared as, or the type of the
recipient key, is refused before anything is built: a hybrid request without its
two properties would be refused by consensus after the fee is charged.

A classical request is built with `prepare_contact_request` and
`EcdhProvider::ClientSide` or `SdkSide`, on a network below protocol version 16.
From 16 the network's DashPay takes no new `contactRequest`, and
`prepare_contact_request` (with `create_contact_request` and
`send_contact_request`, which prepare one) returns `Error::InvalidRequest`
before the host is asked for a key, in place of a create that consensus would
refuse after the fee is charged. The SDK reads this from the contract's
`creationRestrictionMode`. An SDK that was running through the upgrade and still
holds the DashPay from before it reads the network's again first.

The prepared request names its document type
(`PreparedContactRequest::contact_request_document_type`), which the key that
signs the document must be allowed to sign: an authentication key bound to
`contactRequest` does not sign a `contactRequestV2`.

A query names one document type, so the hybrid requests of an identity are read
by helpers of their own, each with its own `$createdAt` cursor:

```rust
use dash_sdk::platform::dashpay::ContactRequestKind;

// The requests stored before protocol version 16, which stay readable.
let classical = sdk.fetch_received_contact_requests_resumable(me, classical_cursor).await?;
let hybrid = sdk.fetch_received_hybrid_contact_requests_resumable(me, hybrid_cursor).await?;
// and fetch_sent_contact_requests_resumable, fetch_sent_hybrid_contact_requests_resumable

assert_eq!(ContactRequestKind::Hybrid.document_type_name(), "contactRequestV2");
```

On a network before protocol version 16 the hybrid helpers read nothing and
return an empty, complete result.

To read a request, take its kind, derive its key, and decrypt the fields with
`platform_encryption` as for a classical request. `ContactRequestKind::of` tells
the kind of a request in hand from its properties, for code that no longer
knows which query returned it:

```rust
use dash_sdk::platform::dashpay::{
    hybrid_contact_request_key_for_recipient, hybrid_contact_request_key_for_sender,
    ContactRequestKind,
};

let key = match ContactRequestKind::of(&document) {
    // The DIP-15 shared key, as before
    ContactRequestKind::Classical => derive_shared_key_ecdh(&my_private_key, &their_public_key),
    // The recipient, from the private key of the key `recipientKeyIndex` names
    ContactRequestKind::Hybrid if i_am_the_recipient => {
        *hybrid_contact_request_key_for_recipient(&document, &my_hybrid_private_key)?
    }
    // The sender, from the recovery secret
    ContactRequestKind::Hybrid => {
        *hybrid_contact_request_key_for_sender(&document, &SenderRecovery::Secret(recovery_secret))?
    }
};
let xpub = decrypt_extended_public_key(&key, &encrypted_public_key)?;
```

`hybrid_contact_request_key_from_shared_secret` is for a recipient whose private
key stays in a signer that decapsulates the ciphertext itself.

A private key that is not the recipient's gives a key and no error, because a
ciphertext made for another key still decapsulates, to a secret that is
nobody's. It shows when `encryptedPublicKey` does not decrypt to a 69-byte key,
which a reader checks for both kinds. `senderRecovery` is authenticated: a wrong
recovery secret is refused and never gives a wrong key.

The generic `encryptedFor` helpers (`dash_sdk::platform::encrypted_for`, and
`sdk.encryptedFor` in the JavaScript SDK, which calls them) go by a property's
declaration. The hybrid type declares none, so they report that the property
declares no `encryptedFor` (`EncryptedForError::NotDeclared`) before they use a
key, and never run the secp256k1 key exchange on a hybrid request.

### In the wallet

`platform-wallet` asks the SDK which kind of request the network takes
(`Sdk::new_contact_request_kind`, read from the DashPay contract) and sends that
kind. Below protocol version 16 nothing changes. From 16:

- A request names the first enabled `ML_KEM_768_ECDH_P384` decryption key of
  each identity. A sender or a recipient without one is refused before anything
  is signed.
- The sender recovery secret is the 32-byte private key at
  `m/9'/coin'/5'/0'/0'/identity_index'/65538'`, the child after the two DIP-15
  contactInfo children. It stays in the signer, which gives the wallet the
  recovery key of one pair at a time. The request's account reference is masked
  with the same secret in place of the sender's secp256k1 encryption key, and
  its version follows the previous hybrid request to the contact, not a
  classical one.
- The extended public key the request carries is the pair's receiving key, as
  in a classical request. A hybrid request to a contact that already holds a
  classical one therefore repeats a key that request carried.
- The sweep reads both document types in each direction from one `$createdAt`
  cursor, which advances no further than both types were read. A hybrid request
  from a contact supersedes the classical one it follows.
- A received hybrid request is opened in the signer with the identity's own key
  alone (`ContactCryptoProvider::contact_request_shared_secret`). A request
  whose ciphertext the wallet no longer holds is left for a later sweep and its
  channel is not marked broken.

- The live stream watches both document types, so an incoming hybrid request
  wakes the sync as a classical one does. A document filter names one type, so
  the watch covers half as many identities as it did.

The key a hybrid request names is an `ML_KEM_768_ECDH_P384` DECRYPTION key of
MEDIUM security level, bound to DashPay's `contactRequestV2` documents and
derived in the hardened tree at the slot of its key id
(`platform_wallet::dashpay_hybrid_key`). A host registers it after the
identity's other keys, and adds it with an identity update to an identity that
predates it; `IdentityWallet::identity_needs_dashpay_hybrid_key` tells which
identities still lack it. Its private key is not stored: the wallet's signer
derives it from the seed when it opens a request, so the key must be registered
under the key id it was derived for. The funding minimum of a new identity with
its DashPay keys counts it.

`ContactRequest` keeps `kem_ciphertext` and `sender_recovery`, which the SQLite
store persists. The FFI persistence structs, and so the Swift and Kotlin
stores, do not carry them yet: on those hosts a hybrid request does not survive
a restart.

The JavaScript SDK does not build or read hybrid requests yet, and neither do
the wallet library and the mobile SDKs.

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
