/**
 * Returns the lowest identity index no identity of the wallet is known at, after a discovery
 * pass has completed. Rejects when the pass does not complete (a lookup fails, or a slot's master
 * keys resolve to different identities), so that no slot is chosen from an incomplete scan.
 *
 * @return {Promise<number>}
 */
async function getUnusedIdentityIndex() {
  // A discovery pass that must complete: `execWorker` reports a failed pass as an 'error' event
  // and resolves anyway, which suits background syncs but not choosing a slot to fund. `execute`
  // joins the pass a background sync is running, if any, and rejects when it fails.
  await this.getWorker('IdentitySyncWorker').execute();

  // The lowest slot no identity is stored at: the stored ids' positions are not their slots
  // when a slot below them is unused
  return this.storage.getWalletStore(this.walletId).getFirstUnusedIdentityIndex();
}

module.exports = getUnusedIdentityIndex;
