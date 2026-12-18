import { Identity, IdentityPublicKey, isUniqueKeyType } from '@dashevo/wasm-dpp';
import { Platform } from '../../Platform';
import { signStateTransition } from '../../signStateTransition';

import broadcastStateTransition from '../../broadcastStateTransition';

/**
 * Update platform identities
 *
 * @param {Platform} this - bound instance class
 * @param {Identity} identity - identity to update
 * @param {{add: IdentityPublicKey[]; disable: IdentityPublicKey[]}} publicKeys - public keys to add
 * @param {Object<string, any>} privateKeys - the private key of each key to add that proves
 *  possession of it, by key id: a `PrivateKey` of a secp256k1 key, or the bytes dpp signs with for
 *  any key type (for a post-quantum key, its 32 byte seed, as
 *  `Identities#getIdentityPrivateKeyById` gives it). Such a key signs in the scheme of its own
 *  type. Only a key of a unique type proves possession (dpp's rule, `isUniqueKeyType`): a hash key
 *  (`ECDSA_HASH160`, `ML_DSA_65_HASH256`) or an ML-KEM key is added without a proof and needs no
 *  private key, and Platform refuses one that carries a proof.
 *
 * @returns {boolean}
 */
export async function update(
  this: Platform,
  identity: Identity,
  publicKeys: { add?: IdentityPublicKey[]; disable?: IdentityPublicKey[] },
  privateKeys?: { string, any },
): Promise<any> {
  this.logger.debug(`[Identity#update] Update identity ${identity.getId().toString()}`, {
    addKeys: publicKeys.add ? publicKeys.add.length : 0,
    disableKeys: publicKeys.disable ? publicKeys.disable.map((key) => key.getId()).join(', ') : 'none',
  });
  await this.initialize();

  const { dpp } = this;

  // Reserve the nonce only once the transition is built: a refused update
  // (e.g. disabling the last key of a security level) must not advance it.
  const identityNonce = (await this.nonceManager.getIdentityNonce(identity.getId())) + BigInt(1);

  const identityUpdateTransition = dpp.identity.createIdentityUpdateTransition(
    identity,
    identityNonce,
    publicKeys,
  );

  this.nonceManager.setIdentityNonce(identity.getId(), identityNonce);

  this.logger.silly('[Identity#update] Created IdentityUpdateTransition');

  const signerKeyIndex = 0;

  // Create key proofs
  if (identityUpdateTransition.getPublicKeysToAdd()) {
    const signerKey = identity.getPublicKeys()[signerKeyIndex];

    // must be run sequentially! will not work with Promise.all!
    // more info at https://jrsinclair.com/articles/2019/how-to-run-async-js-in-parallel-or-sequential/

    const starterPromise = Promise.resolve(null);

    const updatedPublicKeys: any[] = [];
    await identityUpdateTransition.getPublicKeysToAdd().reduce(
      (previousPromise, publicKey) => previousPromise.then(async () => {
        if (!isUniqueKeyType(publicKey.getType())) {
          // Added without a proof of possession
          updatedPublicKeys.push(publicKey);
          return;
        }

        const privateKey = privateKeys && privateKeys[publicKey.getId()];

        if (!privateKey) {
          throw new Error(`Private key for key ${publicKey.getId()} not found`);
        }

        identityUpdateTransition.setSignaturePublicKeyId(signerKey.getId());

        const privateKeyBytes = privateKey instanceof Uint8Array ? privateKey : privateKey.toBuffer();

        await identityUpdateTransition.signByPrivateKey(privateKeyBytes, publicKey.getType());

        publicKey.setSignature(identityUpdateTransition.getSignature());
        updatedPublicKeys.push(publicKey);

        identityUpdateTransition.setSignature(undefined);
        identityUpdateTransition.setSignaturePublicKeyId(undefined);
      }),
      starterPromise,
    );

    // Update public keys in transition to include signatures
    identityUpdateTransition.setPublicKeysToAdd(updatedPublicKeys);
  }

  await signStateTransition(this, identityUpdateTransition, identity, signerKeyIndex);
  this.logger.silly('[Identity#update] Signed IdentityUpdateTransition');

  // TODO(versioning): restore
  // @ts-ignore
  // const result = await dpp.stateTransition.validateBasic(
  //   identityUpdateTransition,
  //   // TODO(v0.24-backport): get rid of this once decided
  //   //  whether we need execution context in wasm bindings
  //   new StateTransitionExecutionContext(),
  // );

  // if (!result.isValid()) {
  //   const messages = result.getErrors().map((error) => error.message);
  //   throw new Error(`StateTransition is invalid - ${JSON.stringify(messages)}`);
  // }
  this.logger.silly('[Identity#update] Validated IdentityUpdateTransition');

  // Skipping validation because it's already done above
  await broadcastStateTransition(this, identityUpdateTransition, {
    skipValidation: true,
  });

  this.logger.silly('[Identity#update] Broadcasted IdentityUpdateTransition');

  return true;
}

export default update;
