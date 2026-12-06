**Usage**: `wallet.exportWallet([outputType])`    
**Description**: This method will export the wallet to the default outputType (depending on initialized params : mnemonic. HDPubKey,...). 

This method varies depending from which type of wallet is this. 
- When init from a mnemonic, by default return mnemonic but support 'HDPrivateKey' and 'seed'
- When init from a seed (or from a mnemonic that was later cleared), there is no default: call it with 'seed' or 'HDPrivateKey' (see below)
- When init from a private key, by default returns and only support PrivateKey.

Parameters: 

| parameters             | type      | required       | Description                                                                       |  
|------------------------|-----------|----------------| ----------------------------------------------------------  |
| **outputType**         | String    | no             | The required output type of the exported wallet             |

Returns : {Mnemonic|HDPrivateKey|HDPublicKey|PrivateKey|string}

**Post-quantum identity keys**: identity keys of the post-quantum types (`ML_DSA_65`, from protocol version 16) are derived from the wallet's 64 byte BIP39 seed, not from its extended private key. An `HDPrivateKey` export restores the wallet's Core keys and secp256k1 identity keys but **not** its post-quantum identity keys. For that reason a wallet that has a BIP39 seed but no mnemonic (made from a seed, or whose mnemonic was cleared) has no default export: `exportWallet()` throws, and the caller chooses `exportWallet('seed')` or `exportWallet('HDPrivateKey')`. To back those up, export the mnemonic, or `'seed'` (the BIP39 seed as hex) and restore it on the wallet's original network with `new Wallet({ seed, network: originalNetwork })`. The seed carries no network, and the network decides the post-quantum keys' derivation path, so store the network alongside the seed: restored on another network, the same seed derives different post-quantum keys. A wallet made from an HD private key has no BIP39 seed, and `'seed'` is refused for it.
