const {
  is,
  seedToHDPrivateKey,
} = require('../../../utils');
const { setBIP39Seed } = require('../bip39Seed');

const BIP39_SEED_LENGTH = 64;

/**
 * Will set a wallet to work with a seed (HDPrivateKey)
 * fixme: Term seed is often use, but we might want to rename to fromHDPrivateKey
 * @param seed
 */
module.exports = function fromSeed(seed, network) {
  if (!is.seed(seed)) throw new Error('Expected a valid seed (typeof string)');
  // Without a network, the wallet's own: an initialization again with the seed alone keeps the
  // root's network label, which decides the identity key path and the wallet id
  const rootNetwork = network === undefined ? this.network : network;
  this.fromHDPrivateKey(seedToHDPrivateKey(seed, rootNetwork));
  // The seed bytes the root is made from (`HDPrivateKey.fromSeed` reads a hex string). Only a
  // 64 byte BIP39 seed derives post-quantum identity keys.
  const seedBytes = Buffer.from(seed.toString(), 'hex');
  setBIP39Seed(this, seedBytes.length === BIP39_SEED_LENGTH ? seedBytes : null);
};
