**Usage**: `await identities.getIdentityPrivateKeyByIndex(identityIndex, keyIndex, keyType)`
**Description**: This method returns the private key of the identity key of `keyType` at `identityIndex` and `keyIndex`, as the bytes dpp signs with.

A secp256k1 key (`ECDSA_SECP256K1`, `ECDSA_HASH160`) is derived with BIP32 at the DIP-9 identity path, as [`getIdentityHDKeyByIndex()`](getIdentityHDKeyByIndex.md) derives it. A post-quantum key (`ML_DSA_65`, `SLH_DSA_SHA2_128S`, `ML_DSA_65_HASH256`) is derived from the wallet's BIP39 seed in the Dash hardened tree, as the Rust wallet derives it, so one mnemonic gives the same keys in every client. Its private key is the 32 byte seed of the key pair.

A wallet made from an HD private key has no BIP39 seed: it derives secp256k1 keys only, and this method rejects a post-quantum key type for it. `identities.hasBIP39Seed()` tells whether the wallet has one.

Parameters:

| parameters          | type      | required       | Description                                                   |
|---------------------|-----------|----------------| --------------------------------------------------------------|
| **identityIndex**   | number    | yes            | The index of the identity in the wallet                       |
| **keyIndex**        | number    | yes            | The index of the key in the identity (its key id)             |
| **keyType**         | number    | yes            | The key type, one of `IdentityPublicKey.TYPES`                |

Returns : Promise<Buffer>, the private key.

`identities.getIdentityPrivateKeyById(identityId, keyIndex, keyType)` does the same for an identity of the wallet given by its id.

Example:

```js
const { IdentityPublicKey, publicKeyDataFromPrivateKey } = require('@dashevo/wasm-dpp');

const privateKey = await identities
  .getIdentityPrivateKeyByIndex(0, 0, IdentityPublicKey.TYPES.ML_DSA_65);
const publicKeyData = publicKeyDataFromPrivateKey(IdentityPublicKey.TYPES.ML_DSA_65, privateKey);
```
