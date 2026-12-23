import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';

// The key key-wallet, dpp, the Rust wallet and legacy wasm-dpp pin: testnet ML_DSA_65 at
// identity 1, key 2.
const PINNED_PRIVATE_KEY = '47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf';

const hex = (bytes: Uint8Array) => Buffer.from(bytes).toString('hex');

describe('Post-quantum identity keys', () => {
  let seed: Uint8Array;

  before(async () => {
    await init();
    seed = sdk.WasmSdk.mnemonicToSeed(MNEMONIC);
  });

  describe('deriveIdentityKey()', () => {
    it('should derive the key every wallet pins, from the seed and from the mnemonic', () => {
      for (const source of [{ seed }, { mnemonic: MNEMONIC }]) {
        const key = sdk.WasmSdk.deriveIdentityKey({
          ...source,
          network: 'testnet',
          keyType: 'ml_dsa_65',
          identityIndex: 1,
          keyIndex: 2,
        });
        expect(hex(key.privateKey)).to.equal(PINNED_PRIVATE_KEY);
        expect(key.path).to.equal("m/9'/1'/5'/0'/5'/1'/2'");
        expect(key.publicKeyData).to.be.instanceOf(Uint8Array);
        expect(key.publicKeyData.length).to.equal(1952);
        key.free();
      }
    });

    it('should refuse a key type the hardened tree does not derive', () => {
      expect(() => sdk.WasmSdk.deriveIdentityKey({
        seed,
        network: 'testnet',
        keyType: 'ecdsa_secp256k1',
        identityIndex: 0,
        keyIndex: 0,
      })).to.throw();
    });

    it('should refuse both a seed and a mnemonic', () => {
      expect(() => sdk.WasmSdk.deriveIdentityKey({
        seed,
        mnemonic: MNEMONIC,
        network: 'testnet',
        keyType: 'ml_dsa_65',
        identityIndex: 0,
        keyIndex: 0,
      } as unknown as sdk.DeriveIdentityKeyOptions)).to.throw();
    });
  });

  describe('newIdentityKeys()', () => {
    it('should derive the six keys of a new identity and a signer holding those that sign', () => {
      const keys = sdk.WasmSdk.newIdentityKeys({ seed, network: 'testnet', identityIndex: 0 });
      const { publicKeys, signer } = keys;
      expect(publicKeys).to.have.length(6);
      expect(publicKeys.map((key) => key.keyId)).to.deep.equal([0, 1, 2, 3, 4, 5]);
      expect(publicKeys.map((key) => key.keyType)).to.deep.equal([
        'ML_DSA_65_ECDSA_P384',
        'ML_DSA_44',
        'ML_DSA_65',
        'ML_DSA_65',
        'ML_KEM_768_ECDH_P384',
        'ECDSA_P384',
      ]);
      expect(publicKeys.map((key) => key.securityLevel)).to.deep.equal([
        'MASTER', 'HIGH', 'CRITICAL', 'CRITICAL', 'MEDIUM', 'MEDIUM',
      ]);
      // The key that signs key exchanges is derived at its key id in the P-384 tree: a 48 byte
      // scalar and a 49 byte compressed public key
      const signingKey = sdk.WasmSdk.deriveIdentityKey({
        seed,
        network: 'testnet',
        keyType: 'ecdsa_p384',
        identityIndex: 0,
        keyIndex: 5,
      });
      expect(signingKey.privateKey.length).to.equal(48);
      expect(signingKey.publicKeyData.length).to.equal(49);
      expect(publicKeys[5].data.toLowerCase()).to.equal(hex(signingKey.publicKeyData));
      signingKey.free();
      // The two key exchange keys are bound to the key exchange contract's `keyExchange` type
      expect(publicKeys.slice(0, 4).map((key) => key.contractBounds)).to.deep.equal(
        [undefined, undefined, undefined, undefined],
      );
      expect(publicKeys.slice(4).map((key) => key.contractBounds?.documentTypeName))
        .to.deep.equal(['keyExchange', 'keyExchange']);
      // Every key but the key exchange recipient key signs
      expect(signer.keyCount).to.equal(5);

      // The signer from the seed holds the same five signing keys at the identity's index.
      const restored = sdk.WasmSdk.identitySignerFromSeed({
        mnemonic: MNEMONIC,
        network: 'testnet',
        identityIndex: 0,
        publicKeys,
      });
      expect(restored.keyCount).to.equal(5);

      const elsewhere = sdk.WasmSdk.identitySignerFromSeed({
        seed,
        network: 'testnet',
        identityIndex: 1,
        publicKeys,
      });
      expect(elsewhere.keyCount).to.equal(0);
    });

    it('should derive the four keys at a protocol version without key exchanges', () => {
      const { publicKeys, signer } = sdk.WasmSdk.newIdentityKeys({
        seed, network: 'testnet', identityIndex: 0, protocolVersion: 15,
      });
      expect(publicKeys.map((key) => key.keyId)).to.deep.equal([0, 1, 2, 3]);
      expect(signer.keyCount).to.equal(4);
    });

    it('should refuse a protocol version the SDK does not know', () => {
      expect(() => sdk.WasmSdk.newIdentityKeys({
        seed, network: 'testnet', identityIndex: 0, protocolVersion: 100000,
      })).to.throw();
    });
  });
});
