const crypto = require('crypto');
const getDataContractFixture = require('../../../lib/test/fixtures/getDataContractFixture');
const getBlsAdapterMock = require('../../../lib/test/mocks/getBlsAdapterMock');
const createStateRepositoryMock = require('../../../lib/test/mocks/createStateRepositoryMock');
const getPrivateAndPublicKeyForSigningFixture = require('../../../lib/test/fixtures/getPrivateAndPublicKeyForSigningFixture');

const { default: loadWasmDpp } = require('../../..');
let {
  DashPlatformProtocol, DataContract, ValidationResult,
  DataContractFactory, DataContractCreateTransition, DataContractUpdateTransition,
  getLatestProtocolVersion,
} = require('../../..');

describe('DataContractFacade', () => {
  let dpp;
  let dataContract;
  let dataContractFactory;
  let rawDataContract;
  let stateTransitionMock;

  before(async () => {
    ({
      DashPlatformProtocol, DataContract, ValidationResult, DataContractFactory,
      DataContractCreateTransition, DataContractUpdateTransition, getLatestProtocolVersion,
    } = await loadWasmDpp());
  });

  beforeEach(async function beforeEach() {
    stateTransitionMock = createStateRepositoryMock(this.sinon);
    // The contract is built at the protocol version its transitions are built at.
    // A newer contract's `sizedIntegerTypes` has no place in a version 1 transition,
    // and building one is refused.
    const protocolVersion = 1;

    dpp = new DashPlatformProtocol({ generate: () => crypto.randomBytes(32) }, protocolVersion);

    dataContract = await getDataContractFixture(undefined, protocolVersion);
    rawDataContract = dataContract.toObject();

    dataContractFactory = new DataContractFactory(
      protocolVersion,
      { generate: () => crypto.randomBytes(32) },
    );
  });

  describe('create', () => {
    it('should create DataContract', () => {
      const result = dpp.dataContract.create(
        dataContract.getOwnerId(),
        // eslint-disable-next-line
        BigInt(1),
        dataContract.getDocumentSchemas(),
      );

      expect(result).to.be.an.instanceOf(DataContract);

      expect(result.getOwnerId().toBuffer()).to.deep.equal(dataContract.getOwnerId().toBuffer());
      expect(result.getDocumentSchemas()).to.deep.equal(dataContract.getDocumentSchemas());
    });
  });

  describe('createFromObject', () => {
    it('should create DataContract from plain object', async () => {
      const result = await dpp.dataContract.createFromObject(rawDataContract);

      expect(result).to.be.an.instanceOf(DataContract);

      expect(result.toObject()).to.deep.equal(dataContract.toObject());
    });

    it('should write a contract created from a plain object whole, at the latest protocol version', async () => {
      const latestDataContract = await getDataContractFixture();

      const result = await dpp.dataContract.createFromObject(latestDataContract.toObject());

      const latestDpp = new DashPlatformProtocol(
        { generate: () => crypto.randomBytes(32) },
        getLatestProtocolVersion(),
      );
      const restored = await latestDpp.dataContract.createFromBuffer(result.toBuffer());

      expect(restored.toObject().config).to.include({
        $formatVersion: '2',
        sizedIntegerTypes: true,
      });
    });

    it('should edit the config of a contract created from a plain object', async () => {
      const latestDataContract = await getDataContractFixture();
      const rawLatestDataContract = latestDataContract.toObject();
      rawLatestDataContract.config.keepsHistory = false;

      const result = await dpp.dataContract.createFromObject(rawLatestDataContract);

      result.setConfig({ keepsHistory: true });

      expect(result.getConfig().keepsHistory).to.be.true();

      const latestDpp = new DashPlatformProtocol(
        { generate: () => crypto.randomBytes(32) },
        getLatestProtocolVersion(),
      );
      const restored = await latestDpp.dataContract.createFromBuffer(result.toBuffer());

      expect(restored.toObject()).to.deep.equal(result.toObject());
    });

    it('should write a contract created from a plain object with "skipValidation" at the protocol version of the facade', async () => {
      // With "skipValidation" the object is built at the facade's version, which at
      // protocol version 1 reads format version 0 only: `toObject` writes format version 1
      const rawFormatVersion0 = {
        $formatVersion: '0',
        id: rawDataContract.id,
        version: 1,
        ownerId: rawDataContract.ownerId,
        documentSchemas: rawDataContract.documentSchemas,
      };

      const result = await dpp.dataContract.createFromObject(
        rawFormatVersion0,
        { skipValidation: true },
      );

      // The bytes open with the format version: 0 at protocol version 1, 1 at the latest
      expect(result.toBuffer()[0]).to.equal(0);

      const restored = await dpp.dataContract.createFromBuffer(result.toBuffer());

      expect(restored.toObject()).to.deep.equal(result.toObject());
    });
  });

  describe('createFromBuffer', () => {
    it('should create DataContract from string', async () => {
      const contract = dpp.dataContract.create(
        dataContract.getOwnerId(),
        // eslint-disable-next-line
        BigInt(1),
        dataContract.getDocumentSchemas(),
      );

      const result = await dpp.dataContract.createFromBuffer(contract.toBuffer());

      expect(result).to.be.an.instanceOf(DataContract);
      expect(result.toObject()).to.deep.equal(contract.toObject());
    });

    it('should create the same DataContract from the bytes of one built at the latest protocol version', async () => {
      const latestDpp = new DashPlatformProtocol(
        { generate: () => crypto.randomBytes(32) },
        getLatestProtocolVersion(),
      );

      const contract = latestDpp.dataContract.create(
        dataContract.getOwnerId(),
        BigInt(1),
        dataContract.getDocumentSchemas(),
      );

      const bytes = contract.toBuffer();
      const result = await latestDpp.dataContract.createFromBuffer(bytes);

      expect(result.toObject()).to.deep.equal(contract.toObject());
      expect(result.toObject().config).to.include({
        $formatVersion: '2',
        sizedIntegerTypes: true,
      });
      // The contract read back is recorded at the version it was read at, so it writes the
      // same bytes again
      expect(result.toBuffer()).to.deep.equal(bytes);
    });
  });

  describe('createDataContractCreateTransition', () => {
    it('should create DataContractCreateTransition from DataContract', async () => {
      const stateTransition = await dataContractFactory
        .createDataContractCreateTransition(dataContract);

      const result = dpp.dataContract.createDataContractCreateTransition(dataContract);

      expect(result).to.be.an.instanceOf(DataContractCreateTransition);

      expect(result.toObject()).to.deep.equal(stateTransition.toObject());
    });
  });

  describe('createDataContractUpdateTransition', () => {
    it('should create DataContractUpdateTransition from buffer', async () => {
      const dataContractBuffer = dataContract.toBuffer();

      const dataContractNew = await dpp.dataContract.createFromBuffer(dataContractBuffer);

      const updatedDataContract = await dpp.dataContract.createFromObject(
        dataContractNew.toObject(),
      );

      updatedDataContract.incrementVersion();

      const dataContractUpdateTransition = dpp.dataContract
        // eslint-disable-next-line
        .createDataContractUpdateTransition(updatedDataContract, BigInt(1));

      const { identityPublicKey, privateKey } = await getPrivateAndPublicKeyForSigningFixture();

      dataContractUpdateTransition.sign(
        identityPublicKey,
        privateKey,
        await getBlsAdapterMock(),
      );

      const buf = dataContractUpdateTransition.toBuffer();
      stateTransitionMock.fetchDataContract.resolves(dataContract);

      const st = await dpp.stateTransition.createFromBuffer(buf);

      expect(st).to.be.an.instanceOf(DataContractUpdateTransition);
    });
  });

  describe.skip('validate', () => {
    it('should validate raw data contract', async () => {
      const result = await dpp.dataContract.validate(rawDataContract);

      expect(result).to.be.an.instanceOf(ValidationResult);
      expect(result.getErrors().length).to.be.equal(0);
    });

    it('should validate DataContract instance', async () => {
      const result = await dpp.dataContract.validate(dataContract);

      expect(result).to.be.an.instanceOf(ValidationResult);
      expect(result.getErrors().length).to.be.equal(0);
    });
  });
});
