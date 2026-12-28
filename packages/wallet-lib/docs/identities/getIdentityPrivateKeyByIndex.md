**Usage**: `await identities.getIdentityPrivateKeyByIndex(identityIndex, keyIndex, keyType)`
**Description**: This method returns the private key of the identity key of `keyType` at `identityIndex` and `keyIndex`, in the form dpp takes it.

A secp256k1 key (`ECDSA_SECP256K1`, `ECDSA_HASH160`) is derived with BIP32 at the DIP-9 identity path, as [`getIdentityHDKeyByIndex()`](getIdentityHDKeyByIndex.md) derives it. The post-quantum and composite keys are derived from the wallet's BIP39 seed in the Dash hardened tree, as the Rust wallet derives them, so one mnemonic gives the same keys in every client. The length of the private key depends on the key type:

| Key type | Private key |
|---|---|
| `ECDSA_SECP256K1`, `ECDSA_HASH160` | 32 bytes, the secp256k1 private key |
| `ML_DSA_65`, `SLH_DSA_SHA2_128S`, `ML_DSA_65_HASH256` | 32 bytes, the seed of the key pair |
| `ML_KEM_768`, `ML_KEM_1024` | 64 bytes, the seed `d \|\| z` of the key pair; an ML-KEM key decrypts and never signs |
| `ML_DSA_65_ECDSA_P384` | 80 bytes, the ML-DSA-65 seed followed by the P-384 scalar |
| `ML_KEM_768_ECDH_P384` | 112 bytes, the ML-KEM seed `d \|\| z` followed by the P-384 scalar; it decrypts and never signs |

A standalone `ECDSA_P384` key is derived in another tree, which this method does not reach: it rejects that key type, as it rejects BLS. It rejects `ML_DSA_65_ECDSA_P384_HASH256` as well, which the wallet's hardened tree has no branch for.

A wallet made from an HD private key has no BIP39 seed: it derives secp256k1 keys only, and this method rejects every other key type for it. `identities.hasBIP39Seed()` tells whether the wallet has one.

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
