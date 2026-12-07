**Usage**: `wallet.exportWallet([outputType])`    
**Description**: This method will export the wallet to the default outputType (depending on initialized params : mnemonic. HDPubKey,...). 

This method varies depending from which type of wallet is this. 
- When init from a mnemonic, by default return mnemonic but support 'HDPrivateKey' and 'seed'
- With a retained 64-byte BIP39 seed and no mnemonic (a wallet made from a 64-byte seed, or from a mnemonic that was later cleared), there is no default export: choose `'seed'` or `'HDPrivateKey'` (see below). With a shorter BIP32 seed, the default remains `'HDPrivateKey'` and `'seed'` is unavailable.
- When init from a private key, by default returns and only support PrivateKey.

Parameters: 

| parameters             | type      | required       | Description                                                                       |  
|------------------------|-----------|----------------| ----------------------------------------------------------  |
| **outputType**         | String    | no             | The required output type of the exported wallet             |

Returns : {Mnemonic|HDPrivateKey|HDPublicKey|PrivateKey|string}

**Post-quantum identity keys**: identity keys of the post-quantum types (`ML_DSA_65`, from protocol version 16) are derived from the wallet's 64 byte BIP39 seed, not from its extended private key. An `HDPrivateKey` export restores the wallet's Core keys and secp256k1 identity keys but **not** its post-quantum identity keys. For that reason a wallet that retains a 64-byte BIP39 seed but has no mnemonic (made from a 64-byte seed, or whose mnemonic was cleared) has no default export: `exportWallet()` throws, and the caller chooses `exportWallet('seed')` or `exportWallet('HDPrivateKey')`. A wallet made from a shorter BIP32 seed (16 to 63 bytes) derives no post-quantum identity keys: its default export remains the `HDPrivateKey`, which restores everything it uses, and `'seed'` is unavailable for it. To back those up, export the mnemonic, or `'seed'` (the BIP39 seed as hex) and restore it on the wallet's original network with `new Wallet({ seed, network: originalNetwork })`. The seed carries no network, and the network decides the post-quantum keys' derivation path, so store the network alongside the seed: restored on another network, the same seed derives different post-quantum keys. A wallet made from an HD private key has no BIP39 seed either, and `'seed'` is refused for it.
