const { Mnemonic } = require('@dashevo/dashcore-lib');

// The seed of each wallet, made the first time it is asked for. Keyed by the wallet, so it is
// dropped with the wallet and is held by no object a caller can inspect.
const seeds = new WeakMap();

const BIP39_SEED_LENGTH = 64;

/**
 * Returns a wallet's 64 byte BIP39 seed, which post-quantum identity keys are derived from:
 * the seed of its mnemonic and passphrase (as its HD private key was made), or the seed it was
 * made from. `null` for a wallet that has none: one made from an HD private key, or from a
 * seed of another length than a BIP39 seed has.
 *
 * @param {Wallet} wallet
 * @return {Buffer|null}
 */
function bip39SeedOf(wallet) {
  if (seeds.has(wallet)) {
    return seeds.get(wallet);
  }

  let seed = null;
  if (wallet.mnemonic) {
    seed = new Mnemonic(wallet.mnemonic.toString()).toSeed(wallet.passphrase);
  } else if (wallet.seed) {
    const bytes = Buffer.from(wallet.seed.toString(), 'hex');
    if (bytes.length === BIP39_SEED_LENGTH) {
      seed = bytes;
    }
  }

  if (seed) {
    seeds.set(wallet, seed);
  }

  return seed;
}

module.exports = bip39SeedOf;
