const { is } = require('../../../utils');
const DerivableKeyChain = require('../../DerivableKeyChain/DerivableKeyChain');
const { WALLET_TYPES } = require('../../../CONSTANTS');
const KeyChainStore = require('../../KeyChainStore/KeyChainStore');
const { setBIP39Seed } = require('../bip39Seed');

/**
 * Will set a wallet to work with a mnemonic (keychain, walletType & HDPrivateKey)
 * @param privateKey
 */
module.exports = function fromPrivateKey(privateKey, network) {
  if (!is.privateKey(privateKey)) throw new Error('Expected a valid private key (typeof PrivateKey or String)');
  this.walletType = WALLET_TYPES.PRIVATEKEY;
  this.mnemonic = null;
  // No BIP39 seed: the wallet derives no post-quantum identity keys
  setBIP39Seed(this, null);
  this.privateKey = privateKey;

  const keyChain = new DerivableKeyChain({ privateKey, network });
  this.keyChainStore = new KeyChainStore();
  this.keyChainStore.addKeyChain(keyChain, { isMasterKeyChain: true });
};
