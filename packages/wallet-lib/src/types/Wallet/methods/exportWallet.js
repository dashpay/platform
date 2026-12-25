const { WALLET_TYPES } = require('../../../CONSTANTS');
const { bip39SeedOf } = require('../bip39Seed');

function exportMnemonic(mnemonic) {
  if (!mnemonic) throw new Error('Wallet was not initiated with a mnemonic, can\'t export it');
  return mnemonic.toString();
}

function exportPublicKeyWallet(outputType = 'publicKey') {
  switch (outputType) {
    case 'publicKey':
      if (!this.publicKey) throw new Error('No PublicKey to export');
      return this.publicKey.toString();
    default:
      throw new Error(`Tried to export to invalid output : ${outputType}`);
  }
}

function exportAddressWallet(outputType = 'address') {
  switch (outputType) {
    case 'address':
      if (!this.address) throw new Error('No Address to export');
      return this.address.toString();
    default:
      throw new Error(`Tried to export to invalid output : ${outputType}`);
  }
}

function exportPrivateKeyWallet(outputType = 'privateKey') {
  switch (outputType) {
    case 'privateKey':
      if (!this.privateKey) throw new Error('No PrivateKey to export');
      return this.privateKey.toString();
    default:
      throw new Error(`Tried to export to invalid output : ${outputType}`);
  }
}

function exportHDWallet(outputType) {
  switch (outputType) {
    case undefined:
      // We did not define any output: the mnemonic, or the HDPrivateKey when the wallet has none
      if (this.mnemonic) {
        return exportHDWallet.call(this, 'mnemonic');
      }
      // A wallet with a 64 byte BIP39 seed (one made from such a seed, or whose mnemonic was
      // cleared) derives post-quantum identity keys from it, which the HDPrivateKey does not
      // restore: a backup that silently misses them would not be a backup, so the caller chooses
      if (bip39SeedOf(this)) {
        throw new Error(
          'The HDPrivateKey of this wallet does not restore its post-quantum identity keys, '
          + "which are derived from its BIP39 seed: export the seed with exportWallet('seed') "
          + "and keep the wallet's network with it, or export the HDPrivateKey alone with "
          + "exportWallet('HDPrivateKey')",
        );
      }
      return exportHDWallet.call(this, 'HDPrivateKey');
    case 'mnemonic':
      if (!this.mnemonic) throw new Error('Wallet was not initiated with a mnemonic, can\'t export it.');
      return exportMnemonic(this.mnemonic);
    case 'HDPrivateKey':
      // The extended key restores the wallet's Core keys and its secp256k1 identity keys, not
      // its post-quantum identity keys, which are derived from the BIP39 seed ('seed')
      if (!this.HDPrivateKey) throw new Error('No PrivateKey to export');
      return this.HDPrivateKey.toString();
    case 'seed': {
      // The 64 byte BIP39 seed the HD root was made from, as hex: a wallet made from it on the
      // original network (`new Wallet({ seed, network })`) restores the post-quantum identity
      // keys too. The seed carries no network, so the caller keeps the network with it.
      const seed = bip39SeedOf(this);
      if (!seed) throw new Error('Wallet has no BIP39 seed: it was not made from a mnemonic or a 64 byte seed');
      return seed.toString('hex');
    }
    default:
      throw new Error(`Tried to export to invalid output : ${outputType}`);
  }
}

function exportHDPublicWallet(outputType = 'HDPublicKey') {
  switch (outputType) {
    case 'HDPublicKey':
      if (!this.HDPublicKey) throw new Error('No publicKey to export');
      return this.HDPublicKey.toString();
    default:
      throw new Error(`Tried to export to invalid output : ${outputType}`);
  }
}

/**
 * Allow to export the wallet (mnemonic).
 * The default output differs from the wallet type.
 * For an HDWallet, it will be it's mnemonic, or its HDPrivateKey when it was made from one. A
 * wallet with a 64 byte BIP39 seed but no mnemonic (one made from such a seed, or whose mnemonic
 * was cleared) has no default: its HDPrivateKey does not restore its post-quantum identity keys,
 * which are derived from the seed, so the default export throws and the caller exports 'seed'
 * (keeping the network with it) or 'HDPrivateKey' explicitly. A wallet made from a shorter BIP32
 * seed derives no post-quantum keys: its default stays the HDPrivateKey, and 'seed' is
 * unavailable for it.
 * For an HDPublic wallet (watch), it's will be that HDPubKey.
 * If initiated from a private key, we output that key, similarly
 * if initiated from a public key.
 * On the case it's initiated from an address, we output it.
 *
 * @param outputType - Allow to overwrite the default output type
 * @return {Mnemonic|HDPrivateKey}
 */
module.exports = function exportWallet(outputType) {
  switch (this.walletType) {
    case WALLET_TYPES.PRIVATEKEY:
    case WALLET_TYPES.SINGLE_ADDRESS:
      return exportPrivateKeyWallet.call(this, outputType);
    case WALLET_TYPES.ADDRESS:
      return exportAddressWallet.call(this, outputType);
    case WALLET_TYPES.PUBLICKEY:
      return exportPublicKeyWallet.call(this, outputType);
    case WALLET_TYPES.HDPUBLIC:
      return exportHDPublicWallet.call(this, outputType);
    case WALLET_TYPES.HDWALLET:
      return exportHDWallet.call(this, outputType);
    default:
      throw new Error('Trying to export from an unknown wallet type');
  }
};
