import { Platform } from '../../Platform';
import broadcastStateTransition from '../../broadcastStateTransition';
import { PlatformProofVerificationUnavailableError } from '../../../../../errors/PlatformProofVerificationUnavailableError';

/**
 * The asset lock a failed registration leaves, with the one-time private key that spends it.
 */
export interface RegistrationAssetLock {
  transaction: any,
  privateKey: any,
  outputIndex: number,
  /**
   * The id of the identity the lock funds, once the identity create was built; the identity
   * create may have reached the network from then on.
   */
  identityId?: any,
}

// The registration each wallet runs now, keyed by the wallet store that holds its identity
// slots, which every account of the wallet shares, so that two registrations of one wallet do
// not read the same unused identity index (`getUnusedIdentityIndex` reserves nothing). A
// registration holds it from the index read until it stores the identity's id at that index.
// In memory only: two clients of the same wallet are not serialized.
const walletRegistrations: WeakMap<object, Promise<void>> = new WeakMap();

/**
 * Waits for the wallet's earlier registrations to store their identity ids, and returns the
 * function that lets the next one run.
 */
async function takeIdentityIndexTurn(wallet: object): Promise<() => void> {
  const earlier = walletRegistrations.get(wallet) || Promise.resolve();
  let release: () => void = () => {};
  const done = new Promise<void>((resolve) => { release = resolve; });
  const turn = earlier.then(() => done);
  walletRegistrations.set(wallet, turn);

  await earlier;

  return () => {
    release();
    if (walletRegistrations.get(wallet) === turn) {
      walletRegistrations.delete(wallet);
    }
  };
}

/**
 * Returns `error` carrying `assetLock` as a non-enumerable property, so that a logged error does
 * not print the one-time key. An error that does not take the property (a frozen object, or a
 * thrown value that is not an object) is wrapped in a new `Error` whose `cause` is the original.
 */
function withAssetLock(error: unknown, assetLock: RegistrationAssetLock): unknown {
  // Explicit, so that an `assetLock` the error already holds as enumerable (which a descriptor
  // without `enumerable` would keep) is hidden too.
  const attach = (target: object) => Object.defineProperty(target, 'assetLock', {
    value: assetLock,
    enumerable: false,
    writable: false,
    configurable: true,
  });

  if (error !== null && (typeof error === 'object' || typeof error === 'function')) {
    try {
      attach(error);
      return error;
    } catch (e) {
      // Not extensible, or holding a non-configurable `assetLock`: wrapped below
    }
  }

  let description: string;
  try {
    description = error instanceof Error ? error.message : String(error);
  } catch (e) {
    description = 'an error that cannot be described';
  }

  const wrapped = new Error(
    `Identity registration failed after its asset lock was broadcast: ${description}`,
  );
  Object.defineProperty(wrapped, 'cause', { value: error, writable: true, configurable: true });
  attach(wrapped);

  return wrapped;
}

/**
 * Register identities to the platform
 *
 * Before the asset lock is funded, registration requires the proof verifier the identity
 * create's broadcast needs, and makes and checks the identity's keys against the protocol version
 * the network runs, refusing one the bundled DPP does not know (see `createIdentityKeys`), so a
 * registration that could not proceed costs nothing. That version is the `driveProtocolVersion`
 * option when given, otherwise what the network reports (`getStatus`), which no proof backs: pin
 * `driveProtocolVersion` to rely on a version you trust. Registrations of one wallet, through any
 * of its accounts, run one after another until each stores its identity's id, so that two of them
 * do not take the same identity index. The account is the client's default account when
 * `register` is called (a later switch of the default does not change it), and funds the whole
 * registration. The identity index is chosen only after a discovery pass completed: a failed
 * identity lookup refuses the registration before anything is funded.
 *
 * Discovery looks the master keys of each identity index up through DAPI without proofs. A faulty
 * node's false "not found" can put the new identity, registered with an ML_DSA_65_ECDSA_P384
 * master key, on an index that already holds a secp256k1 one; both identities stay controlled by
 * the mnemonic. The next honest sync finds both and reports the index as in conflict, after which
 * identity sync and `getUnusedIdentityIndex` refuse until the conflict is resolved by hand.
 *
 * Once the asset lock is broadcast, its funds can only be spent with the one-time private key
 * made for it, which is not persisted. Errors fall into two kinds:
 *
 * - An error before the network confirms the identity create (broadcasting the asset lock,
 *   proving it, building the identity create, broadcasting it or waiting for its result)
 *   carries the lock as `error.assetLock` (`{ transaction, privateKey, outputIndex, identityId }`,
 *   not enumerable so that a logged error does not print the key). A value thrown that cannot
 *   carry it is wrapped in an `Error` whose `cause` it is. `error.assetLock` does not prove that
 *   the lock is unspent: the identity create may have reached the network and been accepted (a
 *   timeout, for one). Before reusing the lock, check whether its identity exists: fetch
 *   `identities.get(error.assetLock.identityId)`, or, when `identityId` is not set because the
 *   identity create was never built, the id of
 *   `(await utils.createAssetLockProof(transaction, outputIndex)).createIdentifier()`. Only if no
 *   identity exists, register one (`utils.createAssetLockProof`,
 *   `utils.createIdentityCreateTransition`) or top one up (`utils.createIdentityTopUpTransition`)
 *   with the lock.
 * - An error after the network confirmed the identity create (fetching the identity fails, or
 *   finds none) carries no `assetLock`: the lock has funded the identity, whose id the wallet has
 *   already stored at its identity index.
 *
 * @param {number} [fundingAmount=1000000] - funding amount in duffs
 * @returns {Identity} identity - a register and funded identity
 */
export default async function register(
  this: Platform,
  fundingAmount : number = 1000000,
): Promise<any> {
  const { client } = this;

  // The account to fund the registration from: the client's default account when register is
  // called, read before the first await so that a switch of the default afterwards does not
  // change it
  const accountIndex = client.defaultAccountIndex;

  this.logger.debug(`[Identity#register] Register identity with funding amount ${fundingAmount}`);
  await this.initialize();

  // The identity create's broadcast needs a proof verifier: refused here, before anything is
  // funded, rather than after the asset lock is.
  if (!client.getPlatformProofVerifier()) {
    throw new PlatformProofVerificationUnavailableError('Identity registration');
  }

  // Resolved once: the account that funds the whole registration
  const account = await client.getWalletAccount({ index: accountIndex });
  const walletStore = account.storage.getWalletStore(account.walletId);

  let identity;
  let identityIndex;

  const endTurn = await takeIdentityIndexTurn(walletStore || account);
  try {
    const identityKeys = await this.identities.utils.createIdentityKeys(
      await account.getUnusedIdentityIndex(),
      await this.getNetworkProtocolVersion(),
      account,
    );
    this.logger.silly(`[Identity#register] Made the keys of identity ${identityKeys.identityIndex}`);

    const {
      transaction: assetLockTransaction,
      privateKey: assetLockPrivateKey,
      outputIndex: assetLockOutputIndex,
    } = await this.identities.utils.createAssetLockTransaction(fundingAmount, account);

    const assetLock: RegistrationAssetLock = {
      transaction: assetLockTransaction,
      privateKey: assetLockPrivateKey,
      outputIndex: assetLockOutputIndex,
    };

    try {
      // Broadcast Asset Lock transaction
      await account.broadcastTransaction(assetLockTransaction);
      this.logger.silly(`[Identity#register] Broadcasted asset lock transaction "${assetLockTransaction.hash}"`);

      const assetLockProof = await this.identities.utils
        .createAssetLockProof(assetLockTransaction, assetLockOutputIndex, account);
      this.logger.silly(`[Identity#register] Created asset lock proof with tx "${assetLockTransaction.hash}"`);

      let identityCreateTransition;
      ({ identity, identityCreateTransition, identityIndex } = await this.identities.utils
        .createIdentityCreateTransition(assetLockProof, assetLockPrivateKey, identityKeys));
      assetLock.identityId = identity.getId();

      this.logger.silly(`[Identity#register] Created IdentityCreateTransition with identity id "${identity.getId()}" using asset lock tx "${assetLockTransaction.hash}" `);

      // Skipping validation because it's already done in createIdentityCreateTransition
      await broadcastStateTransition(this, identityCreateTransition, {
        skipValidation: true,
      });
      this.logger.silly('[Identity#register] Broadcasted IdentityCreateTransition');
    } catch (e) {
      throw withAssetLock(e, assetLock);
    }

    // If state transition was broadcast without any errors, import identity to the account
    account.storage
      .getWalletStore(account.walletId)
      .insertIdentityIdAtIndex(
        identity.getId().toString(),
        identityIndex,
      );
  } finally {
    endTurn();
  }

  const identityId = identity.getId();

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
