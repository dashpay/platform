import loadWasmDpp, { IdentityPublicKey, publicKeyDataFromPrivateKey } from '@dashevo/wasm-dpp';

const getIdentityFixture = require('@dashevo/wasm-dpp/lib/test/fixtures/getIdentityFixture');

/**
 * An identity of the account at `identityFixtureIndex` (0 by default), with a MASTER (id 0), a
 * HIGH (id 1) and a CRITICAL (id 2) authentication key derived by the wallet at that index, as it
 * registers them: the MASTER key of `masterKeyType`, the others of `keyType`.
 */
export async function createIdentityFixtureInAccount(
  account,
  keyType: number = IdentityPublicKey.TYPES.ML_DSA_65,
  identityFixtureIndex: number = 0,
  masterKeyType: number = IdentityPublicKey.TYPES.ML_DSA_65_ECDSA_P384,
) {
  await loadWasmDpp();

  const identityFixture = await getIdentityFixture();

  const securityLevels = [
    IdentityPublicKey.SECURITY_LEVELS.MASTER,
    IdentityPublicKey.SECURITY_LEVELS.HIGH,
    IdentityPublicKey.SECURITY_LEVELS.CRITICAL,
  ];

  const publicKeys = await Promise.all(securityLevels.map(async (securityLevel, keyId) => {
    // Key 0 is the MASTER key
    const type = keyId === 0 ? masterKeyType : keyType;
    const privateKey = await account.identities
      .getIdentityPrivateKeyByIndex(identityFixtureIndex, keyId, type);

    const publicKey = new IdentityPublicKey(1);
    publicKey.setId(keyId);
    publicKey.setType(type);
    publicKey.setData(Buffer.from(publicKeyDataFromPrivateKey(type, privateKey)));
    publicKey.setSecurityLevel(securityLevel);

    return publicKey;
  }));

  identityFixture.setPublicKeys(publicKeys);

  account.storage
    .getWalletStore(account.walletId)
    .insertIdentityIdAtIndex(
      identityFixture.getId().toString(),
      identityFixtureIndex,
    );

  return identityFixture;
}
