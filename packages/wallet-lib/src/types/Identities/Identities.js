const _ = require('lodash');
const Wallet = require('../Wallet/Wallet');
const { bip39SeedOf } = require('../Wallet/bip39Seed');

class Identities {
  constructor(wallet) {
    if (!wallet || wallet.constructor.name !== Wallet.name) throw new Error('Expected wallet to be passed as param');
    if (!_.has(wallet, 'walletId')) throw new Error('Missing walletID to create an account');

    this.walletId = wallet.walletId;

    this.storage = wallet.storage;

    // The wallet the keys are derived from: secp256k1 keys from its HD root (`keyChain`),
    // post-quantum keys from the BIP39 seed that root was made from (`bip39SeedOf`). Not
    // enumerable, so it does not show when the object is inspected.
    Object.defineProperty(this, 'wallet', { value: wallet });
  }

  /**
   * The master key chain of the wallet's current initialization, so that a wallet initialized
   * again derives both key families from its new root and seed.
   */
  get keyChain() {
    return this.wallet.keyChainStore.getMasterKeyChain();
  }

  /**
   * Whether the wallet can derive post-quantum identity keys: it has a BIP39 seed, as a wallet
   * made from a mnemonic or a seed does and one made from an HD private key does not.
   *
   * @return {boolean}
   */
  hasBIP39Seed() {
    return bip39SeedOf(this.wallet) !== null;
  }
}

Identities.prototype.getIdentityHDKeyById = require('./methods/getIdentityHDKeyById');
Identities.prototype.getIdentityHDKeyByIndex = require('./methods/getIdentityHDKeyByIndex');
Identities.prototype.getIdentityPrivateKeyById = require('./methods/getIdentityPrivateKeyById');
Identities.prototype.getIdentityPrivateKeyByIndex = require('./methods/getIdentityPrivateKeyByIndex');
Identities.prototype.getIdentityIds = require('./methods/getIdentityIds');

module.exports = Identities;
