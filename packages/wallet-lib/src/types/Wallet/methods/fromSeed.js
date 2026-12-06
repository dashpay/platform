const {
  is,
  seedToHDPrivateKey,
} = require('../../../utils');

/**
 * Will set a wallet to work with a seed (HDPrivateKey)
 * fixme: Term seed is often use, but we might want to rename to fromHDPrivateKey
 * @param seed
 */
module.exports = function fromSeed(seed, network) {
  if (!is.seed(seed)) throw new Error('Expected a valid seed (typeof string)');
  this.fromHDPrivateKey(seedToHDPrivateKey(seed, network));
  // Kept for the keys BIP32 does not derive: a 64 byte BIP39 seed derives post-quantum
  // identity keys (`Identities#getIdentityPrivateKeyByIndex`).
  this.seed = seed;
};
