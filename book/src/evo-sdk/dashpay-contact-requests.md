# DashPay Contact Requests

DashPay contact requests are `contactRequest` documents in the DashPay data
contract. The document links the sender identity to `toUserId` and carries the
sender's DIP-15 contact payment public key encrypted for the recipient.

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
| From protocol version 16: `kemCiphertext` is 1137 bytes, `senderRecovery` is 60 bytes, and a request carries both or neither (see [Hybrid contact requests](#hybrid-contact-requests)) | `minItems`, `maxItems` and `dependentRequired` | `JsonSchemaError` (10101) |

Up to protocol version 14 a data trigger made only the first two checks and
reported both as a `DataTriggerConditionError` (40500). Neither version checks
that the two key indexes name keys the identities hold, the purpose of those
keys, or that the bytes decrypt. Wallets and SDKs can read the encryption
recipe from the contract (`encrypted_properties()` in Rust).

## Hybrid contact requests

The key exchange above rests on secp256k1 alone: whoever can recover a secp256k1
private key from its public key can read every contact request ever stored. From
protocol version 16 the DashPay contract (v4) lets a request be a hybrid one,
whose key comes from a key encapsulation that combines ML-KEM-768 with ECDH on
P-384. A hybrid request carries two more properties:

| Property | Size | Holds |
| --- | --- | --- |
| `kemCiphertext` | exactly 1137 bytes | The ciphertext of the encapsulation to the recipient's key: the 1088-byte ML-KEM-768 ciphertext, then the 49-byte compressed ephemeral P-384 point |
| `senderRecovery` | exactly 60 bytes | The encapsulated secret, encrypted to the sender: a 12-byte nonce, the 32-byte secret and a 16-byte tag. A wallet restored from its seed reads the requests it sent with it |

Both are optional and they come together. A request with both is a hybrid
request. A request with neither is a classical request, read and written exactly
as before. A request with one and not the other, or with either at another size,
is refused by the schema (`JsonSchemaError`, 10101, and the fee charged).

In a hybrid request:

- `recipientKeyIndex` is the id of the recipient's `ML_KEM_768_ECDH_P384` key,
  the key the ciphertext is for.
- `senderKeyIndex` is the id of the sender's own `ML_KEM_768_ECDH_P384`
  decryption key, the key the recipient encrypts its answer to. It takes no part
  in the request's key. The property stays required.
- `encryptedPublicKey`, `encryptedAccountLabel` and `encryptedShieldedAddress`
  keep their format and sizes: a 16-byte IV and AES-256-CBC blocks. Only their
  key differs.

Nothing else about `contactRequest` changes, so every request stored before
protocol version 16 reads back as it was written.

The three encrypted properties keep the `encryptedFor` declaration that names
the `ecdh-secp256k1-aes256-cbc` scheme. For a hybrid request that declaration
still describes the shape consensus checks, an IV plus whole blocks, but not the
key: `kemCiphertext` is what tells a reader which kind of request it holds.

Consensus checks the two sizes, that the two properties come together, and the
shape of the three encrypted properties. Like every ciphertext, it does not
check that `kemCiphertext` is a ciphertext for the key `recipientKeyIndex`
names, nor the type of the keys the two indexes name.

An identity binds an `ML_KEM_768_ECDH_P384` encryption or decryption key to
`contactRequest` the way it binds a secp256k1 one: the bound-key rules read a
key's purpose, never its type.

A hybrid request stores 1197 bytes more than a classical one, the two
properties, and pays for them at the storage rates.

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

`dash_sdk::platform::dashpay` builds and reads both kinds. A request is built as
a hybrid one when it is given the key encapsulation provider, and the two keys
it names must then be `ML_KEM_768_ECDH_P384` decryption keys:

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
secret, for a wallet that keeps the secret away from the SDK. A classical
request is built as before, with `EcdhProvider::ClientSide` or `SdkSide`. A
provider that does not match the type of the recipient key is refused before
anything is built.

To read a request, ask which kind it is, derive its key, and decrypt the fields
with `platform_encryption` as for a classical request:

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
`sdk.encryptedFor` in the JavaScript SDK, which calls them) go by the
declaration, which names the secp256k1 key exchange. They refuse a hybrid
request with an error that says so, before they use a key.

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
