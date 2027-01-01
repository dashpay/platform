import { createHash } from 'crypto';
import { expect } from 'chai';
import { Transaction, BlockHeader, PrivateKey } from '@dashevo/dashcore-lib';
import loadWasmDpp, {
  IdentityPublicKey, IdentityPublicKeyWithWitness, StateTransitionTypes, getLatestProtocolVersion,
  getKeyTypeInitialProtocolVersion, publicKeyDataFromPrivateKey,
} from '@dashevo/wasm-dpp';
import { Client } from './index';
import 'mocha';

import { createFakeInstantLock } from '../../utils/createFakeIntantLock';

import { StateTransitionBroadcastError } from '../../errors/StateTransitionBroadcastError';
import { BatchNotSupportedError } from '../../errors/BatchNotSupportedError';
import { PlatformProofVerificationUnavailableError } from '../../errors/PlatformProofVerificationUnavailableError';

import { createIdentityFixtureInAccount } from '../../test/fixtures/createIdentityFixtureInAccount';

import { createAndAttachTransportMocksToClient } from '../../test/mocks/createAndAttachTransportMocksToClient';
import { createTransactionInAccount } from '../../test/fixtures/createTransactionFixtureInAccount';

const getDocumentsFixture = require('@dashevo/wasm-dpp/lib/test/fixtures/getDocumentsFixture');
const getDataContractFixture = require('@dashevo/wasm-dpp/lib/test/fixtures/getDataContractFixture');

const blockHeaderFixture = '00000020e2bddfb998d7be4cc4c6b126f04d6e4bd201687523ded527987431707e0200005520320b4e263bec33e08944656f7ce17efbc2c60caab7c8ed8a73d413d02d3a169d555ecdd6021e56d000000203000500010000000000000000000000000000000000000000000000000000000000000000ffffffff050219250102ffffffff0240c3609a010000001976a914ecfd5aaebcbb8f4791e716e188b20d4f0183265c88ac40c3609a010000001976a914ecfd5aaebcbb8f4791e716e188b20d4f0183265c88ac0000000046020019250000476416132511031b71167f4bb7658eab5c3957d79636767f83e0e18e2b9ed7f8000000000000000000000000000000000000000000000000000000000000000003000600000000000000fd4901010019250000010001d02e9ee1b14c022ad6895450f3375a8e9a87f214912d4332fa997996d2000000320000000000000032000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000';
const privateKeyFixture = '9b67f852093bc61cea0eeca38599dbfba0de28574d2ed9b99d10d33dc1bde7b2';

describe('Dash - Client', function suite() {
  this.timeout(30000);

  let testMnemonic;
  let transportMock;
  let testHDKey;
  let client;
  let account;
  let dapiClientMock;
  let identityFixture;
  let documentsFixture;
  let dataContractFixture;

  beforeEach(async function beforeEach() {
    testMnemonic = 'agree country attract master mimic ball load beauty join gentle turtle hover';
    testHDKey = 'tprv8ZgxMBicQKsPeGi4CikhacVPz6UmErenu1PoD3S4XcEDSPP8auRaS8hG3DQtsQ2i9HACgohHwF5sgMVJNksoKqYoZbis8o75Pp1koCme2Yo';

    // wasm-dpp must be loaded before `getLatestProtocolVersion()` can be called.
    await loadWasmDpp();

    client = new Client({
      network: 'testnet',
      // The `dash` SDK pins `testnet` to protocol version 1 (a stale mapping),
      // while the wasm-dpp fixtures are built at the latest protocol version.
      // Publishing at v1 downgrades the V1 contract config (sized integer types)
      // to V0, so the published-then-read-back contract no longer matches the
      // latest-built fixture. Pin the client to the latest protocol version so
      // the round-trip stays version-consistent with the fixtures.
      driveProtocolVersion: getLatestProtocolVersion(),
      platformProofVerifier: {
        verifyStateTransitionResult: this.sinon.stub().resolves(),
        verifyDataContractHistory: this.sinon.stub().resolves([]),
      },
      // A wallet made from a mnemonic: from protocol version 16 identities register
      // post-quantum keys, which are derived from the wallet's BIP39 seed.
      wallet: {
        mnemonic: testMnemonic,
      },
    });

    ({
      transportMock,
      dapiClientMock,
    } = await createAndAttachTransportMocksToClient(client, this.sinon));

    account = await client.getWalletAccount();

    // add fake tx to the wallet so it will be able to create transactions
    await createTransactionInAccount(account);
    // create an identity in the account so we can sign state transitions
    identityFixture = await createIdentityFixtureInAccount(account);
    dataContractFixture = await getDataContractFixture();
    documentsFixture = await getDocumentsFixture(dataContractFixture);

    transportMock.getTransaction.resolves({
      transaction: new Transaction('03000000019ecd68f367aba679209b9c912ff1d2ef9147f90eba2a47b5fb0158e27fb15476000000006b483045022100af2ca966eaeef8f5493fd8bcf2248d60b3f6b8236c137e2d099c8ba35878bf9402204f653232768eb8b06969b13f0aa3579d653163f757009e0c261c9ffd32332ffb0121034244016aa525c632408bc627923590cf136b47035cd57aa6f1fa8b696d717304ffffffff021027000000000000166a140f177a991f37fe6cbb08fb3f21b9629fa47330e3a85b0100000000001976a914535c005bfef672162aa2c53f0f6630a57ade344588ac00000000'),
      blockHash: Buffer.from('0000025d24ebe65454bd51a61bab94095a6ad1df996be387e31495f764d8e2d9', 'hex'),
      height: 42,
      confirmations: 10,
      isInstantLocked: true,
      isChainLocked: false,
    });

    transportMock.getBlockHeaderByHash
      .returns(BlockHeader.fromString(blockHeaderFixture));
  });

  it('should provide expected class', () => {
    expect(Client.name).to.be.equal('Client');
    expect(Client.constructor.name).to.be.equal('Function');
  });

  it('should be instantiable', () => {
    client = new Client();
    expect(client).to.exist;
    expect(client.network).to.be.equal('mainnet');
    expect(client.getDAPIClient().constructor.name).to.be.equal('DAPIClient');
  });

  it('should not initiate wallet lib without mnemonic', () => {
    client = new Client();
    expect(client.wallet).to.be.equal(undefined);
  });

  it('should initiate wallet-lib with a mnemonic', async () => {
    client = new Client({
      wallet: {
        mnemonic: testMnemonic,
        offlineMode: true,
      },
    });
    expect(client.wallet).to.exist;
    expect(client.wallet!.offlineMode).to.be.equal(true);

    await client.wallet?.storage.stopWorker();
    await client.wallet?.disconnect();

    account = await client.getWalletAccount();
    await account.disconnect();
  });

  it('should throw an error if client and wallet have different networks', async () => {
    try {
      // eslint-disable-next-line
      new Client({
        network: 'testnet',
        wallet: {
          mnemonic: testMnemonic,
          offlineMode: true,
          network: 'mainnet',
        },
      });

      expect.fail('should throw an error');
    } catch (e: any) {
      expect(e.message).to.equal('Wallet and Client networks are different');
    }
  });

  describe('#platform.identities.register', async () => {
    it('should register an identity', async () => {
      const accountIdentitiesCountBeforeTest = account.identities.getIdentityIds().length;

      const identity = await client.platform.identities.register();

      expect(identity).to.be.not.null;

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(0).args[0];
      const interceptedIdentityStateTransition = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);
      const interceptedAssetLockProof = interceptedIdentityStateTransition.getAssetLockProof();

      const transaction = new Transaction(transportMock.sendTransaction.getCall(0).args[0]);
      const isLock = createFakeInstantLock(transaction.hash);

      // Check intercepted st
      expect(interceptedAssetLockProof.getInstantLock()).to.be.deep.equal(isLock.toBuffer());
      expect(interceptedAssetLockProof.getTransaction()).to.be.deep.equal(transaction.toBuffer());

      const importedIdentityIds = account.identities.getIdentityIds();
      // Check that we've imported identities properly
      expect(importedIdentityIds.length).to.be.equal(accountIdentitiesCountBeforeTest + 1);
      expect(importedIdentityIds[1]).to.be
        .equal(interceptedIdentityStateTransition.getIdentityId().toString());

      // From protocol version 16 the identity registers an ML_DSA_65_ECDSA_P384 master key and
      // three ML_DSA_65 keys, the wallet's keys of its identity index, each proving possession
      // with a signature of its own type
      const { TYPES, PURPOSES, SECURITY_LEVELS } = IdentityPublicKey;
      const keys = interceptedIdentityStateTransition.getPublicKeys();
      expect(keys.map((key) => [key.getId(), key.getPurpose(), key.getSecurityLevel()]))
        .to.deep.equal([
          [0, PURPOSES.AUTHENTICATION, SECURITY_LEVELS.MASTER],
          [1, PURPOSES.AUTHENTICATION, SECURITY_LEVELS.HIGH],
          [2, PURPOSES.AUTHENTICATION, SECURITY_LEVELS.CRITICAL],
          [3, PURPOSES.TRANSFER, SECURITY_LEVELS.CRITICAL],
        ]);
      await Promise.all(keys.map(async (key) => {
        // An ML-DSA-65 signature has 3,309 bytes, and its composite with P-384 96 more
        const [type, signatureSize] = key.getId() === 0
          ? [TYPES.ML_DSA_65_ECDSA_P384, 3405]
          : [TYPES.ML_DSA_65, 3309];
        expect(key.getType()).to.equal(type);
        const privateKey = await account.identities
          .getIdentityPrivateKeyByIndex(1, key.getId(), type);
        expect(key.getData()).to.deep.equal(
          Buffer.from(publicKeyDataFromPrivateKey(type, privateKey)),
        );
        expect(key.getSignature()).to.have.lengthOf(signatureSize);
      }));
    });

    // The SHA-256 of each key's data as the Rust wallet derives it for the same mnemonic, network
    // and identity index: pinned on the Rust side by
    // `should_derive_the_keys_the_javascript_sdk_registers` (packages/rs-sdk, identity_keys.rs)
    it('should make the keys the Rust wallet derives', async () => {
      const mnemonic = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';
      const vectorClient = new Client({
        network: 'testnet',
        driveProtocolVersion: getLatestProtocolVersion(),
        wallet: { mnemonic, offlineMode: true },
      });
      const { publicKeys, privateKeys } = await vectorClient.platform.identities.utils
        .createIdentityKeys(1, getLatestProtocolVersion());

      const { TYPES } = IdentityPublicKey;
      expect(publicKeys.map((key) => key.getType())).to.deep.equal([
        TYPES.ML_DSA_65_ECDSA_P384, TYPES.ML_DSA_65, TYPES.ML_DSA_65, TYPES.ML_DSA_65,
      ]);
      expect(privateKeys.map((privateKey) => privateKey.length)).to.deep.equal([80, 32, 32, 32]);
      expect(publicKeys.map((key) => createHash('sha256').update(key.getData()).digest('hex')))
        .to.deep.equal([
          'e1abb47a4ac434b914214667e8658a1e6c7d8e4ce1a164aa1dd01aba4d8c6828',
          'c180c1ab4d29d6d238c1ad778712eb79a17d80cf2faa830d6b488e482484bb75',
          '20bb003de00cd2656b638d6271497430db26f2bac337bad14b94d1497ef61483',
          '36acf2fb5de411bb8ef863831ca6b9a62a01cc282f7621f7f6fa1e7dee041aae',
        ]);

      await vectorClient.disconnect();
    });

    it('should register secp256k1 keys on a network before protocol version 16', async function it() {
      const protocolVersion = getKeyTypeInitialProtocolVersion(IdentityPublicKey.TYPES.ML_DSA_65) - 1;
      const olderClient = new Client({
        network: 'testnet',
        driveProtocolVersion: protocolVersion,
        platformProofVerifier: {
          verifyStateTransitionResult: this.sinon.stub().resolves(),
          verifyDataContractHistory: this.sinon.stub().resolves([]),
        },
        wallet: {
          mnemonic: testMnemonic,
        },
      });
      const {
        dapiClientMock: olderDapiClientMock,
      } = await createAndAttachTransportMocksToClient(olderClient, this.sinon);
      const olderAccount = await olderClient.getWalletAccount();
      await createTransactionInAccount(olderAccount);

      await olderClient.platform.identities.register();

      const serializedSt = olderDapiClientMock.platform.broadcastStateTransition.getCall(0).args[0];
      const interceptedSt = await olderClient
        .platform.dpp.stateTransition.createFromBuffer(serializedSt, {});
      const keys = interceptedSt.getPublicKeys();

      expect(keys).to.have.lengthOf(4);
      keys.forEach((key) => {
        expect(key.getType()).to.equal(IdentityPublicKey.TYPES.ECDSA_SECP256K1);
        expect(key.getData()).to.deep.equal(
          olderAccount.identities.getIdentityHDKeyByIndex(0, key.getId())
            .privateKey.toPublicKey().toBuffer(),
        );
      });

      await olderClient.wallet!.disconnect();
    });

    it('should refuse a wallet without a BIP39 seed before broadcasting the asset lock', async function it() {
      const hdKeyClient = new Client({
        network: 'testnet',
        driveProtocolVersion: getLatestProtocolVersion(),
        platformProofVerifier: {
          verifyStateTransitionResult: this.sinon.stub().resolves(),
          verifyDataContractHistory: this.sinon.stub().resolves([]),
        },
        wallet: {
          HDPrivateKey: testHDKey,
        },
      });
      const {
        transportMock: hdKeyTransportMock,
        dapiClientMock: hdKeyDapiClientMock,
      } = await createAndAttachTransportMocksToClient(hdKeyClient, this.sinon);
      await createTransactionInAccount(await hdKeyClient.getWalletAccount());

      let error;
      try {
        await hdKeyClient.platform.identities.register();
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(Error);
      expect(error.message).to.include('a wallet made from an HD private key has none');
      // Nothing was funded or sent
      expect(hdKeyTransportMock.sendTransaction).to.not.have.been.called();
      expect(hdKeyDapiClientMock.platform.broadcastStateTransition).to.not.have.been.called();

      await hdKeyClient.wallet!.disconnect();
    });

    it('should throw TransitionBroadcastError when transport resolves error', async () => {
      const accountIdentitiesCountBeforeTest = account.identities.getIdentityIds().length;

      const errorResponse = {
        error: {
          code: 2,
          message: 'Error happened',
          data: {},
        },
      };

      dapiClientMock.platform.waitForStateTransitionResult.resolves(errorResponse);

      let error;
      try {
        await client.platform.identities.register();
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(error.getCode()).to.be.equal(errorResponse.error.code);
      expect(error.getMessage()).to.be.equal(errorResponse.error.message);

      const importedIdentityIds = account.identities.getIdentityIds();
      // Check that no identities were imported
      expect(importedIdentityIds.length).to.be.equal(accountIdentitiesCountBeforeTest);

      // The broadcast asset lock stays usable: the error carries it with its one-time key,
      // where a logged error does not show it
      const sentTransaction = new Transaction(transportMock.sendTransaction.getCall(0).args[0]);
      expect(error.assetLock.transaction.hash).to.equal(sentTransaction.hash);
      expect(error.assetLock.outputIndex).to.equal(0);
      // The lock's credit output pays to the one-time key
      expect(sentTransaction.toString()).to.include(
        error.assetLock.privateKey.toPublicKey().hash.toString('hex'),
      );
      expect(Object.keys(error)).to.not.include('assetLock');
      // The identity create was sent: the identity the lock funds, to check before reusing it
      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(0).args[0];
      const interceptedSt = await client.platform.dpp.stateTransition.createFromBuffer(serializedSt);
      expect(error.assetLock.identityId.toString())
        .to.equal(interceptedSt.getIdentityId().toString());
    });

    it('should wrap a frozen error to carry the asset lock', async function it() {
      const frozen = Object.freeze(new Error('frozen failure'));
      this.sinon.stub(client.platform.identities.utils, 'createAssetLockProof').rejects(frozen);

      let error;
      try {
        await client.platform.identities.register(200000);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(Error);
      expect(error).to.not.equal(frozen);
      expect(error.cause).to.equal(frozen);
      expect(error.message).to.include('frozen failure');
      const sentTransaction = new Transaction(transportMock.sendTransaction.getCall(0).args[0]);
      expect(error.assetLock.transaction.hash).to.equal(sentTransaction.hash);
      // The identity create was never built
      expect(error.assetLock.identityId).to.be.undefined();
      expect(Object.keys(error)).to.not.include('assetLock');
    });

    it('should hide the asset lock on an error that already had an enumerable one', async function it() {
      const failure: any = new Error('failure with a lock of its own');
      failure.assetLock = { stale: true };
      this.sinon.stub(client.platform.identities.utils, 'createAssetLockProof').rejects(failure);

      let error;
      try {
        await client.platform.identities.register(200000);
      } catch (e) {
        error = e;
      }

      expect(error).to.equal(failure);
      const sentTransaction = new Transaction(transportMock.sendTransaction.getCall(0).args[0]);
      expect(error.assetLock.transaction.hash).to.equal(sentTransaction.hash);
      expect(Object.keys(error)).to.not.include('assetLock');
      const serialized = JSON.stringify(error);
      expect(serialized).to.not.include(error.assetLock.privateKey.toString());
      expect(serialized).to.not.include(error.assetLock.privateKey.toWIF());
    });

    it('should wrap a thrown value that is not an object to carry the asset lock', async function it() {
      this.sinon.stub(client.platform.identities.utils, 'createAssetLockProof')
        .callsFake(async () => {
          // The value under test is a thrown string
          // eslint-disable-next-line @typescript-eslint/only-throw-error
          throw 'not an object';
        });

      let error;
      try {
        await client.platform.identities.register(200000);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(Error);
      expect(error.cause).to.equal('not an object');
      expect(error.message).to.include('not an object');
      const sentTransaction = new Transaction(transportMock.sendTransaction.getCall(0).args[0]);
      expect(error.assetLock.transaction.hash).to.equal(sentTransaction.hash);
    });

    it('should refuse to register without a proof verifier before funding anything', async function it() {
      const unverifiedClient = new Client({
        network: 'testnet',
        driveProtocolVersion: getLatestProtocolVersion(),
        wallet: {
          mnemonic: testMnemonic,
        },
      });
      const {
        transportMock: unverifiedTransportMock,
      } = await createAndAttachTransportMocksToClient(unverifiedClient, this.sinon);
      await createTransactionInAccount(await unverifiedClient.getWalletAccount());

      let error;
      try {
        await unverifiedClient.platform.identities.register(200000);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(PlatformProofVerificationUnavailableError);
      expect(unverifiedTransportMock.sendTransaction).to.not.have.been.called();

      await unverifiedClient.wallet!.disconnect();
    });

    it('should refuse a protocol version the SDK does not know before funding anything', async function it() {
      this.sinon.stub(client.platform, 'getNetworkProtocolVersion')
        .resolves(getLatestProtocolVersion() + 1);

      let error;
      try {
        await client.platform.identities.register(200000);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(Error);
      expect(error.message).to.include('which this SDK does not know');
      expect(transportMock.sendTransaction).to.not.have.been.called();
    });

    it('should give registrations through two accounts of one wallet their own identity indexes', async function it() {
      // Another account object of the same wallet: it shares the wallet's identity slots (and,
      // in this mocked wallet, its funds) but is not the account the first registration uses
      const secondAccount = Object.create(account);
      const getWalletAccount = this.sinon.stub(client, 'getWalletAccount');
      getWalletAccount.withArgs({ index: 0 }).resolves(account);
      getWalletAccount.withArgs({ index: 1 }).resolves(secondAccount);

      // The default account switches right after each call, before either has awaited anything
      const first = client.platform.identities.register(200000);
      client.defaultAccountIndex = 1;
      const second = client.platform.identities.register(200000);
      client.defaultAccountIndex = 0;

      const [firstIdentity, secondIdentity] = await Promise.all([first, second]);

      // Each registration funded from the account that was the default when it was called, and
      // resolved it once
      expect(getWalletAccount.args).to.deep.equal([[{ index: 0 }], [{ index: 1 }]]);
      const identityIds = account.identities.getIdentityIds();
      expect(identityIds).to.include.members([
        firstIdentity.getId().toString(),
        secondIdentity.getId().toString(),
      ]);
      expect(firstIdentity.getPublicKeyById(0).getData())
        .to.not.deep.equal(secondIdentity.getPublicKeyById(0).getData());
    });

    it('should refuse to choose an identity index when discovery does not complete', async function it() {
      // Slot 0's secp256k1 master key finds an identity, and the lookup of its
      // ML_DSA_65_ECDSA_P384 master key fails
      const classicalHash = account.identities.getIdentityHDKeyByIndex(0, 0)
        .privateKey.toPublicKey().hash.toString('hex');
      transportMock.getIdentityByPublicKeyHash.callsFake(async (publicKeyHash) => {
        if (Buffer.from(publicKeyHash).toString('hex') === classicalHash) {
          return identityFixture.toBuffer();
        }
        const unavailable: any = new Error('DAPI unavailable');
        unavailable.code = 14;
        throw unavailable;
      });
      const createAssetLockTransaction = this.sinon.spy(
        client.platform.identities.utils,
        'createAssetLockTransaction',
      );
      // An application that logs client errors: a background sync reports the failed lookup
      // there and carries on, which must not count as a completed discovery
      const reportedErrors: Error[] = [];
      client.on('error', (e) => { reportedErrors.push(e); });

      let error;
      try {
        await client.platform.identities.register(200000);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(Error);
      expect(error.message).to.equal('DAPI unavailable');
      // No slot chosen, nothing funded
      expect(createAssetLockTransaction).to.not.have.been.called();
      expect(transportMock.sendTransaction).to.not.have.been.called();
    });

    it('should join the discovery pass a running sync started', async function it() {
      const worker = account.getWorker('IdentitySyncWorker');
      const lookups = transportMock.getIdentityByPublicKeyHash;

      // The lookups of one pass on their own
      lookups.resetHistory();
      await worker.execute();
      const onePass = lookups.callCount;
      expect(onePass).to.be.greaterThan(0);

      // A background sync whose lookups wait until the registration has asked for its slot
      lookups.resetHistory();
      let release: () => void = () => {};
      const gate = new Promise<void>((resolve) => { release = resolve; });
      lookups.callsFake(async () => {
        await gate;
        const error: any = new Error('Identity not found');
        error.code = 5;
        throw error;
      });
      const discover = this.sinon.spy(worker, 'discover');

      const background = worker.execWorker();
      const registration = client.platform.identities.register(200000);
      setTimeout(release, 200);
      await Promise.all([background, registration]);

      // One pass served both
      expect(discover).to.have.been.calledOnce();
      expect(lookups.callCount).to.equal(onePass);
    });

    it('should give concurrent registrations of one account their own identity indexes', async () => {
      const accountIdentitiesCountBeforeTest = account.identities.getIdentityIds().length;

      const [first, second] = await Promise.all([
        client.platform.identities.register(200000),
        client.platform.identities.register(200000),
      ]);

      const importedIdentityIds = account.identities.getIdentityIds();
      expect(importedIdentityIds).to.have.lengthOf(accountIdentitiesCountBeforeTest + 2);
      expect(importedIdentityIds.slice(-2)).to.have.members([
        first.getId().toString(),
        second.getId().toString(),
      ]);
      // Each derived its keys at its own index
      expect(first.getPublicKeyById(0).getData())
        .to.not.deep.equal(second.getPublicKeyById(0).getData());
    });
  });

  describe('#platform.identities.topUp', async () => {
    it('should top up an identity', async () => {
      // Registering an identity we're going to top up
      const identity = await client.platform.identities.register(200000);
      // Topping up the identity
      await client.platform.identities.topUp(identity.getId(), 60000);

      expect(identity).to.be.not.null;

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(1).args[0];
      const interceptedIdentityStateTransition = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);
      const interceptedAssetLockProof = interceptedIdentityStateTransition.getAssetLockProof();

      expect(interceptedIdentityStateTransition.getType())
        .to.be.equal(StateTransitionTypes.IdentityTopUp);

      const transaction = new Transaction(transportMock.sendTransaction.getCall(1).args[0]);
      const isLock = createFakeInstantLock(transaction.hash);
      // Check intercepted st
      expect(interceptedAssetLockProof.getInstantLock()).to.be
        .deep.equal(isLock.toBuffer());
      expect(interceptedAssetLockProof.getTransaction()).to.be
        .deep.equal(transaction.toBuffer());
    });

    it('should throw TransitionBroadcastError when transport resolves error', async () => {
      // Registering an identity we're going to top up
      const identity = await client.platform.identities.register(200000);

      const errorResponse = {
        error: {
          code: 2,
          message: 'Error happened',
          data: {},
        },
      };

      dapiClientMock.platform.waitForStateTransitionResult.resolves(errorResponse);

      let error;
      try {
        // Topping up the identity
        await client.platform.identities.topUp(identity.getId(), 10000);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(error.getCode()).to.be.equal(errorResponse.error.code);
      expect(error.getMessage()).to.be.equal(errorResponse.error.message);
    });
  });

  describe('#platform.identities.update', async () => {
    it('should update an identity', async () => {
      const identity = await client.platform.identities.register(200000);

      const privateKey = new PrivateKey(privateKeyFixture);

      const newKey = new IdentityPublicKeyWithWitness(1);
      newKey.setId(3);
      newKey.setData(privateKey.toPublicKey().toBuffer());
      newKey.setSecurityLevel(IdentityPublicKey.SECURITY_LEVELS.CRITICAL);

      const publicKeysToAdd = [newKey];
      const publicKeysToDisable = [identity.getPublicKeys()[0]];

      // Updating the identity
      await client.platform.identities.update(identity, {
        add: publicKeysToAdd,
        disable: publicKeysToDisable,
      }, {
        3: privateKey,
      });

      expect(identity).to.be.not.null;

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(1).args[0];
      const interceptedIdentityStateTransition = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);

      expect(interceptedIdentityStateTransition.getType())
        .to.be.equal(StateTransitionTypes.IdentityUpdate);
      const publicKeysAdded = interceptedIdentityStateTransition.getPublicKeysToAdd();
      expect(publicKeysAdded.map((key) => key.toObject(true)))
        .to.deep.equal(publicKeysToAdd.map((key) => key.toObject(true)));
      const publicKeysDisabled = interceptedIdentityStateTransition.getPublicKeyIdsToDisable();
      expect(publicKeysDisabled).to.deep.equal(publicKeysToDisable.map((key) => key.getId()));
    });

    it('should add a hashed ML-DSA key without a private key or a proof of possession', async () => {
      const identity = await client.platform.identities.register(200000);
      const { TYPES } = IdentityPublicKey;

      const privateKey = await account.identities.getIdentityPrivateKeyById(
        identity.getId().toString(),
        4,
        TYPES.ML_DSA_65_HASH256,
      );
      const newKey = new IdentityPublicKeyWithWitness(1);
      newKey.setId(4);
      newKey.setType(TYPES.ML_DSA_65_HASH256);
      newKey.setData(Buffer.from(publicKeyDataFromPrivateKey(TYPES.ML_DSA_65_HASH256, privateKey)));
      newKey.setSecurityLevel(IdentityPublicKey.SECURITY_LEVELS.MEDIUM);

      // No private keys given
      await client.platform.identities.update(identity, { add: [newKey] });

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(1).args[0];
      const interceptedSt = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);
      const [addedKey] = interceptedSt.getPublicKeysToAdd();
      expect(addedKey.getType()).to.equal(TYPES.ML_DSA_65_HASH256);
      // The 32 byte hash only, and no proof of possession that would reveal the public key
      expect(addedKey.getData()).to.have.lengthOf(32);
      expect(Buffer.from(addedKey.getSignature() || [])).to.have.lengthOf(0);
    });

    it('should replace the master key with one derived at another key id', async () => {
      const identity = await client.platform.identities.register(200000);
      const { TYPES, SECURITY_LEVELS } = IdentityPublicKey;

      const privateKey = await account.identities.getIdentityPrivateKeyById(
        identity.getId().toString(),
        4,
        TYPES.ML_DSA_65_ECDSA_P384,
      );
      const newKey = new IdentityPublicKeyWithWitness(1);
      newKey.setId(4);
      newKey.setType(TYPES.ML_DSA_65_ECDSA_P384);
      newKey.setData(
        Buffer.from(publicKeyDataFromPrivateKey(TYPES.ML_DSA_65_ECDSA_P384, privateKey)),
      );
      newKey.setSecurityLevel(SECURITY_LEVELS.MASTER);

      await client.platform.identities.update(
        identity,
        { add: [newKey], disable: [identity.getPublicKeyById(0)] },
        { 4: privateKey },
      );

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(1).args[0];
      const interceptedSt = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);
      const [addedKey] = interceptedSt.getPublicKeysToAdd();
      expect(addedKey.getType()).to.equal(TYPES.ML_DSA_65_ECDSA_P384);
      expect(addedKey.getSecurityLevel()).to.equal(SECURITY_LEVELS.MASTER);
      expect(addedKey.getSignature()).to.have.lengthOf(3405);
      expect(interceptedSt.getPublicKeyIdsToDisable()).to.deep.equal([0]);
      expect(await interceptedSt.verifySignature(identity.getPublicKeyById(0))).to.equal(true);
    });

    it('should add a post-quantum key, signed by the post-quantum master key', async () => {
      const identity = await client.platform.identities.register(200000);
      const { TYPES } = IdentityPublicKey;

      // The wallet's ML_DSA_65 key at the identity's index and the new key's id
      const privateKey = await account.identities.getIdentityPrivateKeyById(
        identity.getId().toString(),
        4,
        TYPES.ML_DSA_65,
      );

      const newKey = new IdentityPublicKeyWithWitness(1);
      newKey.setId(4);
      newKey.setType(TYPES.ML_DSA_65);
      newKey.setData(Buffer.from(publicKeyDataFromPrivateKey(TYPES.ML_DSA_65, privateKey)));
      newKey.setSecurityLevel(IdentityPublicKey.SECURITY_LEVELS.MEDIUM);

      await client.platform.identities.update(identity, { add: [newKey] }, { 4: privateKey });

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(1).args[0];
      const interceptedSt = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);

      expect(interceptedSt.getType()).to.equal(StateTransitionTypes.IdentityUpdate);
      const [addedKey] = interceptedSt.getPublicKeysToAdd();
      expect(addedKey.getType()).to.equal(TYPES.ML_DSA_65);
      expect(addedKey.getData()).to.deep.equal(newKey.getData());
      // Its proof of possession is an ML-DSA-65 signature, and the transition's signature, by
      // the ML_DSA_65_ECDSA_P384 master key, a composite one
      expect(addedKey.getSignature()).to.have.lengthOf(3309);
      expect(interceptedSt.getSignaturePublicKeyId()).to.equal(0);
      expect(interceptedSt.getSignature()).to.have.lengthOf(3405);
      expect(await interceptedSt.verifySignature(identity.getPublicKeyById(0))).to.equal(true);
    });

    it('should throw TransitionBroadcastError when transport resolves error', async () => {
      // Registering an identity we're going to top up
      const identity = await client.platform.identities.register(200000);

      const errorResponse = {
        error: {
          code: 2,
          message: 'Error happened',
          data: {},
        },
      };

      dapiClientMock.platform.waitForStateTransitionResult.resolves(errorResponse);

      let error;
      try {
        // Topping up the identity
        await client.platform.identities.topUp(identity.getId(), 10000);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(error.getCode()).to.be.equal(errorResponse.error.code);
      expect(error.getMessage()).to.be.equal(errorResponse.error.message);
    });
  });

  describe('#platform.documents.broadcast', () => {
    it('should_refuse_a_multi_document_broadcast_with_upgrade_guidance', async () => {
      for (const documents of [
        { create: documentsFixture },
        { replace: [documentsFixture[0]], delete: [documentsFixture[1]] },
      ]) {
        await expect(client.platform.documents.broadcast(documents, identityFixture))
          .to.be.rejectedWith(BatchNotSupportedError, /js-evo-sdk.*BatchBuilder/);
      }
      expect(dapiClientMock.platform.broadcastStateTransition).not.to.have.been.called();
      expect(dapiClientMock.platform.waitForStateTransitionResult).not.to.have.been.called();
    });

    it('should throw TransitionBroadcastError when transport resolves error', async () => {
      const errorResponse = {
        error: {
          code: 2,
          message: 'Error happened',
          data: {},
        },
      };

      dapiClientMock.platform.waitForStateTransitionResult.resolves(errorResponse);

      let error;
      try {
        await client.platform.documents.broadcast({
          create: [documentsFixture[0]],
        }, identityFixture);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(error.getCode()).to.be.equal(errorResponse.error.code);
      expect(error.getMessage()).to.be.equal(errorResponse.error.message);
    });

    it('should sign with the keys of the slot an identity is stored at after an unused slot', async () => {
      // The identity at slot 1 only, slot 0 unused
      account.storage.getWalletStore(account.walletId).state.identities.delete(0);
      const identityAtSlotOne = await createIdentityFixtureInAccount(
        account,
        IdentityPublicKey.TYPES.ML_DSA_65,
        1,
      );
      dapiClientMock.platform.waitForStateTransitionResult.resolves({ proof: { }, metadata: { } });

      await client.platform.documents.broadcast({
        create: [documentsFixture[0]],
      }, identityAtSlotOne);

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(0).args[0];
      const interceptedSt = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);
      expect(await interceptedSt.verifySignature(
        identityAtSlotOne.getPublicKeyById(1),
      )).to.be.equal(true);
    });

    it('should refuse to sign with an identity key the wallet does not hold', async () => {
      // Key 1 of the identity is now another wallet's key: the wallet's key 1 is not its key
      const otherKey = await account.identities
        .getIdentityPrivateKeyByIndex(7, 1, IdentityPublicKey.TYPES.ML_DSA_65);
      const publicKeys = identityFixture.getPublicKeys();
      publicKeys[1].setData(
        Buffer.from(publicKeyDataFromPrivateKey(IdentityPublicKey.TYPES.ML_DSA_65, otherKey)),
      );
      identityFixture.setPublicKeys(publicKeys);

      let error;
      try {
        await client.platform.documents.broadcast({
          create: [documentsFixture[0]],
        }, identityFixture);
      } catch (e) {
        error = e;
      }

      // dpp refuses to sign with a private key that is not the identity key's
      expect(error).to.be.an.instanceOf(Error);
      expect(error.message).to.include('the private key is not the private key of the identity key');
      expect(dapiClientMock.platform.broadcastStateTransition).to.not.have.been.called();
    });

    it('should broadcast one document', async () => {
      const proofResponse = {
        proof: { },
        metadata: { },
      };

      dapiClientMock.platform.waitForStateTransitionResult.resolves(proofResponse);

      await client.platform.documents.broadcast({
        create: [documentsFixture[0]],
      }, identityFixture);

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(0).args[0];
      const interceptedSt = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);

      // .to.be.true() doesn't work after TS compilation in Chrome
      expect(await interceptedSt.verifySignature(
        identityFixture.getPublicKeyById(1),
      )).to.be.equal(true);

      const documentTransitions = interceptedSt.getTransitions();

      expect(documentTransitions.length).to.be.equal(1);
    });
  });

  describe('#platform.contracts.publish', () => {
    it('should throw TransitionBroadcastError when transport resolves error', async () => {
      const errorResponse = {
        error: {
          code: 2,
          message: 'Error happened',
          data: {},
        },
      };

      dapiClientMock.platform.waitForStateTransitionResult.resolves(errorResponse);

      let error;
      try {
        await client.platform.contracts.publish(dataContractFixture, identityFixture);
      } catch (e) {
        error = e;
      }

      expect(error).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(error.getCode()).to.be.equal(errorResponse.error.code);
      expect(error.getMessage()).to.be.equal(errorResponse.error.message);
    });

    it('should broadcast data contract', async () => {
      dapiClientMock.platform.waitForStateTransitionResult.resolves({
        proof: { },
        metadata: { },
      });

      await client.platform.contracts.publish(dataContractFixture, identityFixture);

      const serializedSt = dapiClientMock.platform.broadcastStateTransition.getCall(0).args[0];
      const interceptedSt = await client
        .platform.dpp.stateTransition.createFromBuffer(serializedSt);

      // .to.be.true() doesn't work after TS compilation in Chrome
      expect(await interceptedSt.verifySignature(
        identityFixture.getPublicKeyById(2),
      )).to.be.equal(true);
      expect(interceptedSt.getIdentityNonce()).to.be
        .deep.equal(dataContractFixture.getIdentityNonce());
      expect(interceptedSt.getDataContract().toObject())
        .to.be.deep.equal(dataContractFixture.toObject());
    });
  });
});
