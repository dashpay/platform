import { Platform } from './Platform';

/**
 * Signs a state transition with a key of an identity of the wallet, in the scheme of the key's
 * type. The wallet derives the key's private key by the key's type (a secp256k1 key with BIP32,
 * a post-quantum key from its BIP39 seed), and dpp signs only when that private key is the
 * identity key's: it refuses another with `InvalidSignaturePublicKeyError`.
 *
 * @param {Platform} platform
 * @param {AbstractStateTransition} stateTransition
 * @param {Identity} identity
 * @param {number} [keyIndex]
 * @return {AbstractStateTransition}
 */
export async function signStateTransition(
  platform: Platform,
  stateTransition: any,
  identity: any,
  keyIndex: number = 0,
): Promise<any> {
  const { client } = platform;

  const account = await client.getWalletAccount();

  const publicKey = identity.getPublicKeyById(keyIndex);
  if (!publicKey) {
    throw new Error(`Identity ${identity.getId().toString()} has no key with id ${keyIndex}`);
  }

  const privateKey = await account.identities.getIdentityPrivateKeyById(
    identity.getId().toString(),
    keyIndex,
    publicKey.getType(),
  );

  await stateTransition.sign(publicKey, privateKey);

  return stateTransition;
}
