const { Networks } = require('@dashevo/dashcore-lib');
const { default: loadDpp } = require('@dashevo/wasm-dpp');
const { bip39SeedOf } = require('../../Wallet/bip39Seed');

/**
 * Returns the private key of an identity key, in the form dpp takes it: the 32 byte secp256k1
 * private key of an ECDSA_SECP256K1 or ECDSA_HASH160 key; the 32 byte seed of an ML_DSA_65,
 * SLH_DSA_SHA2_128S or ML_DSA_65_HASH256 key; the 64 byte key pair seed (`d || z`) of an
 * ML_KEM_768 or ML_KEM_1024 key, which decrypts and never signs; the 80 bytes of an
 * ML_DSA_65_ECDSA_P384 key, the ML-DSA-65 seed followed by the P-384 scalar; or the 112 bytes of
 * an ML_KEM_768_ECDH_P384 key, the ML-KEM seed followed by the P-384 scalar, which decrypts and
 * never signs either. Use the length of the result: it depends on the key type.
 *
 * A secp256k1 key is derived with BIP32 at DIP-9's identity authentication path
 * (`getIdentityHDKeyByIndex`). Every other key type above is derived from the wallet's BIP39
 * seed in the Dash hardened tree, by key-wallet through wasm-dpp, as the Rust wallet derives
 * it, so one mnemonic gives the same keys in every client. A standalone ECDSA_P384 key is
 * derived in another tree, which this method does not reach: it rejects that key type. A wallet
 * made from an HD private key has no BIP39 seed and derives secp256k1 keys only.
 *
 * @param {number} identityIndex - Identity index
 * @param {number} keyIndex - Key index
 * @param {number} keyType - Identity key type (`IdentityPublicKey.TYPES`)
 * @return {Promise<Buffer>}
 */
async function getIdentityPrivateKeyByIndex(identityIndex, keyIndex, keyType) {
  const dpp = await loadDpp();

  if (keyType === dpp.KeyType.ECDSA_SECP256K1 || keyType === dpp.KeyType.ECDSA_HASH160) {
    return this.getIdentityHDKeyByIndex(identityIndex, keyIndex).privateKey.toBuffer();
  }

  const seed = bip39SeedOf(this.wallet);
  if (!seed) {
    throw new Error(
      `Cannot derive identity key ${keyIndex} of identity ${identityIndex}: a key of type `
      + `${dpp.KeyType[keyType] || keyType} is derived from the wallet's BIP39 seed, and a wallet `
      + 'made from an HD private key has none. Use a wallet made from a mnemonic or a seed.',
    );
  }

  // The coin type of the path follows the network the wallet is configured for, so a wallet
  // and the same mnemonic imported on the same network derive the same keys. (The secp256k1
  // path follows its HD root's network instead, which a generated mnemonic leaves at testnet;
  // that path is kept as it is, so existing keys and addresses do not move.)
  const network = Networks.get(this.wallet.network) === Networks.livenet ? 'mainnet' : 'testnet';

  return Buffer.from(dpp.deriveHardenedIdentityPrivateKey(
    seed,
    network,
    keyType,
    identityIndex,
    keyIndex,
  ));
}

module.exports = getIdentityPrivateKeyByIndex;
