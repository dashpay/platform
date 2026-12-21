import { expect } from '../helpers/chai.ts';
import init, * as sdk from '../../../dist/sdk.compressed.js';
import { prefetchLocalReady } from '../helpers/trustedContext.ts';
import { wasmFunctionalTestRequirements, createTestSignerAndKey } from '../fixtures/requiredTestData.ts';

/**
 * Identity state transition tests for wasm-sdk.
 *
 * Tests verify identity state transition methods work correctly against a local platform.
 * They require SDK_TEST_DATA=true when starting the platform to seed test identities with credits.
 *
 * Test identities:
 * - Identity 1: 4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi (100 DASH worth of credits)
 * - Identity 2: 8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR
 * - Identity 3: CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8
 *
 * Key indices:
 * - 0: MASTER level AUTHENTICATION key (ECDSA_SECP256K1)
 * - 1: CRITICAL level AUTHENTICATION key (ECDSA_SECP256K1)
 * - 2: HIGH level AUTHENTICATION key (ECDSA_SECP256K1)
 * - 3: CRITICAL level TRANSFER key (ECDSA_HASH160) - for credit transfers
 */

describe('Identity State Transitions', function describeIdentityStateTransitions() {
  this.timeout(60000);

  let client: sdk.WasmSdk;
  const testData = wasmFunctionalTestRequirements();

  before(async () => {
    await init();
    const context = await prefetchLocalReady();
    const builder = sdk.WasmSdkBuilder.local().withTrustedContext(context);
    client = await builder.build();
  });

  after(async () => {
    // Wait a bit for any pending operations to settle before freeing
    await new Promise((resolve) => { setTimeout(resolve, 100); });
    if (client) {
      try {
        client.free();
      } catch (err) {
        // Ignore errors from double-free or borrow issues
        // These can happen if a test timed out with pending operations
        // eslint-disable-next-line no-console
        console.log('Note: client.free() error (may be harmless):', (err as Error).message);
      }
    }
  });

  describe('identityCreditTransfer()', () => {
    it('should transfer credits between identities', async () => {
      // Identity 1 transfers credits to Identity 2
      // Key index 3 is the TRANSFER purpose key (ECDSA_HASH160)
      const { signer } = createTestSignerAndKey(sdk, 1, 3);

      // Fetch the sender identity
      const identity = await client.getIdentity(testData.identityId);

      // Force refresh the nonce cache to ensure we get the latest nonce from platform
      // This is needed because other tests may have used nonces and the cache is stale
      await client.refreshIdentityNonce(sdk.Identifier.fromBase58(testData.identityId));

      const result = await client.identityCreditTransfer({
        identity,
        recipientId: testData.identityId2,
        amount: 100000n,
        signer,
      });

      expect(result).to.exist();
      expect(result.senderBalance).to.exist();
      expect(result.recipientBalance).to.exist();
    });
  });

  describe('identityUpdate()', () => {
    // The temporary HIGH key the add test adds and the disable test disables. The seeded HIGH
    // key, which does not expire, stays enabled and stands in for it.
    let temporaryHighKeyId: number | undefined;

    it('should add public keys to identity', async () => {
      // Wait for previous operations to be fully processed
      await new Promise((resolve) => { setTimeout(resolve, 2000); });

      // Identity update requires MASTER key (key index 0) for signing the transition
      const { signer } = createTestSignerAndKey(sdk, 1, 0);

      // Fetch the identity
      const identity = await client.getIdentity(testData.identityId);
      expect(identity).to.exist();

      // Get the current number of public keys
      const publicKeysBefore = identity.publicKeys;
      const keyCountBefore = publicKeysBefore.length;

      // Generate a new random key pair for the new public key
      const newKeyPair = sdk.WasmSdk.generateKeyPair('testnet');
      const newPublicKeyData = Uint8Array.from(
        newKeyPair.publicKey.match(/.{2}/g).map((byte: string) => parseInt(byte, 16)),
      );

      // IMPORTANT: The signer must also have the new key's private key
      // so it can sign the key proof for the new key being added
      const newPrivateKey = sdk.PrivateKey.fromHex(newKeyPair.privateKeyHex, 'testnet');
      signer.addKey(newPrivateKey);

      // A temporary HIGH key for the disable test.
      const temporaryKeyPair = sdk.WasmSdk.generateKeyPair('testnet');
      signer.addKey(sdk.PrivateKey.fromHex(temporaryKeyPair.privateKeyHex, 'testnet'));
      const temporaryPublicKeyData = Uint8Array.from(
        temporaryKeyPair.publicKey.match(/.{2}/g).map((byte: string) => parseInt(byte, 16)),
      );
      // From protocol version 16 a secp256k1 AUTHENTICATION key may be added only as a
      // temporary key: one that expires within 14 days of the block that adds it and has a
      // budget of at most 10 Dash. So the keys expire in a week and may spend 1 Dash each.
      const publicKeysToAdd = [
        { data: newPublicKeyData, securityLevel: 'MEDIUM' },
        { data: temporaryPublicKeyData, securityLevel: 'HIGH' },
      ].map(({ data, securityLevel }) => (
        new sdk.IdentityPublicKeyInCreation({
          keyId: 0, // will be overwritten by SDK to next available
          purpose: 'AUTHENTICATION',
          securityLevel,
          keyType: 'ECDSA_SECP256K1',
          isReadOnly: false,
          data,
          totalBudget: BigInt(100_000_000_000),
          expiresAt: BigInt(Date.now() + 7 * 24 * 60 * 60 * 1000),
        })
      ));

      await client.identityUpdate({
        identity,
        addPublicKeys: publicKeysToAdd,
        signer,
      });

      // Wait for the platform to process the update
      await new Promise((resolve) => { setTimeout(resolve, 2000); });

      // Verify the update by fetching the identity again
      const updatedIdentity = await client.getIdentity(testData.identityId);
      const publicKeysAfter = updatedIdentity.publicKeys;
      expect(publicKeysAfter.length).to.equal(keyCountBefore + 2);

      const idsBefore = new Set(publicKeysBefore.map((key) => key.keyId));
      const addedHighKeys = publicKeysAfter.filter(
        (key) => !idsBefore.has(key.keyId) && key.securityLevel === 'HIGH',
      );
      expect(addedHighKeys).to.have.lengthOf(1);
      temporaryHighKeyId = addedHighKeys[0].keyId;
    });

    it('should disable a public key on identity', async () => {
      // Identity update requires MASTER key (key index 0)
      const { signer } = createTestSignerAndKey(sdk, 1, 0);

      // Fetch the identity
      const identity = await client.getIdentity(testData.identityId);
      expect(identity).to.exist();

      // The temporary HIGH key the previous test added, and the seeded HIGH key that stands
      // in for it: enabled and without an expiry, as the SDK judges without a clock.
      const { publicKeys } = identity;
      const keyToDisable = publicKeys.find((key) => key.keyId === temporaryHighKeyId);
      expect(keyToDisable).to.exist();
      const seededHighKey = publicKeys.find(
        (key) => key.keyId !== temporaryHighKeyId
          && key.securityLevel === 'HIGH'
          && key.purpose === 'AUTHENTICATION'
          && key.expiresAt === undefined
          && key.disabledAt === undefined,
      );
      expect(seededHighKey).to.exist();

      const keyIdToDisable = keyToDisable.keyId;

      await client.identityUpdate({
        identity,
        disablePublicKeys: [keyIdToDisable],
        signer,
      });

      // Wait for the platform to process the update
      await new Promise((resolve) => { setTimeout(resolve, 2000); });

      // Verify the key was disabled by fetching the identity again
      const updatedIdentity = await client.getIdentity(testData.identityId);
      const disabledKey = updatedIdentity.publicKeys
        .find((key) => key.keyId === keyIdToDisable);

      // The key should still exist but have a disabledAt timestamp
      expect(disabledKey).to.exist();
      expect(disabledKey.disabledAt).to.exist();
      const standIn = updatedIdentity.publicKeys
        .find((key) => key.keyId === seededHighKey.keyId);
      expect(standIn.disabledAt).to.equal(undefined);
    });
  });

  describe('identityCreditWithdrawal()', () => {
    it('should withdraw credits from platform', async () => {
      // Use the TRANSFER key (index 3) for withdrawal
      const { signer } = createTestSignerAndKey(sdk, 1, 3);

      // Get the identity
      const identity = await client.getIdentity(testData.identityId);
      expect(identity).to.exist();

      // Refresh nonce to ensure we have the latest
      await client.refreshIdentityNonce(sdk.Identifier.fromBase58(testData.identityId));

      // Small delay to avoid nonce race conditions in rapid test runs
      await new Promise((resolve) => { setTimeout(resolve, 500); });

      // Withdraw credits - not specifying toAddress means withdrawal
      // will be to the identity's registered withdrawal address
      // Since protocol v14 the minimum is 1000000 credits plus the Core fee of the
      // asset unlock transaction (190000 credits at 1 duff per byte), because that
      // fee is carved out of the withdrawn amount; maximum is 50000000000000
      // (500 Dash) up to protocol version 15, and from 16 400000000000000 (4000 Dash)
      // plus that Core fee, so the output can be 4000 Dash exactly
      const remainingBalance = await client.identityCreditWithdrawal({
        identity,
        amount: 2000000n, // Must be >= 1000000 + Core fee
        coreFeePerByte: 1,
        signer,
      });

      expect(remainingBalance).to.exist();
    });
  });

  describe('identityTopUp()', () => {
    it.skip('should top up identity balance', async () => {
      // This test requires an asset lock proof which needs:
      // 1. A funded wallet with Dash
      // 2. Creating an asset lock transaction on core chain
      // 3. Waiting for instant send lock or chain confirmation
      // This is complex to set up in functional tests
    });
  });

  describe('identityCreate()', () => {
    it.skip('should create a new identity', async () => {
      // This test requires an asset lock proof from core blockchain
      // Similar complexity to identityTopUp
    });
  });
});
