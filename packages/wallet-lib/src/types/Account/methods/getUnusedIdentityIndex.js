/**
 *
 * @return {Promise<number>}
 */
async function getUnusedIdentityIndex() {
  // Force identities sync before return unused index
  await this.getWorker('IdentitySyncWorker').execWorker();

  // The lowest slot no identity is stored at: the stored ids' positions are not their slots
  // when a slot below them is unused
  return this.storage.getWalletStore(this.walletId).getFirstUnusedIdentityIndex();
}

module.exports = getUnusedIdentityIndex;
