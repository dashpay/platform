const { expect } = require('chai');
const Wallet = require('../Wallet');
const { PrivateKey, Networks } = require('@dashevo/dashcore-lib');
const exportWallet = require('./exportWallet');
const { WALLET_TYPES } = require('../../../CONSTANTS');
const cR4t6ePrivateKey = require('../../../../fixtures/cR4t6e_pk');
const knifeMnemonic = require('../../../../fixtures/knifeeasily');
const cR4t6eFixture = require("../../../../fixtures/cR4t6e_pk");
const cR4t6ePublicKey = new PrivateKey(cR4t6eFixture.privateKey).toPublicKey();

describe('Wallet - export Wallet', function suite() {
  this.timeout(10000);
  it('should indicate on missing data', () => {
    const mockOpts1 = {  };
    const mockOpts2 = {  walletType: WALLET_TYPES.PRIVATEKEY };
    const mockOpts3 = {  walletType: WALLET_TYPES.HDWALLET };

    const exceptedException1 = 'Trying to export from an unknown wallet type';
    const exceptedException2 = 'No PrivateKey to export';
    const exceptedException3 = 'Wallet was not initiated with a mnemonic, can\'t export it.';
    expect(() => exportWallet.call(mockOpts1)).to.throw(exceptedException1);
    expect(() => exportWallet.call(mockOpts2)).to.throw(exceptedException2);
    expect(() => exportWallet.call(mockOpts3)).to.throw(exceptedException2);
    expect(() => exportWallet.call(mockOpts3, 'mnemonic')).to.throw(exceptedException3);
  });
  it('should export a privateKey', () => {
    const mockOpts1 = {
      walletType: WALLET_TYPES.SINGLE_ADDRESS,
      privateKey: cR4t6ePrivateKey.privateKey,
    };
    const mockOpts2 = {
      walletType: WALLET_TYPES.HDWALLET,
      mnemonic: knifeMnemonic.mnemonic,
    };
    const mockOpts3 = {
      walletType: WALLET_TYPES.HDWALLET,
      HDPrivateKey: knifeMnemonic.HDRootPrivateKeyMainnet,
    };
    expect(exportWallet.call(mockOpts1)).to.equal(cR4t6ePrivateKey.privateKey);
    expect(exportWallet.call(mockOpts2)).to.equal(knifeMnemonic.mnemonic);
    expect(exportWallet.call(mockOpts3)).to.equal(knifeMnemonic.HDRootPrivateKeyMainnet);
  });
});
describe('Wallet - exportWallet - integration', function suite() {
  this.timeout(10000);
  describe('fromMnemonic', () => {
    const wallet = new Wallet({
      offlineMode: true,
      mnemonic: knifeMnemonic.mnemonic,
    });
    it('should work as expected', () => {
      expect(wallet.exportWallet()).to.equal(knifeMnemonic.mnemonic);
      expect(wallet.exportWallet('mnemonic')).to.equal(knifeMnemonic.mnemonic);
      expect(wallet.exportWallet('HDPrivateKey')).to.equal(knifeMnemonic.HDRootPrivateKeyTestnet);
      // The BIP39 seed of the mnemonic, which post-quantum identity keys are derived from
      expect(wallet.exportWallet('seed')).to.equal(knifeMnemonic.seed);
    });
    after(() => {
      wallet.disconnect();
    });
  });
  describe('fromSeed', () => {
    const wallet = new Wallet({
      offlineMode: true,
      seed: knifeMnemonic.seed,
    });
    it('should work as expected', () => {
      const exceptedException = "Wallet was not initiated with a mnemonic, can't export it.";

      // No default export: the extended key would restore the Core keys only
      expect(() => wallet.exportWallet()).to.throw(
        "The HDPrivateKey of this wallet does not restore its post-quantum identity keys",
      );
      expect(() => wallet.exportWallet('mnemonic')).to.throw(exceptedException);
      expect(wallet.exportWallet('seed')).to.equal(knifeMnemonic.seed);
      expect(wallet.exportWallet('HDPrivateKey')).to.equal(knifeMnemonic.HDRootPrivateKeyTestnet);
    });
    it('should restore the post-quantum identity keys from the seed export only', async () => {
      const { KeyType } = require('@dashevo/wasm-dpp');
      const fromSeedExport = new Wallet({ offlineMode: true, seed: wallet.exportWallet('seed') });
      const fromKeyExport = new Wallet({
        offlineMode: true,
        HDPrivateKey: wallet.exportWallet('HDPrivateKey'),
      });

      expect(await fromSeedExport.identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65))
        .to.deep.equal(await wallet.identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65));
      expect(fromKeyExport.identities.hasBIP39Seed()).to.equal(false);

      fromSeedExport.disconnect();
      fromKeyExport.disconnect();
    });
    after(() => {
      wallet.disconnect();
    });
  });
  describe('fromSeed, a 32 byte BIP32 seed', () => {
    const shortSeed = knifeMnemonic.seed.slice(0, 64);
    const wallet = new Wallet({
      offlineMode: true,
      seed: shortSeed,
    });
    it('should keep the HDPrivateKey default and have no seed export', () => {
      expect(wallet.exportWallet()).to.equal(wallet.exportWallet('HDPrivateKey'));
      expect(() => wallet.exportWallet('seed'))
        .to.throw('Wallet has no BIP39 seed: it was not made from a mnemonic or a 64 byte seed');
    });
    after(() => {
      wallet.disconnect();
    });
  });
  describe('fromMnemonic, the mnemonic cleared', () => {
    const wallet = new Wallet({
      offlineMode: true,
      mnemonic: knifeMnemonic.mnemonic,
    });
    it('should have no default export but the explicit ones', () => {
      wallet.mnemonic = null;

      expect(() => wallet.exportWallet()).to.throw("exportWallet('seed')");
      expect(wallet.exportWallet('seed')).to.equal(knifeMnemonic.seed);
      expect(wallet.exportWallet('HDPrivateKey')).to.equal(knifeMnemonic.HDRootPrivateKeyTestnet);
    });
    after(() => {
      wallet.disconnect();
    });
  });
  describe('fromHDPrivateKey', () => {
    const wallet = new Wallet({
      offlineMode: true,
      HDPrivateKey: knifeMnemonic.HDRootPrivateKeyTestnet,
    });
    it('should work as expected', () => {
      const exceptedException = "Wallet was not initiated with a mnemonic, can't export it.";
      const exceptedException2 = 'Wallet has no BIP39 seed: it was not made from a mnemonic or a 64 byte seed';

      expect(wallet.exportWallet()).to.equal(knifeMnemonic.HDRootPrivateKeyTestnet);
      expect(() => wallet.exportWallet('mnemonic')).to.throw(exceptedException);
      expect(() => wallet.exportWallet('seed')).to.throw(exceptedException2);
      expect(wallet.exportWallet('HDPrivateKey')).to.equal(knifeMnemonic.HDRootPrivateKeyTestnet);
    });
    after(() => {
      wallet.disconnect();
    });
  });
  describe('fromHDPublicKey', () => {
    const wallet = new Wallet({
      offlineMode: true,
      HDPublicKey: knifeMnemonic.HDRootPublicKeyMainnet,
    });
    it('should work as expected', () => {
      const exceptedException = 'Tried to export to invalid output : mnemonic';
      const exceptedException2 = 'Tried to export to invalid output : seed';
      const exceptedException3 = 'Tried to export to invalid output : HDPrivateKey';

      expect(wallet.exportWallet()).to.equal(knifeMnemonic.HDRootPublicKeyMainnet);
      expect(() => wallet.exportWallet('mnemonic')).to.throw(exceptedException);
      expect(() => wallet.exportWallet('seed')).to.throw(exceptedException2);
      expect(() => wallet.exportWallet('HDPrivateKey')).to.throw(exceptedException3);
      expect(wallet.exportWallet('HDPublicKey')).to.equal(knifeMnemonic.HDRootPublicKeyMainnet);
    });
    after(() => {
      wallet.disconnect();
    });
  });
  describe('fromPublicKey', () => {
    const wallet = new Wallet({
      offlineMode: true,
      publicKey: cR4t6ePublicKey,
    });
    it('should work as expected', () => {
      expect(wallet.exportWallet()).to.equal(cR4t6ePublicKey.toString());
    });
    after(() => {
      wallet.disconnect();
    });
  });
  describe('fromAddress', () => {
    const wallet = new Wallet({
      offlineMode: true,
      address: cR4t6ePublicKey.toAddress(Networks.testnet),
    });
    it('should work as expected', () => {
      expect(wallet.exportWallet()).to.equal(cR4t6ePublicKey.toAddress(Networks.testnet).toString());
    });
    after(() => {
      wallet.disconnect();
    });
  });
});
