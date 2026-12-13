const { is } = require('../../../utils');
const DerivableKeyChain = require('../../DerivableKeyChain/DerivableKeyChain');
const { WALLET_TYPES } = require('../../../CONSTANTS');
const KeyChainStore = require('../../KeyChainStore/KeyChainStore');
const { setBIP39Seed } = require('../bip39Seed');

/**
 * @param address
 */
module.exports = function fromAddress(address, network) {
  if (!is.address(address)) throw new Error('Expected a valid address (typeof Address or String)');
  this.walletType = WALLET_TYPES.ADDRESS;
  this.mnemonic = null;
  // No BIP39 seed: the wallet derives no post-quantum identity keys
  setBIP39Seed(this, null);
  this.address = address.toString();

  const keyChain = new DerivableKeyChain({ address, network });
  this.keyChainStore = new KeyChainStore();
  this.keyChainStore.addKeyChain(keyChain, { isMasterKeyChain: true });
};
