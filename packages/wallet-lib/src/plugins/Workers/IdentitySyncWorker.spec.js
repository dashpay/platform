const { expect } = require('chai');
const {
  default: loadDpp, Identity, Identifier, IdentityPublicKey, KeyType, publicKeyDataFromPrivateKey,
} = require('@dashevo/wasm-dpp');
const GrpcErrorCodes = require('@dashevo/grpc-common/lib/server/error/GrpcErrorCodes');

const { Wallet } = require('../../index');
const IdentitySyncWorker = require('./IdentitySyncWorker');

const MNEMONIC = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';

describe('IdentitySyncWorker#findIdentityByMasterKey', function suite() {
  this.timeout(10000);

  let wallet;
  let worker;
  let identitiesByHash;
  let secp256k1Hash;
  let compositeHash;

  const identityWithId = (byte) => {
    const identity = new Identity(1);
    identity.setId(Identifier.from(Buffer.alloc(32, byte)));
    return identity.toBuffer();
  };

  before(async () => {
    await loadDpp();
  });

  beforeEach(async () => {
    wallet = new Wallet({ offlineMode: true, mnemonic: MNEMONIC, network: 'testnet' });

    identitiesByHash = new Map();
    worker = new IdentitySyncWorker();
    worker.identities = wallet.identities;
    worker.transport = {
      getIdentityByPublicKeyHash: async (publicKeyHash) => {
        // The transport takes a Buffer for every key type
        expect(Buffer.isBuffer(publicKeyHash)).to.equal(true);
        const identity = identitiesByHash.get(publicKeyHash.toString('hex'));
        if (!identity) {
          const error = new Error('Identity not found');
          error.code = GrpcErrorCodes.NOT_FOUND;
          throw error;
        }
        return identity;
      },
    };

    secp256k1Hash = wallet.identities.getIdentityHDKeyByIndex(0, 0)
      .privateKey.toPublicKey().hash.toString('hex');
    const compositeKey = new IdentityPublicKey(1);
    compositeKey.setType(KeyType.ML_DSA_65_ECDSA_P384);
    compositeKey.setData(publicKeyDataFromPrivateKey(
      KeyType.ML_DSA_65_ECDSA_P384,
      await wallet.identities.getIdentityPrivateKeyByIndex(0, 0, KeyType.ML_DSA_65_ECDSA_P384),
    ));
    compositeHash = Buffer.from(compositeKey.hash()).toString('hex');
  });

  afterEach(() => {
    wallet.disconnect();
  });

  it('should find an identity by its ML_DSA_65_ECDSA_P384 master key', async () => {
    const identity = identityWithId(1);
    identitiesByHash.set(compositeHash, identity);

    expect(await worker.findIdentityByMasterKey(0)).to.deep.equal(identity);
  });

  it('should find nothing when neither master key is registered', async () => {
    expect(await worker.findIdentityByMasterKey(0)).to.equal(undefined);
  });

  it('should refuse a slot whose two master keys belong to different identities', async () => {
    identitiesByHash.set(secp256k1Hash, identityWithId(1));
    identitiesByHash.set(compositeHash, identityWithId(2));

    await expect(worker.findIdentityByMasterKey(0))
      .to.be.rejectedWith('Identity index 0 is in conflict');
  });

  it('should run one discovery pass for callers that ask at once', async () => {
    if (!wallet.storage.getWalletStore(wallet.walletId)) {
      wallet.storage.createWalletStore(wallet.walletId);
    }
    worker.storage = wallet.storage;
    worker.walletId = wallet.walletId;
    let lookups = 0;
    const lookUp = worker.transport.getIdentityByPublicKeyHash;
    worker.transport.getIdentityByPublicKeyHash = async (publicKeyHash) => {
      lookups += 1;
      await new Promise((resolve) => { setImmediate(resolve); });
      return lookUp(publicKeyHash);
    };

    await worker.execute();
    const onePass = lookups;
    // Ten empty identity indexes, two master keys each
    expect(onePass).to.equal(20);

    lookups = 0;
    const first = worker.execute();
    const second = worker.execute();
    expect(second).to.equal(first);
    await Promise.all([first, second]);
    expect(lookups).to.equal(onePass);

    // A pass that has settled is not joined again
    lookups = 0;
    await worker.execute();
    expect(lookups).to.equal(onePass);
  });

  it('should give a failed discovery pass to every caller that joined it', async () => {
    if (!wallet.storage.getWalletStore(wallet.walletId)) {
      wallet.storage.createWalletStore(wallet.walletId);
    }
    worker.storage = wallet.storage;
    worker.walletId = wallet.walletId;
    worker.transport.getIdentityByPublicKeyHash = async () => {
      await new Promise((resolve) => { setImmediate(resolve); });
      throw new Error('DAPI unavailable');
    };

    const results = await Promise.allSettled([worker.execute(), worker.execute()]);

    expect(results.map(({ status }) => status)).to.deep.equal(['rejected', 'rejected']);
    expect(results.map(({ reason }) => reason.message))
      .to.deep.equal(['DAPI unavailable', 'DAPI unavailable']);
  });

  it('should accept a slot whose two master keys belong to the same identity', async () => {
    const identity = identityWithId(1);
    identitiesByHash.set(secp256k1Hash, identity);
    identitiesByHash.set(compositeHash, identity);

    expect(await worker.findIdentityByMasterKey(0)).to.deep.equal(identity);
  });
});
