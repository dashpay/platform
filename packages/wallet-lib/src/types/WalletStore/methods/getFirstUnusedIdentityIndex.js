/**
 * Returns the lowest identity index (derivation slot) no identity is stored at.
 *
 * @return {number}
 */
function getFirstUnusedIdentityIndex() {
  let identityIndex = 0;
  while (this.getIdentityIdByIndex(identityIndex)) {
    identityIndex += 1;
  }

  return identityIndex;
}

module.exports = getFirstUnusedIdentityIndex;
