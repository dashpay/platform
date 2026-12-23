import { PrivateKey } from '@dashevo/dashcore-lib';
import { IdentityPublicKey } from '@dashevo/wasm-dpp';
import { Platform } from '../../../Platform';
import { IdentityKeys } from './createIdentityKeys';

/**
 * Creates the identity create transition of the wallet's next identity, funded by an asset lock
 * @param {Platform} this
 * @param {AssetLockProof} assetLockProof - asset lock transaction proof
 *  for the identity create transition
 * @param {PrivateKey} assetLockPrivateKey - private key used in asset lock
 * @param {IdentityKeys} [identityKeys] - the identity's keys, made and checked before the asset
 *  lock was broadcast (`createIdentityKeys`). Without them, the keys of the wallet's first
 *  unused identity index are made for the protocol version the network runs.
 * @return {{identity: Identity, identityCreateTransition: IdentityCreateTransition}}
 *  - identity, state transition and index of the key used to create it
 * that can be used to sign registration/top-up state transition
 */
export async function createIdentityCreateTransition(
  this : Platform,
  assetLockProof: any,
  assetLockPrivateKey: PrivateKey,
  identityKeys?: IdentityKeys,
): Promise<{ identity: any, identityCreateTransition: any, identityIndex: number }> {
  const platform = this;
  await platform.initialize();

  const { dpp } = platform;

  let keys = identityKeys;
  if (!keys) {
    const account = await platform.client.getWalletAccount();
    keys = await platform.identities.utils.createIdentityKeys(
      await account.getUnusedIdentityIndex(),
      await platform.getNetworkProtocolVersion(),
    ) as IdentityKeys;
  }

  const { identityIndex, publicKeys, privateKeys } = keys;

  // Create Identity
  const identity = dpp.identity.create(
    assetLockProof.createIdentifier(),
    publicKeys,
  );

  // Create ST
  const identityCreateTransition = dpp.identity.createIdentityCreateTransition(
    identity,
    assetLockProof,
  );

  // Each key proves possession of its private key: it signs the transition in the scheme of
  // its own type.
  const transitionPublicKeys = identityCreateTransition.getPublicKeys();

  transitionPublicKeys.forEach((transitionPublicKey, index) => {
    identityCreateTransition.signByPrivateKey(
      privateKeys[index],
      transitionPublicKey.getType(),
    );

    transitionPublicKey.setSignature(identityCreateTransition.getSignature());

    identityCreateTransition.setSignature(undefined);
  });

  // Set public keys back after updating their signatures
  identityCreateTransition.setPublicKeys(transitionPublicKeys);

  // Sign and validate state transition

  identityCreateTransition
    .signByPrivateKey(assetLockPrivateKey.toBuffer(), IdentityPublicKey.TYPES.ECDSA_SECP256K1);

  // TODO(versioning): restore
  // @ts-ignore
  // const result = await dpp.stateTransition.validateBasic(
  //   identityCreateTransition,
  //   // TODO(v0.24-backport): get rid of this once decided
  //   //  whether we need execution context in wasm bindings
  //   new StateTransitionExecutionContext(),
  // );

  // if (!result.isValid()) {
  //   const messages = result.getErrors().map((error) => error.message);
  //   throw new Error(`StateTransition is invalid - ${JSON.stringify(messages)}`);
  // }

  return { identity, identityCreateTransition, identityIndex };
}

export default createIdentityCreateTransition;
