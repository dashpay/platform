import { Platform } from '../../Platform';
import broadcastStateTransition from '../../broadcastStateTransition';

/**
 * Register identities to the platform
 *
 * The identity's keys are made and checked against the protocol version the network runs before
 * the asset lock is broadcast, so a key set the network would refuse costs nothing (see
 * `createIdentityKeys`).
 *
 * Once the asset lock is broadcast, its funds can only be spent with the one-time private key
 * made for it. If the registration fails from then on, the error thrown carries that lock as
 * `error.assetLock` (`{ transaction, privateKey, outputIndex }`), not enumerable so that a
 * logged error does not print the key: with it, the caller can register an identity
 * (`utils.createAssetLockProof`, `utils.createIdentityCreateTransition`) or top one up
 * (`utils.createIdentityTopUpTransition`) with the locked funds. The key is not persisted.
 *
 * @param {number} [fundingAmount=1000000] - funding amount in duffs
 * @returns {Identity} identity - a register and funded identity
 */
export default async function register(
  this: Platform,
  fundingAmount : number = 1000000,
): Promise<any> {
  this.logger.debug(`[Identity#register] Register identity with funding amount ${fundingAmount}`);
  await this.initialize();

  const { client } = this;

  const account = await client.getWalletAccount();

  const identityKeys = await this.identities.utils.createIdentityKeys(
    await account.getUnusedIdentityIndex(),
    await this.getNetworkProtocolVersion(),
  );
  this.logger.silly(`[Identity#register] Made the keys of identity ${identityKeys.identityIndex}`);

  const {
    transaction: assetLockTransaction,
    privateKey: assetLockPrivateKey,
    outputIndex: assetLockOutputIndex,
  } = await this.identities.utils.createAssetLockTransaction(fundingAmount);

  let identity;
  let identityIndex;
  try {
    // Broadcast Asset Lock transaction
    await account.broadcastTransaction(assetLockTransaction);
    this.logger.silly(`[Identity#register] Broadcasted asset lock transaction "${assetLockTransaction.hash}"`);

    const assetLockProof = await this.identities.utils
      .createAssetLockProof(assetLockTransaction, assetLockOutputIndex);
    this.logger.silly(`[Identity#register] Created asset lock proof with tx "${assetLockTransaction.hash}"`);

    let identityCreateTransition;
    ({ identity, identityCreateTransition, identityIndex } = await this.identities.utils
      .createIdentityCreateTransition(assetLockProof, assetLockPrivateKey, identityKeys));

    this.logger.silly(`[Identity#register] Created IdentityCreateTransition with identity id "${identity.getId()}" using asset lock tx "${assetLockTransaction.hash}" `);

    // Skipping validation because it's already done in createIdentityCreateTransition
    await broadcastStateTransition(this, identityCreateTransition, {
      skipValidation: true,
    });
    this.logger.silly('[Identity#register] Broadcasted IdentityCreateTransition');
  } catch (e) {
    // The broadcast may have reached the network even when it failed here.
    if (e !== null && typeof e === 'object' && Object.isExtensible(e)) {
      Object.defineProperty(e, 'assetLock', {
        value: {
          transaction: assetLockTransaction,
          privateKey: assetLockPrivateKey,
          outputIndex: assetLockOutputIndex,
        },
        configurable: true,
      });
    }

    throw e;
  }

  const identityId = identity.getId();

  // If state transition was broadcast without any errors, import identity to the account
  account.storage
    .getWalletStore(account.walletId)
    .insertIdentityIdAtIndex(
      identityId.toString(),
      identityIndex,
    );

  // Acknowledge identifier to handle retry attempts to mitigate
  // state transition propagation lag
  this.fetcher.acknowledgeIdentifier(identityId);

  const registeredIdentity = await this.identities.get(identityId);

  if (registeredIdentity === null) {
    throw new Error(`Can't fetch created identity with id ${identityId}`);
  }

  // We cannot just return registeredIdentity as we want to
  // keep additional information (assetLockProof and transaction) instance
  identity.setMetadata(registeredIdentity.getMetadata());
  identity.setBalance(registeredIdentity.getBalance());
  identity.setPublicKeys(registeredIdentity.getPublicKeys());

  this.logger.debug(`[Identity#register] Registered identity "${identityId}"`);

  return identity;
}
