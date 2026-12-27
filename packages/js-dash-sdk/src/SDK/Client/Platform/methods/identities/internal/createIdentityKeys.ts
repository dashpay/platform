import {
  IdentityPublicKey,
  getKeyTypeInitialProtocolVersion,
  getLatestProtocolVersion,
  publicKeyDataFromPrivateKey,
  validateIdentityPublicKeysStructure,
} from '@dashevo/wasm-dpp';
import { Platform } from '../../../Platform';

/**
 * The keys a new identity registers, and the private keys that sign their proofs of possession.
 */
export interface IdentityKeys {
  /** The identity's index in the wallet, which its keys are derived at */
  identityIndex: number,
  /** The keys, by id */
  publicKeys: IdentityPublicKey[],
  /** The private key of each key, in the form dpp signs with */
  privateKeys: Buffer[],
}

/**
 * Derives the keys of the identity at `identityIndex` of the wallet, and checks them as
 * Platform at `protocolVersion` checks the keys of an identity create, so that a registration
 * is refused before it funds anything.
 *
 * Every identity registers four keys, the key id being the key's index in the wallet:
 * AUTHENTICATION MASTER (0), AUTHENTICATION HIGH (1), AUTHENTICATION CRITICAL (2) and
 * TRANSFER CRITICAL (3). They are ML_DSA_65 keys on a network at the protocol version that key
 * type exists from (`getKeyTypeInitialProtocolVersion`) or later, derived from the wallet's
 * BIP39 seed as the Rust wallet derives them, and secp256k1 keys on a network at an earlier
 * version, which knows no ML_DSA_65 keys. A wallet made from an HD private key has no BIP39 seed
 * and is refused at the later versions.
 *
 * A protocol version the bundled DPP does not know is refused: its rules for the keys are not
 * known, so the keys cannot be checked.
 *
 * @param {Platform} this
 * @param {number} identityIndex - the identity's index in the wallet
 * @param {number} protocolVersion - the protocol version the network runs
 * @param {Account} [account] - the wallet account to derive the keys with; the client's default
 *  account when not given
 * @return {Promise<IdentityKeys>}
 */
export async function createIdentityKeys(
  this: Platform,
  identityIndex: number,
  protocolVersion: number,
  account?: any,
): Promise<IdentityKeys> {
  await this.initialize();

  const latestProtocolVersion = getLatestProtocolVersion();
  if (protocolVersion > latestProtocolVersion) {
    throw new Error(
      `The network runs protocol version ${protocolVersion}, which this SDK does not know (it `
      + `knows up to ${latestProtocolVersion}), so it cannot check the keys of an identity for `
      + 'it. Update the SDK.',
    );
  }

  const walletAccount = account || await this.client.getWalletAccount();

  const { TYPES, PURPOSES, SECURITY_LEVELS } = IdentityPublicKey;

  const keyType = protocolVersion >= getKeyTypeInitialProtocolVersion(TYPES.ML_DSA_65)
    ? TYPES.ML_DSA_65
    : TYPES.ECDSA_SECP256K1;

  const keySlots = [
    { purpose: PURPOSES.AUTHENTICATION, securityLevel: SECURITY_LEVELS.MASTER },
    { purpose: PURPOSES.AUTHENTICATION, securityLevel: SECURITY_LEVELS.HIGH },
    { purpose: PURPOSES.AUTHENTICATION, securityLevel: SECURITY_LEVELS.CRITICAL },
    { purpose: PURPOSES.TRANSFER, securityLevel: SECURITY_LEVELS.CRITICAL },
  ];

  const publicKeys: IdentityPublicKey[] = [];
  const privateKeys: Buffer[] = [];

  for (let keyId = 0; keyId < keySlots.length; keyId += 1) {
    const { purpose, securityLevel } = keySlots[keyId];

    const privateKey = await walletAccount.identities
      .getIdentityPrivateKeyByIndex(identityIndex, keyId, keyType);

    const publicKey = new IdentityPublicKey(1);
    publicKey.setId(keyId);
    publicKey.setType(keyType);
    publicKey.setPurpose(purpose);
    publicKey.setSecurityLevel(securityLevel);
    publicKey.setData(Buffer.from(publicKeyDataFromPrivateKey(keyType, privateKey)));

    publicKeys.push(publicKey);
    privateKeys.push(privateKey);
  }

  // The keys go to the check serialized, as its wasm module decodes them
  const result = validateIdentityPublicKeysStructure(
    publicKeys.map((publicKey) => publicKey.toBuffer()),
    true,
    protocolVersion,
  );
  if (!result.isValid()) {
    const messages = result.getErrors().map((error) => error.message);
    throw new Error(
      `Platform at protocol version ${protocolVersion} would refuse the keys of identity `
      + `${identityIndex}: ${messages.join('; ')}`,
    );
  }

  return { identityIndex, publicKeys, privateKeys };
}

export default createIdentityKeys;
