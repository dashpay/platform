/**
 * Returns the identity index (the derivation slot) an identity id is stored at, or `undefined`
 * when the wallet holds no such identity. The slot is the index the id was stored at, not its
 * position among the stored ids: a wallet may hold an identity at slot 1 with slot 0 unused.
 *
 * @param {string} identityId
 * @return {number|undefined}
 */
function getIdentityIndexById(identityId) {
  const entry = [...this.state.identities.entries()]
    .find(([, storedIdentityId]) => storedIdentityId === identityId);

  return entry ? entry[0] : undefined;
}

module.exports = getIdentityIndexById;
