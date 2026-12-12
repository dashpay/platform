# Key exchange

The key exchange system contract is where two identities establish one secret
that only they know. The exchange is a document of its own, not part of any
application: an application's documents then use the secret, for example to
encrypt what one of the two sends the other, and may name the exchange they
use.

It activates at protocol version 16: a chain born at 16 registers it at genesis
(`create_genesis_state` v1, behind a `>= 16` version branch), an older chain
inserts it on the upgrade to 16 (`transition_to_version_16`), and the Drive
system contract cache and the trusted context provider serve it from 16 on.

- Contract ID: `8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu`
- Owner: the all-zero system identity
- Registry entry: `SystemDataContract::KeyExchange = 13`
- Schema version: 1
- Document type: `keyExchange`

## The exchange

The scheme is a key encapsulation, the ML-KEM-768 and ECDH P-384 composite of
the identity key type `ML_KEM_768_ECDH_P384` (13). The secret stays hidden
while either of the two schemes holds.

1. The recipient registers a `DECRYPTION` identity key of that type, bound to
   this contract's `keyExchange` document type. The type declares
   `requiresIdentityDecryptionBoundedKey: 2`: an identity may bind any number
   of keys to it, and Platform keeps a pointer to the newest, which
   `getIdentitiesContractKeys` returns.
2. The sender encapsulates to that key and writes a `keyExchange` document with
   the ciphertext.
3. The sender has the 32-byte shared secret `ss` from the encapsulation. The
   recipient gets it by decapsulating the ciphertext with its private key.

One document is the whole exchange. Both identities derive what they need from
the one secret, in both directions, so the recipient writes nothing back and
the sender registers no key in this contract.

The two constructions below are client conventions, not consensus rules:
consensus checks neither, and of `senderRecovery` it checks only the length.
Wallets that follow them derive the same keys as each other, and a wallet
restored from its seed opens the exchanges it wrote. They are new compositions
of standard parts (SHA-256, ChaCha20-Poly1305 and the composite key
encapsulation) and have not been reviewed by a cryptographer.

### One key for each use

`ss` is never used as a key. The wallet keeps it to itself and gives each use
of the exchange only the key derived for that use. A use is one document type
of one contract, written by one of the two identities:

```text
key = SHA-256("Dash/KeyExchange/v1/use" || ss || exchange document id || contract id
              || u32le(len(document type)) || document type || writer id)
```

The exchange document id is the `$id` of the `keyExchange` document. The
contract id and the document type name the type that uses the key, and the
writer id is the `$ownerId` of the document encrypted under it.

The bytes hashed, in this formula and in the recovery key's below: `||`
concatenates, with nothing between the parts. A label is its ASCII bytes, with
no length and no terminator. `ss` and the recovery secret are 32 bytes. Every
identifier (the exchange document id, the contract id, the writer id,
`$ownerId`, `toUserId`) is its raw 32 bytes, not its Base58 text. The document
type is its name's UTF-8 bytes after their length, `u32le(len)`, four bytes
little endian, which keeps a type name from running into the writer id.

So each direction of an exchange, and each application that uses it, has its
own key, and an application given its key learns nothing of the others. The
encapsulation binds `ss` to the recipient's key and the ciphertext only, not to
the identities, the application or the direction: an application given `ss`
itself could derive the key of every other use.

### Sender recovery

An encapsulation leaves its sender nothing to compute `ss` from again, so the
document carries it encrypted to the sender in `senderRecovery`:

```text
rk             = SHA-256("Dash/KeyExchange/v1/recovery" || recovery secret || $ownerId || toUserId)
senderRecovery = nonce (12 bytes) || ChaCha20-Poly1305(rk, nonce, aad kemCiphertext, ss)
```

The 60 bytes are the nonce, `ss` encrypted (32 bytes) and the tag (16 bytes).
`$ownerId`, `toUserId` and `kemCiphertext` are the exchange document's own, the
identifiers as their raw 32 bytes, and `kemCiphertext` (its 1,137 bytes) is the
associated data.

The tag check fails if the recovery key, the field or `kemCiphertext` changes:
a field opened under the key of another pair or another recovery secret, one
altered, and one put beside another ciphertext do not open. It does not
identify the exchange document, whose id is not an input. The use key is what
binds the document id: a use reads the secret recovered here only through the
key derived with the exchange's id.

The recovery secret is 32 bytes the wallet derives from its seed. The
derivation path is the wallet's to define, and a wallet restored from the seed
opens its exchanges only if it uses the same one. It must not come from a key
whose public half is published. It opens every exchange the wallet wrote, so it
is as sensitive as the seed.

`rk` is one key for every exchange of a pair, so the nonce is 12 fresh random
bytes for every exchange built, a retry included: two fields sealed under one
`rk` with one nonce expose both secrets.

## `keyExchange`

The type is immutable (`documentsMutable: false`) and undeletable
(`canBeDeleted: false`), and its documents cannot be transferred or sold.

| Position | Property | Type | Meaning |
| --- | --- | --- | --- |
| 0 | `toUserId` | identifier, required | The other identity |
| 1 | `recipientKeyIndex` | integer 0 to 4294967295, stored in four bytes, required | The id of the recipient's key the ciphertext is for |
| 2 | `kemCiphertext` | 1,137 bytes, required | The key encapsulation: an ML-KEM-768 ciphertext (1,088 bytes), then a compressed P-384 point (49 bytes) |
| 3 | `senderRecovery` | 60 bytes, required | `ss` encrypted to the sender, so that a wallet restored from its seed recovers it ([Sender recovery](#sender-recovery)) |

`$createdAt` is required. Additional properties are rejected.

## What consensus checks

- **The recipient's key.** `toUserId` carries a reference to an identity key
  (`refersTo` of type `identityPublicKey`, with `keyIdProperty:
  "recipientKeyIndex"`). When the document is created the key must exist
  (`ReferencedIdentityKeyNotFoundError`, 40123), not be disabled
  (`ReferencedIdentityKeyDisabledError`, 40124), have the purpose `DECRYPTION`
  and be bound to the `keyExchange` type of this contract
  (`ReferencedIdentityKeyRequirementNotMetError`, 40136). The check is one
  billed read of the key. A refused create is paid.
- **Not oneself.** `toUserId` differs from the writer (`distinctFrom`,
  `DocumentPropertyNotDistinctError`, 10419).
- **Sizes.** The two byte arrays have exactly their sizes.

What it does not check:

- **The key's type.** `keyRequirements` can require a key's purpose and what it
  is bound to, not its type. An identity can bind a `DECRYPTION` key of another
  type to `keyExchange`, and a document naming it is accepted. A sender checks
  that the key it encapsulates to is an `ML_KEM_768_ECDH_P384` key.
- **The ciphertext and the recovery.** Consensus never reads inside them, and
  the two constructions in [The exchange](#the-exchange) are conventions of the
  wallets. A document whose ciphertext its recipient cannot open is useless to
  the two identities and harms nobody else.

## Indexes

None is unique. A pair may exchange again to replace its secret, and two
devices of one identity may each start an exchange with the same identity.

| Index | Properties | Answers |
| --- | --- | --- |
| `ownerIdCreatedAt` | `$ownerId`, `$createdAt` | The exchanges an identity started |
| `toUserIdCreatedAt` | `toUserId`, `$createdAt` | The exchanges addressed to an identity |
| `ownerIdToUserIdCreatedAt` | `$ownerId`, `toUserId`, `$createdAt` | The exchanges one identity started with one other. For the other direction, query with the two ids swapped |

## Using an exchange from another contract

Because an exchange never changes and is never deleted, a document of another
contract can refer to one as a `permanentDocument`, and state with `where` who
it must be between. This property requires an exchange between the document's
writer and its `toUserId`, started by either:

```json
"keyExchangeId": {
  "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
  "contentMediaType": "application/x.dash.dpp.identifier",
  "refersTo": {
    "anyOf": [
      {
        "type": "permanentDocument",
        "contractId": "8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu",
        "documentType": "keyExchange",
        "where": { "$ownerId": "$ownerId", "toUserId": "toUserId" }
      },
      {
        "type": "permanentDocument",
        "contractId": "8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu",
        "documentType": "keyExchange",
        "where": { "$ownerId": "toUserId", "toUserId": "$ownerId" }
      }
    ]
  },
  "position": 1
}
```

A document naming an exchange of two other identities is refused
(`ReferencedDocumentPropertyMismatchError`, 40127), and one naming no exchange
with `ReferencedEntityNotFoundError` (40120). Since the pair's indexes are not
unique, a document names the exchange it uses by its id.
