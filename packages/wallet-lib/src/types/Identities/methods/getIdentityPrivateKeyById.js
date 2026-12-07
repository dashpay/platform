/**
 * Returns the private key of a key of an identity of the wallet, by the identity's id, the
 * key's index and its type (see `getIdentityPrivateKeyByIndex`).
 *
 * @param {string} identityId
 * @param {number} keyIndex
 * @param {number} keyType - Identity key type (`IdentityPublicKey.TYPES`)
 * @return {Promise<Buffer>}
 */
async function getIdentityPrivateKeyById(identityId, keyIndex, keyType) {
  // The slot the identity was stored at, which its keys are derived at
  const identityIndex = this.storage
    .getWalletStore(this.walletId)
    .getIdentityIndexById(identityId);

  if (identityIndex === undefined) {
    throw new Error(`Identity with ID ${identityId} is not associated with wallet, or it's not synced`);
  }

  return this.getIdentityPrivateKeyByIndex(identityIndex, keyIndex, keyType);
}

module.exports = getIdentityPrivateKeyById;
