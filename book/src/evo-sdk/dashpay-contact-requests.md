# DashPay Contact Requests

DashPay contact requests are `contactRequest` documents in the DashPay data
contract. The document links the sender identity to `toUserId` and carries the
sender's DIP-15 contact payment public key encrypted for the recipient.

Protocol version 16 keeps `contactRequest` as it is: DashPay version 4 still
takes new ones, and they are the contact requests that carry a key Core can
pay today. It adds `privateContactRequestV2`, a private request keyed by a key
exchange, described below. A later protocol version is expected to close
`contactRequest` to new documents once Core pays post-quantum addresses.

The Evo SDK derives the DIP-15 contact xpub with
`wallet.deriveKeyFromSeedWithExtendedPath`. Applications still need to encrypt
the derived contact xpub before submitting the document.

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
and public key (33 bytes), without the version, depth and child number of the
full serialization. The contact xpub's last path segment is a 256-bit
identity id, so its full serialization is the 107-byte DIP-14 form, not the
78-byte BIP32 one. Receivers, including the reference mobile wallets and the
Rust, Swift and Kotlin SDKs, refuse any plaintext but the 69 bytes. A 78-byte
plaintext pads to the same 80-byte ciphertext, so the contract cannot catch
that mistake: such a request is stored on chain, and the recipient's wallet
then drops it.

The sender derives the contact xpub from the sender identity, recipient
identity and account; the recipient pays the xpub's non-hardened children, one
per payment. The sender then encrypts that xpub with an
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

## Derive the contact payment xpub

```typescript
import { wallet } from '@dashevo/evo-sdk';
import dashcore from '@dashevo/dashcore-lib';

const senderKeyIndex = 0;
const recipientKeyIndex = 0;

const idHex = (base58Id: string): string =>
  Buffer.from(dashcore.encoding.Base58.decode(base58Id)).toString('hex');

// m / 9' / coin_type' / 15' / account' / sender id / recipient id
// coin_type is 5 on mainnet and 1 on testnet. The two identity segments are
// 256-bit and not hardened.
const contactKey = await wallet.deriveKeyFromSeedWithExtendedPath({
  mnemonic: senderMnemonic,
  network: 'testnet',
  path: `m/9'/1'/15'/0'/0x${idHex(senderIdentityId)}/0x${idHex(recipientIdentityId)}`,
});

// contactKey.xpub is encrypted into contactRequest.encryptedPublicKey.
```

`senderKeyIndex` and `recipientKeyIndex` identify the identity public keys used
for ECDH.

Do not encrypt the `xpub` of `wallet.deriveDashpayContactKey`. That call adds
an `addressIndex` segment to the path, so its `xpub` is a payment key, one
level below the contact xpub: a recipient that derives addresses from it pays
addresses the sender's wallet does not watch. Its `address` and keys are the
ones for payment number `addressIndex`, the same as child `addressIndex` of
`contactKey.xpub`.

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

  // The contact xpub's last path segment is a 256-bit identity id, so it is
  // serialized in the DIP-14 form: version(4) depth(1) parentFingerprint(4)
  // hardened(1) childNumber(32) chainCode(32) publicKey(33), 107 bytes.
  if (payload.length !== 107) {
    throw new Error(`Invalid DashPay contact xpub length: ${payload.length}`);
  }

  // DIP-15 encrypts only the parent fingerprint, chain code and public key:
  // 69 bytes.
  return Buffer.concat([payload.subarray(5, 9), payload.subarray(42, 107)]);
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

## Private contact requests through a key exchange (protocol version 16)

From protocol version 16, DashPay v4 has a private type,
`privateContactRequestV2`, for contact requests whose contents are encrypted
and whose entries name neither identity. Two
identities first share a key exchange (`docs/protocol/key-exchange.md` in the
repository); each then writes the other a request as an entry of version 2 of
the private document envelope, keyed by that exchange. An entry is 784 bytes,
the largest valid request exactly, and is appended without an identity by a
transition paid from the shielded pool. The chain stores it without reading it.

| Property | Bytes | Required | Holds |
|---|---|---|---|
| `accountReference` | integer, 0 to 2^32 - 1 | yes | as in `contactRequest` |
| `addressRoots` | 512 | yes | the 16 script tree roots, 32 bytes each, of the Core post-quantum addresses the recipient pays the sender to |
| `accountLabel` | up to 63 | no | the sender's label for the account |
| `autoAcceptProof` | 38 to 102 | no | the 38-byte proof of a [contact code](../dashpay/contacts.md#the-contact-code), not the signature a `contactRequest` carries |
| `shieldedAddress` | 43 | no | an Orchard receiving address for this contact |

Two rules are the clients', not the chain's, and every wallet must follow them
to read the others' requests and pay them:

- **The bucket.** Every entry written under an exchange, by either party, goes
  to the exchange's own bucket: the initiator's row and the recipient's column
  of the key exchange contract's 256. Both parties know it, so each reads the
  other's entries in one bucket, among the same 31 bucket numbers it reads for
  exchanges, in DashPay's own stores.
- **Paying.** An address of the request pays to `OP_2 <root>`. A payer pays the
  lowest of the 16 that it has seen no payment to, in the mempool or on chain.
  Once all 16 have been paid, it picks one of the 16 uniformly at random for
  each payment. The payee watches all 16 for as long as the contact lasts.

What stays public: an append names the contract, the type and the bucket, and
carries the encrypted entries; the node serving the reads sees which pages of
which stores a wallet asks for (`docs/protocol/key-exchange.md`, "What the
serving node learns"). The contents stay private, and the chain does not
record who a request is between. The node serving a wallet's reads can still
link the wallet's key exchanges to both identities, because the wallet fetches
their keys to check an exchange. A wallet that must hide its contacts reads
through a node it trusts.

The `OP_2 <root>` output type is not active on mainnet or testnet yet
(dashpay/dips#202). Until it is, anyone can spend such an output, so clients must
not pay the `addressRoots` on those networks. A root of 32 zero bytes is no address
and is never paid. How a wallet derives its own is in
[Contacts](../dashpay/contacts.md#what-a-sender-puts-into-a-privatecontactrequestv2). A valid optional `shieldedAddress` is a separate destination,
paid on Platform from the shielded pool, independent of Core activation.

`privateContactRequest`, the 589-byte private request of protocol version 15
encrypted to the recipient's secp256k1 DashPay key, is unchanged and still
takes new entries at protocol version 16.

## Current SDK boundary

`wallet.deriveKeyFromSeedWithExtendedPath` derives the contact xpub, and
`sdk.encryptedFor` encrypts and decrypts a property the contract declares
`encryptedFor`, `encryptedPublicKey` among them, given the 69-byte compact xpub
as the plaintext. Neither submits a DashPay document: an application combines
them with `sdk.documents` until a higher-level DashPay contact request helper
is added to the JavaScript SDK.

How contact requests fit with the other ways of paying a name, and what the
Swift, Kotlin and Rust SDKs provide for them, is in
[Contacts](../dashpay/contacts.md).

Treat the example as a byte-level reference. A production application should add
contract validation, decrypt round-trip tests, and checks that the selected
identity keys are active secp256k1 keys bounded for DashPay contact requests.
