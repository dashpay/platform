// The BIP39 seed each wallet's HD root was made from, which post-quantum identity keys are
// derived from (`Identities#getIdentityPrivateKeyByIndex`). Set by every initialization of a
// wallet (`fromMnemonic`, `fromSeed`, ...), so it always belongs to the wallet's current root and
// does not depend on `wallet.mnemonic` staying set. Keyed by the wallet, so it is dropped with
// the wallet and held by no object a caller can inspect.
const seeds = new WeakMap();

/**
 * Records the 64 byte BIP39 seed a wallet's HD root was made from, or that it has none
 * (`null`): a wallet made from an HD private key, a key or an address.
 *
 * @param {object} wallet
 * @param {Buffer|null} seed
 */
function setBIP39Seed(wallet, seed) {
  if (seed) {
    seeds.set(wallet, seed);
  } else {
    seeds.delete(wallet);
  }
}

/**
 * Returns the 64 byte BIP39 seed the wallet's HD root was made from, or `null` when it has none.
 *
 * @param {object} wallet
 * @return {Buffer|null}
 */
function bip39SeedOf(wallet) {
  return seeds.get(wallet) || null;
}

module.exports = { setBIP39Seed, bip39SeedOf };
