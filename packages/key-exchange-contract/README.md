# Key Exchange Contract

The key exchange system contract lets two identities establish one secret that
only they know. Any application can then use that secret from its own
documents, for example to encrypt what one of the two sends the other. It
activates at protocol version 16, registered at genesis by chains born at 16
and inserted by the upgrade to 16, and has the same ID on every network:
`8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu`. It does not exist under
protocol version 15 or earlier.

## How an exchange works

1. The recipient registers a `DECRYPTION` identity key of type
   `ML_KEM_768_ECDH_P384` bound to this contract's `keyExchange` document type.
   An identity may hold any number of them, and Platform keeps a pointer to the
   newest (`requiresIdentityDecryptionBoundedKey` 2).
2. The sender encapsulates to that key and writes one `keyExchange` document
   holding the ciphertext.
3. Both now hold the same secret: the sender from the encapsulation, the
   recipient by decapsulating the ciphertext with its private key.

The exchange is two way. Both identities derive what they need from the one
secret, so the recipient writes nothing back and the sender needs no key of its
own in this contract.

The wallet keeps the secret to itself and gives each use of the exchange only a
key derived for that use, from the secret, the exchange document's id, the
contract and document type that use it, and the identity that writes. The
`senderRecovery` field holds the secret encrypted under a key from the sender's
seed. Both are client conventions that consensus does not check: the Platform
repository's protocol guide, `docs/protocol/key-exchange.md`, gives their exact
bytes.

## `keyExchange`

Written by the identity that starts the exchange. A document is never changed
and never deleted, so a document of another contract can refer to it for good.

| Position | Property | Type | Meaning |
| --- | --- | --- | --- |
| 0 | `toUserId` | identifier, required | The other identity. It may not be the writer |
| 1 | `recipientKeyIndex` | integer 0 to 4294967295, required | The id of the recipient's key the ciphertext is for |
| 2 | `kemCiphertext` | 1,137 bytes, required | The key encapsulation: an ML-KEM-768 ciphertext (1,088 bytes), then a compressed P-384 point (49 bytes) |
| 3 | `senderRecovery` | 60 bytes, required | The secret encrypted to the sender, so that a wallet restored from its seed recovers it |

`$createdAt` is required. Additional properties are rejected.

## What consensus checks

- `toUserId` and `recipientKeyIndex` together name an identity key (`refersTo`
  of type `identityPublicKey`). When the document is created the key must
  exist, not be disabled, have the purpose `DECRYPTION` and be bound to the
  `keyExchange` document type of this contract. This costs one billed read of
  the key.
- `toUserId` differs from the writer.
- The two byte arrays have exactly their sizes.

Consensus never looks inside `kemCiphertext` or `senderRecovery`, and it does
not check the type of the recipient's key: the contract language can require a
key's purpose and what it is bound to, not its type. A sender must check that
the key it encapsulates to is an `ML_KEM_768_ECDH_P384` key. A document whose
ciphertext the recipient cannot open is useless to both and harms nobody else.

## Indexes

None is unique: a pair may exchange again to replace its secret, and a
document that uses an exchange names it by its id.

- `ownerIdCreatedAt` (`$ownerId`, `$createdAt`): the exchanges an identity
  started.
- `toUserIdCreatedAt` (`toUserId`, `$createdAt`): the exchanges addressed to an
  identity.
- `ownerIdToUserIdCreatedAt` (`$ownerId`, `toUserId`, `$createdAt`): the
  exchanges one identity started with one other. The exchanges of a pair in the
  other direction are the same index queried with the two ids swapped.

## Install

```sh
npm install @dashevo/key-exchange-contract
```

## License

[MIT](LICENSE) © Dash Core Group, Inc.
