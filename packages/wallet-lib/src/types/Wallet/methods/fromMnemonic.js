const { Mnemonic } = require('@dashevo/dashcore-lib');
const {
  mnemonicToHDPrivateKey,
  is,
} = require('../../../utils');
const { setBIP39Seed } = require('../bip39Seed');
const DerivableKeyChain = require('../../DerivableKeyChain/DerivableKeyChain');
const KeyChainStore = require('../../KeyChainStore/KeyChainStore');
const { WALLET_TYPES } = require('../../../CONSTANTS');

/**
 * Will set a wallet to work with a mnemonic (keychain, walletType & HDPrivateKey)
 * @param mnemonic
 */
module.exports = function fromMnemonic(mnemonic, network, passphrase = '') {
  if (!is.mnemonic(mnemonic)) {
    throw new Error('Expected a valid mnemonic (typeof String or Mnemonic)');
  }
  const trimmedMnemonic = mnemonic.toString().trim();
  this.walletType = WALLET_TYPES.HDWALLET;
  // As we do not require the mnemonic except in this.exportWallet
  // users of wallet-lib are free to clear this prop at anytime.
  this.mnemonic = trimmedMnemonic;
  // Without a network, the wallet's own: an initialization again with the mnemonic alone keeps
  // the root's network label, which decides the identity key path and the wallet id
  const rootNetwork = network === undefined ? this.network : network;
  this.HDPrivateKey = mnemonicToHDPrivateKey(trimmedMnemonic, rootNetwork, passphrase);
  // The seed the root above is made from (`Mnemonic#toHDPrivateKey` is
  // `HDPrivateKey.fromSeed(this.toSeed(passphrase))`), from the same mnemonic and passphrase.
  setBIP39Seed(this, new Mnemonic(trimmedMnemonic).toSeed(passphrase));

  this.keyChainStore = new KeyChainStore();
  const keyChain = new DerivableKeyChain({ HDPrivateKey: this.HDPrivateKey });
  this.keyChainStore.addKeyChain(keyChain, { isMasterKeyChain: true });
};
