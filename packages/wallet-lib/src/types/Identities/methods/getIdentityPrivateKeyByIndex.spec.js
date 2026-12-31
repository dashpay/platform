const { expect } = require('chai');
const crypto = require('crypto');
const { Mnemonic, HDPrivateKey } = require('@dashevo/dashcore-lib');
const {
  default: loadDpp, KeyType, publicKeyDataFromPrivateKey, deriveHardenedIdentityPrivateKey,
} = require('@dashevo/wasm-dpp');

const { Wallet, Identities } = require('../../../index');
const { bip39SeedOf } = require('../../Wallet/bip39Seed');
const { mnemonicToHDPrivateKey, mnemonicToWalletId } = require('../../../utils/mnemonic');

// key-wallet's `derivation_hardened` test mnemonic, with no passphrase.
const MNEMONIC = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';

const sha256 = (bytes) => crypto.createHash('sha256').update(bytes).digest('hex');

describe('Identities#getIdentityPrivateKeyByIndex', function suite() {
  this.timeout(10000);

  let wallets;

  const identitiesOf = (options) => {
    const wallet = new Wallet({ offlineMode: true, ...options });
    wallets.push(wallet);
    return new Identities(wallet);
  };

  before(async () => {
    await loadDpp();
  });

  beforeEach(() => {
    wallets = [];
  });

  afterEach(() => {
    wallets.forEach((wallet) => wallet.disconnect());
  });

  // The private keys and the SHA-256 of the public keys are key-wallet's vectors for this
  // mnemonic (`derivation_hardened::tests::key_path_matches_the_pinned_vector`), which the Rust
  // wallet derives too: the same mnemonic gives the same ML_DSA_65 keys in every client.
  it('should derive the ML_DSA_65 key key-wallet derives on testnet', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'testnet' });

    const privateKey = await identities.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65);

    expect(privateKey.toString('hex')).to.equal(
      '47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf',
    );

    const publicKey = Buffer.from(publicKeyDataFromPrivateKey(KeyType.ML_DSA_65, privateKey));
    expect(publicKey).to.have.lengthOf(1952);
    expect(sha256(publicKey)).to.equal(
      '20bb003de00cd2656b638d6271497430db26f2bac337bad14b94d1497ef61483',
    );
  });

  it('should derive the ML_DSA_65 key key-wallet derives on mainnet', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'mainnet' });

    const privateKey = await identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65);

    expect(privateKey.toString('hex')).to.equal(
      '49292269c9b7a3617e500d3d6106a565539e73763d5e9decb7e76c6584972b17',
    );
    expect(sha256(Buffer.from(publicKeyDataFromPrivateKey(KeyType.ML_DSA_65, privateKey))))
      .to.equal('9a1f7fcaceac203a1b362671c18807a75abf6b8edfb135f164bde765382f5945');
  });

  it('should derive the other post-quantum signing key types key-wallet derives', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'mainnet' });

    const slhDsa = await identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.SLH_DSA_SHA2_128S);
    const mlDsaHash = await identities.getIdentityPrivateKeyByIndex(
      0,
      0,
      KeyType.ML_DSA_65_HASH256,
    );

    expect(slhDsa.toString('hex')).to.equal(
      'cc98baa251f7222545a3dcdc02a463b8b9d67defe1abfb37b9bb57cd2712db41',
    );
    expect(mlDsaHash.toString('hex')).to.equal(
      '3f16dc6a80366e55bfa8e21a87c9da00a2954eb05ee2059c5af8884904196f13',
    );

    // The type of a new identity's master key: the ML-DSA-65 seed, then the P-384 scalar
    const composite = await identities.getIdentityPrivateKeyByIndex(
      0,
      0,
      KeyType.ML_DSA_65_ECDSA_P384,
    );
    expect(composite.toString('hex')).to.equal(
      '691fe6336c332b8b4e4c15e7e1deb170c0c80a4e3b3adac05f1f612a2ffbb2b9'
      + 'b71ef91d32ae3c6763af3897275b4b701e0d2fdf1c2a88b362ccdf8bacba63efbc458bdf52a09d7d6863cf0bc8216fe9',
    );
    expect(sha256(Buffer.from(
      publicKeyDataFromPrivateKey(KeyType.ML_DSA_65_ECDSA_P384, composite),
    ))).to.equal('77e579d9cf70a599ab17567bcee87141a21c60aa641f142d16e2180e8dd6ba82');
  });

  it('should derive the same key from the wallet made from the mnemonic\'s seed', async () => {
    const seed = new Mnemonic(MNEMONIC).toSeed('').toString('hex');
    const identities = identitiesOf({ seed, network: 'testnet' });

    expect(identities.hasBIP39Seed()).to.equal(true);

    const privateKey = await identities.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65);

    expect(privateKey.toString('hex')).to.equal(
      '47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf',
    );
  });

  it('should derive from the seed of the mnemonic and the passphrase', async () => {
    const withoutPassphrase = identitiesOf({ mnemonic: MNEMONIC, network: 'testnet' });
    const withPassphrase = identitiesOf({
      mnemonic: MNEMONIC, passphrase: 'TREZOR', network: 'testnet',
    });
    const seedOfBoth = identitiesOf({
      seed: new Mnemonic(MNEMONIC).toSeed('TREZOR').toString('hex'), network: 'testnet',
    });

    const keyWithPassphrase = await withPassphrase
      .getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65);

    expect(keyWithPassphrase).to.not.deep.equal(
      await withoutPassphrase.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65),
    );
    expect(keyWithPassphrase).to.deep.equal(
      await seedOfBoth.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65),
    );
  });

  it('should give the BIP32 private key of a secp256k1 key', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'testnet' });

    const privateKey = await identities
      .getIdentityPrivateKeyByIndex(1, 2, KeyType.ECDSA_SECP256K1);

    expect(privateKey).to.deep.equal(
      identities.getIdentityHDKeyByIndex(1, 2).privateKey.toBuffer(),
    );
  });

  it('should refuse a post-quantum key to a wallet made from an HD private key', async () => {
    const identities = identitiesOf({
      HDPrivateKey: 'tprv8ZgxMBicQKsPeGi4CikhacVPz6UmErenu1PoD3S4XcEDSPP8auRaS8hG3DQtsQ2i9HACgohHwF5sgMVJNksoKqYoZbis8o75Pp1koCme2Yo',
    });

    expect(identities.hasBIP39Seed()).to.equal(false);

    await expect(identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65))
      .to.be.rejectedWith('a wallet made from an HD private key has none');

    // The wallet still derives its secp256k1 keys.
    expect(await identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ECDSA_SECP256K1))
      .to.have.lengthOf(32);
  });

  it('should keep deriving post-quantum keys after the mnemonic is cleared', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'testnet' });

    identities.wallet.mnemonic = null;

    expect(identities.hasBIP39Seed()).to.equal(true);
    expect((await identities.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65))
      .toString('hex'))
      .to.equal('47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf');
  });

  it('should derive from the wallet\'s current root and seed once it is initialized again', async () => {
    const otherMnemonic = 'during develop before curtain hazard rare job language become verb message travel';
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'testnet' });
    await identities.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65);

    identities.wallet.fromMnemonic(otherMnemonic, 'testnet');

    const other = identitiesOf({ mnemonic: otherMnemonic, network: 'testnet' });
    expect(await identities.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65))
      .to.deep.equal(await other.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65));
    expect(await identities.getIdentityPrivateKeyByIndex(1, 2, KeyType.ECDSA_SECP256K1))
      .to.deep.equal(await other.getIdentityPrivateKeyByIndex(1, 2, KeyType.ECDSA_SECP256K1));

    // And none once it is made from an HD private key
    identities.wallet.fromHDPrivateKey(identities.wallet.HDPrivateKey.toString());
    expect(identities.hasBIP39Seed()).to.equal(false);
  });

  it('should derive from the seed the HD root was made from, on every way a wallet is made', () => {
    [
      { mnemonic: MNEMONIC },
      { mnemonic: MNEMONIC, passphrase: 'TREZOR' },
      // A generated mnemonic with the passphrase
      { mnemonic: null, passphrase: 'TREZOR' },
      // A generated mnemonic: the HD root is made without the passphrase
      { passphrase: 'TREZOR' },
      { seed: new Mnemonic(MNEMONIC).toSeed('TREZOR').toString('hex') },
    ].forEach((options) => {
      const { wallet } = identitiesOf({ network: 'testnet', ...options });

      expect(HDPrivateKey.fromSeed(bip39SeedOf(wallet), 'testnet').toString())
        .to.equal(wallet.HDPrivateKey.toString(), JSON.stringify(options));
    });
  });

  it('should keep the HD root of a generated mnemonic made without the passphrase', async () => {
    const identities = identitiesOf({ passphrase: 'TREZOR', network: 'testnet' });
    const { mnemonic } = identities.wallet;

    // The root, and so the wallet's secp256k1 keys and addresses, as before
    expect(identities.wallet.HDPrivateKey.toString())
      .to.equal(mnemonicToHDPrivateKey(mnemonic, 'testnet', '').toString());

    // The post-quantum keys follow the seed of that root
    const privateKey = await identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65);
    const deriveFrom = (passphrase) => Buffer.from(deriveHardenedIdentityPrivateKey(
      new Mnemonic(mnemonic).toSeed(passphrase),
      'testnet',
      KeyType.ML_DSA_65,
      0,
      0,
    ));
    expect(privateKey).to.deep.equal(deriveFrom(''));
    expect(privateKey).to.not.deep.equal(deriveFrom('TREZOR'));
  });

  it('should derive the same keys for a generated mainnet wallet and its mnemonic imported on mainnet', async () => {
    const generated = identitiesOf({ network: 'mainnet' });
    const imported = identitiesOf({ mnemonic: generated.wallet.mnemonic, network: 'mainnet' });

    const generatedKey = await generated.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65);
    expect(generatedKey).to.deep.equal(
      await imported.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65),
    );
    expect(generatedKey).to.deep.equal(Buffer.from(deriveHardenedIdentityPrivateKey(
      new Mnemonic(generated.wallet.mnemonic).toSeed(''),
      'mainnet',
      KeyType.ML_DSA_65,
      0,
      0,
    )));
  });

  it('should restore a generated mainnet wallet from its seed backup', async () => {
    const generated = identitiesOf({ network: 'mainnet' });
    const classicalMasterKey = generated.getIdentityHDKeyByIndex(0, 0).privateKey.toString();
    const mlDsaKey = await generated.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65);
    const { walletId } = generated.wallet;

    // The mnemonic cleared, the seed backup the default export asks for
    generated.wallet.mnemonic = null;
    const seed = generated.wallet.exportWallet('seed');
    const restored = identitiesOf({ seed, network: 'mainnet' });

    expect(restored.getIdentityHDKeyByIndex(0, 0).privateKey.toString())
      .to.equal(classicalMasterKey);
    expect(await restored.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65))
      .to.deep.equal(mlDsaKey);
    expect(restored.wallet.walletId).to.equal(walletId);
  });

  it('should keep a mainnet wallet\'s keys when it is initialized again without a network', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'mainnet' });
    const classicalMasterKey = () => identities.getIdentityHDKeyByIndex(0, 0).privateKey.toString();
    const mlDsaKey = () => identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65);
    const expectedClassical = classicalMasterKey();
    const expectedMlDsa = await mlDsaKey();

    identities.wallet.fromSeed(new Mnemonic(MNEMONIC).toSeed('').toString('hex'));
    expect(classicalMasterKey()).to.equal(expectedClassical);
    expect(await mlDsaKey()).to.deep.equal(expectedMlDsa);

    identities.wallet.fromMnemonic(MNEMONIC);
    expect(classicalMasterKey()).to.equal(expectedClassical);
    expect(await mlDsaKey()).to.deep.equal(expectedMlDsa);
  });

  it('should build a generated testnet wallet as before', () => {
    const { wallet } = identitiesOf({ network: 'testnet' });
    const root = mnemonicToHDPrivateKey(wallet.mnemonic, 'testnet', '');

    expect(wallet.HDPrivateKey.toString()).to.equal(root.toString());
    expect(wallet.walletId).to.equal(mnemonicToWalletId(root));
  });

  it('should derive the keys of an identity stored after an unused slot at its own slot', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'testnet' });
    // Slot 0 unused, the identity at slot 1
    if (!identities.storage.getWalletStore(identities.walletId)) {
      identities.storage.createWalletStore(identities.walletId);
    }
    identities.storage.getWalletStore(identities.walletId).insertIdentityIdAtIndex('atSlotOne', 1);

    expect(await identities.getIdentityPrivateKeyById('atSlotOne', 2, KeyType.ML_DSA_65))
      .to.deep.equal(await identities.getIdentityPrivateKeyByIndex(1, 2, KeyType.ML_DSA_65));
    expect(identities.getIdentityHDKeyById('atSlotOne', 2).toString())
      .to.equal(identities.getIdentityHDKeyByIndex(1, 2).toString());
  });

  it('should refuse a key type the wallet does not derive', async () => {
    const identities = identitiesOf({ mnemonic: MNEMONIC, network: 'testnet' });

    await expect(identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.BLS12_381))
      .to.be.rejectedWith('BLS12_381 identity keys are not derived in the hardened tree');
  });
});
