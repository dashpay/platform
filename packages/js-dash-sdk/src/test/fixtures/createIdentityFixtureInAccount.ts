import loadWasmDpp, { IdentityPublicKey, publicKeyDataFromPrivateKey } from '@dashevo/wasm-dpp';

const getIdentityFixture = require('@dashevo/wasm-dpp/lib/test/fixtures/getIdentityFixture');

/**
 * An identity of the account at identity index 0, with a MASTER (id 0), a HIGH (id 1) and a
 * CRITICAL (id 2) authentication key of `keyType` derived by the wallet, as it registers them.
 */
export async function createIdentityFixtureInAccount(
  account,
  keyType: number = IdentityPublicKey.TYPES.ML_DSA_65,
) {
  await loadWasmDpp();

  const identityFixture = await getIdentityFixture();
  const identityFixtureIndex = 0;

  const securityLevels = [
    IdentityPublicKey.SECURITY_LEVELS.MASTER,
    IdentityPublicKey.SECURITY_LEVELS.HIGH,
    IdentityPublicKey.SECURITY_LEVELS.CRITICAL,
  ];

  const publicKeys = await Promise.all(securityLevels.map(async (securityLevel, keyId) => {
    const privateKey = await account.identities
      .getIdentityPrivateKeyByIndex(identityFixtureIndex, keyId, keyType);

    const publicKey = new IdentityPublicKey(1);
    publicKey.setId(keyId);
    publicKey.setType(keyType);
    publicKey.setData(Buffer.from(publicKeyDataFromPrivateKey(keyType, privateKey)));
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
