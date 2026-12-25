/**
 *
 * @param {string} identityId
 * @param {number} keyIndex
 * @return {HDPrivateKey}
 */
function getIdentityHDKeyById(identityId, keyIndex) {
  // The slot the identity was stored at, which its keys are derived at
  const identityIndex = this.storage
    .getWalletStore(this.walletId)
    .getIdentityIndexById(identityId);

  if (identityIndex === undefined) {
    throw new Error(`Identity with ID ${identityId} is not associated with wallet, or it's not synced`);
  }

  return this.getIdentityHDKeyByIndex(identityIndex, keyIndex);
}

module.exports = getIdentityHDKeyById;
