import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';

// The first ML-DSA-65 address of account 0 of the test mnemonic, as dpp and the Rust wallet pin
// it.
const PINNED_TESTNET_ADDRESS = 'tdash1qrv4hh670q82jcra9j5nhh4hfv6gctws9ygh73dwj8jygakmg3k52zpkezw';

describe('Post-quantum platform addresses', () => {
  before(async () => {
    await init();
  });

  describe('deriveP2pqkhAddressKey()', () => {
    it('should derive the address every wallet pins', () => {
      const key = sdk.WasmSdk.deriveP2pqkhAddressKey({ mnemonic: MNEMONIC, network: 'testnet', index: 0 });
      expect(key.address.toBech32m('testnet')).to.equal(PINNED_TESTNET_ADDRESS);
      expect(key.address.isP2pqkh).to.equal(true);
      expect(key.path).to.equal("m/9'/1'/17'/0'/0'/5'/0'");
      expect(key.privateKey.length).to.equal(32);
      expect(key.publicKey.length).to.equal(1952);
      key.free();
    });

    it('should refuse a key type an address may not use', () => {
      expect(() => sdk.WasmSdk.deriveP2pqkhAddressKey({
        mnemonic: MNEMONIC,
        network: 'testnet',
        keyType: 'ecdsa_secp256k1',
        index: 0,
      })).to.throw();
    });
  });

  describe('p2pqkhAddresses()', () => {
    it('should add the keys of a run of addresses to the caller\'s signer', () => {
      const signer = new sdk.PlatformAddressSigner();
      const addresses = sdk.WasmSdk.p2pqkhAddresses({
        mnemonic: MNEMONIC,
        network: 'testnet',
        count: 3,
        signer,
      });
      expect(addresses).to.have.length(3);
      expect(addresses[0].toBech32m('testnet')).to.equal(PINNED_TESTNET_ADDRESS);
      expect(signer.keyCount).to.equal(3);
      addresses.forEach((address) => expect(signer.hasKey(address)).to.equal(true));
    });

    it('should derive the same addresses without a signer', () => {
      const addresses = sdk.WasmSdk.p2pqkhAddresses({ mnemonic: MNEMONIC, network: 'testnet', count: 2 });
      expect(addresses.map((address) => address.toBech32m('testnet'))[0]).to.equal(PINNED_TESTNET_ADDRESS);
    });

    it('should refuse more than 100 addresses in one call', () => {
      expect(() => sdk.WasmSdk.p2pqkhAddresses({ mnemonic: MNEMONIC, network: 'testnet', count: 101 })).to.throw();
    });
  });

  describe('PlatformAddressSigner.addP2pqkhKey()', () => {
    it('should hold the key of the address it derives', () => {
      const key = sdk.WasmSdk.deriveP2pqkhAddressKey({ mnemonic: MNEMONIC, network: 'testnet', index: 0 });
      const signer = new sdk.PlatformAddressSigner();
      const address = signer.addP2pqkhKey('ml_dsa_65', key.privateKey);
      expect(address.toBech32m('testnet')).to.equal(PINNED_TESTNET_ADDRESS);
      expect(signer.hasKey(address)).to.equal(true);
    });
  });
});
