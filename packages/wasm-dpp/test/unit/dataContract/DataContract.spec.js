const crypto = require('crypto');
const bs58 = require('bs58');

const generateRandomIdentifier = require('../../../lib/test/utils/generateRandomIdentifierAsync');
const getDataContractFixture = require('../../../lib/test/fixtures/getDataContractFixture');

const { default: loadWasmDpp } = require('../../../dist');

describe('DataContract', () => {
  let documentType;
  let documentSchema;
  let documentSchemas;
  let ownerId;
  let identityNonce;
  let contractId;
  let dataContract;
  let schemaDefs;

  let DataContract;
  let DataContractFactory;
  let DashPlatformProtocol;
  let ExtendedDocument;
  let Identifier;
  let getLatestProtocolVersion;

  const doubleSha256 = (bytes) => crypto.createHash('sha256')
    .update(crypto.createHash('sha256').update(bytes).digest())
    .digest();

  before(async () => {
    ({
      DataContract, DataContractFactory, DashPlatformProtocol, ExtendedDocument, Identifier,
      getLatestProtocolVersion,
    } = await loadWasmDpp());
  });

  beforeEach(async () => {
    documentType = 'niceDocument';

    documentSchema = {
      type: 'object',
      properties: {
        nice: {
          type: 'boolean',
          position: 0,
        },
        aBinaryProperty: {
          type: 'array',
          byteArray: true,
          position: 1,
        },
      },
      additionalProperties: false,
    };

    documentSchemas = {
      [documentType]: documentSchema,
    };

    ownerId = (await generateRandomIdentifier()).toBuffer();
    // eslint-disable-next-line
    identityNonce = BigInt(1);
    contractId = (await generateRandomIdentifier()).toBuffer();

    schemaDefs = { something: { type: 'string' } };

    dataContract = new DataContract({
      $formatVersion: '0',
      id: contractId,
      version: 1,
      ownerId,
      documentSchemas,
    });
  });

  describe('constructor', () => {
    it('should create new DataContract', async () => {
      dataContract = new DataContract({
        $formatVersion: '0',
        id: contractId,
        version: 1,
        ownerId,
        documentSchemas,
        schemaDefs,
      });

      expect(dataContract.getId().toBuffer()).to.deep.equal(contractId);
      expect(dataContract.getOwnerId().toBuffer()).to.deep.equal(ownerId);
      expect(dataContract.getDocumentSchemas()).to.deep.equal(documentSchemas);
      expect(dataContract.getSchemaDefs()).to.deep.equal(schemaDefs);
    });
  });

  describe('#getId', () => {
    it('should return DataContract Identifier', () => {
      const result = dataContract.getId();

      expect(result.toBuffer()).to.deep.equal(contractId);
      expect(result).to.be.instanceof(Identifier);
    });
  });

  describe('#getDocumentSchemas', () => {
    it('should get Documents definition', () => {
      const anotherDocuments = {
        anotherDocument: {
          type: 'object',
          properties: {
            name: {
              type: 'string',
              position: 0,
            },
          },
          additionalProperties: false,
        },
      };

      dataContract.setDocumentSchemas(anotherDocuments);
      expect(dataContract.getDocumentSchemas()).to.deep.equal(anotherDocuments);
    });
  });

  describe('#setDocumentSchemas', () => {
    it('should set Documents definition', () => {
      const anotherDocuments = {
        anotherDocument: {
          type: 'object',
          properties: {
            name: {
              type: 'string',
              position: 0,
            },
          },
          additionalProperties: false,
        },
      };

      dataContract.setDocumentSchemas(anotherDocuments);
      expect(dataContract.getDocumentSchemas()).to.deep.equal(anotherDocuments);
    });

    it('should keep the $defs when none are given, and compile against them', () => {
      dataContract = new DataContract({
        $formatVersion: '0',
        id: contractId,
        version: 1,
        ownerId,
        documentSchemas,
        schemaDefs,
      });

      // No document type refers to the $defs
      dataContract.setDocumentSchemas({
        anotherDocument: {
          type: 'object',
          properties: {
            name: {
              type: 'string',
              position: 0,
            },
          },
          additionalProperties: false,
        },
      });

      expect(dataContract.getSchemaDefs()).to.deep.equal(schemaDefs);

      // A document type that refers to them compiles against the $defs the contract keeps
      dataContract.setDocumentSchemas({
        referringDocument: {
          type: 'object',
          properties: {
            name: {
              $ref: '#/$defs/something',
              position: 0,
            },
          },
          additionalProperties: false,
        },
      });

      expect(dataContract.getSchemaDefs()).to.deep.equal(schemaDefs);
      expect(dataContract.hasDocumentType('referringDocument')).to.be.true();
    });
  });

  describe('#hasDocumentType', () => {
    it('should return true if Document schema is defined', () => {
      const result = dataContract.hasDocumentType('niceDocument');

      expect(result).to.equal(true);
    });

    it('should return false if Document schema is not defined', () => {
      const result = dataContract.hasDocumentType('undefinedDocument');

      expect(result).to.equal(false);
    });
  });

  describe('#setDocumentSchema', () => {
    it('should set Document schema', () => {
      const anotherType = 'prettyDocument';
      const anotherDefinition = {
        type: 'object',
        properties: {
          test: {
            type: 'string',
            position: 0,
          },
        },
        additionalProperties: false,
      };

      dataContract.setDocumentSchema(anotherType, anotherDefinition);

      const anotherDocuments = dataContract.getDocumentSchemas();

      expect(anotherDocuments).to.have.property(anotherType);
      expect(anotherDocuments[anotherType]).to.deep.equal(anotherDefinition);
      expect(dataContract.hasDocumentType(anotherType)).to.be.true();
    });
  });

  describe('#getDocumentSchema', () => {
    it('should throw error if Document is not defined', () => {
      try {
        dataContract.getDocumentSchema('undefinedObject');
        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.getMessage()).to.equal('data contract error: document type not found: can not get document type from contract');
      }
    });

    it('should return Document Schema', () => {
      const result = dataContract.getDocumentSchema(documentType);

      expect(result).to.deep.equal(documentSchema);
    });
  });

  describe('#setSchemaDefs', () => {
    it('should set $defs', () => {
      const $defs = {
        subSchema: {
          type: 'object',
          properties: {
            test: {
              type: 'string',
              position: 0,
            },
          },
          additionalProperties: false,
        },
      };

      dataContract.setSchemaDefs($defs);

      expect(dataContract.getSchemaDefs()).to.deep.equal($defs);
    });
  });

  describe('#getSchemaDefs', () => {
    it('should return $defs', () => {
      const result = dataContract.getSchemaDefs();

      expect(result).to.be.null();
    });
  });

  describe('#toJSON', () => {
    it('should return JataContract as plain object', () => {
      const result = dataContract.toJSON();

      expect(result).to.deep.equal({
        $formatVersion: '1',
        config: {
          $formatVersion: '0',
          canBeDeleted: false,
          documentsCanBeDeletedContractDefault: true,
          documentsKeepHistoryContractDefault: false,
          documentsMutableContractDefault: true,
          keepsHistory: false,
          readonly: false,
          requiresIdentityDecryptionBoundedKey: null,
          requiresIdentityEncryptionBoundedKey: null,
        },
        id: bs58.encode(contractId),
        version: 1,
        ownerId: bs58.encode(ownerId),
        schemaDefs: null,
        documentSchemas,
        createdAt: null,
        updatedAt: null,
        createdAtBlockHeight: null,
        updatedAtBlockHeight: null,
        createdAtEpoch: null,
        updatedAtEpoch: null,
        description: null,
        keywords: [],
        groups: {},
        tokens: {},
      });
    });

    it('should return plain object with "$defs" if present', () => {
      const $defs = {
        subSchema: { type: 'string' },
      };

      dataContract.setSchemaDefs($defs);

      const result = dataContract.toJSON();

      expect(result).to.deep.equal({
        $formatVersion: '1',
        config: {
          $formatVersion: '0',
          canBeDeleted: false,
          documentsCanBeDeletedContractDefault: true,
          documentsKeepHistoryContractDefault: false,
          documentsMutableContractDefault: true,
          keepsHistory: false,
          readonly: false,
          requiresIdentityDecryptionBoundedKey: null,
          requiresIdentityEncryptionBoundedKey: null,
        },
        id: bs58.encode(contractId),
        version: 1,
        ownerId: bs58.encode(ownerId),
        documentSchemas,
        schemaDefs: $defs,
        createdAt: null,
        updatedAt: null,
        createdAtBlockHeight: null,
        updatedAtBlockHeight: null,
        createdAtEpoch: null,
        updatedAtEpoch: null,
        description: null,
        keywords: [],
        groups: {},
        tokens: {},
      });
    });
  });

  describe('#toBuffer', () => {
    it('should return DataContract as a Buffer', () => {
      const result = dataContract.toBuffer();
      expect(result).to.be.instanceOf(Buffer);
      expect(result).to.have.lengthOf(236);
    });
  });

  describe('#hash', () => {
    it('should return DataContract hash', () => {
      const wasmResult = dataContract.hash();

      expect(wasmResult).to.be.instanceOf(Uint8Array);
      expect(Buffer.from(wasmResult)).to.deep.equal(doubleSha256(dataContract.toBuffer()));
    });

    it('should hash the bytes of a contract built at the latest protocol version', async () => {
      const latestDataContract = await getDataContractFixture();

      const result = latestDataContract.hash();

      expect(Buffer.from(result)).to.deep.equal(doubleSha256(latestDataContract.toBuffer()));
    });
  });

  describe('#setConfig and the document types', () => {
    let factory;

    const unsizedConfig = {
      canBeDeleted: false,
      readonly: false,
      keepsHistory: false,
      documentsKeepHistoryContractDefault: false,
      documentsMutableContractDefault: true,
      sizedIntegerTypes: false,
    };

    const schemasWithAmountBounded = (bounds) => ({
      note: {
        type: 'object',
        properties: {
          amount: {
            type: 'integer',
            position: 0,
            ...bounds,
          },
        },
        additionalProperties: false,
      },
    });

    beforeEach(() => {
      factory = new DataContractFactory(getLatestProtocolVersion());
    });

    it('should throw and leave the contract unchanged if its schemas cannot be built under the new config', () => {
      const contract = factory.create(
        ownerId,
        identityNonce,
        schemasWithAmountBounded({ minimum: 0, maximum: 1.5 }),
        unsizedConfig,
      );
      const objectBefore = contract.toObject();
      const bytesBefore = contract.toBuffer();

      // Sized integer types, under which 1.5 bounds no integer property
      try {
        contract.setConfig({ keepsHistory: true, sizedIntegerTypes: true });
        expect.fail('should refuse the config');
      } catch (e) {
        expect(e.message).to.include('not an integer');
      }

      expect(contract.toObject()).to.deep.equal(objectBefore);
      expect(contract.toBuffer()).to.deep.equal(bytesBefore);
    });

    it('should rebuild the document types for the new config so its bytes reopen as the same contract', async () => {
      const contract = factory.create(
        ownerId,
        identityNonce,
        schemasWithAmountBounded({ minimum: 0, maximum: 255 }),
        unsizedConfig,
      );

      contract.setConfig({ keepsHistory: true, sizedIntegerTypes: true });

      expect(contract.getConfig().sizedIntegerTypes).to.be.true();

      const dpp = new DashPlatformProtocol(
        { generate: () => crypto.randomBytes(32) },
        getLatestProtocolVersion(),
      );
      const restored = await dpp.dataContract.createFromBuffer(contract.toBuffer());

      expect(restored.toObject()).to.deep.equal(contract.toObject());
      expect(restored.toBuffer()).to.deep.equal(contract.toBuffer());
    });

    it('should keep the current values of the fields a partial config leaves out', () => {
      const contract = factory.create(
        ownerId,
        identityNonce,
        schemasWithAmountBounded({ minimum: 0, maximum: 255 }),
        unsizedConfig,
      );

      contract.setConfig({ keepsHistory: true });

      expect(contract.getConfig().keepsHistory).to.be.true();
      expect(contract.getConfig().sizedIntegerTypes).to.be.false();
    });

    it('should keep the documents of a protocol version 1 contract readable after a partial config edit', () => {
      const documentSchemasWithObject = {
        payment: {
          type: 'object',
          properties: {
            data: {
              type: 'object',
              properties: {
                amount: {
                  type: 'integer',
                  minimum: 0,
                  maximum: 255,
                  position: 0,
                },
              },
              required: ['amount'],
              additionalProperties: false,
              position: 0,
            },
          },
          additionalProperties: false,
        },
      };
      const rawContract = (config) => ({
        $formatVersion: '0',
        id: contractId,
        version: 1,
        ownerId,
        documentSchemas: documentSchemasWithObject,
        ...config,
      });

      const contract = new DataContract(rawContract({}));

      contract.setConfig({ keepsHistory: true });

      // Edited at protocol version 1, whose config (version 0) has no `sizedIntegerTypes`
      expect(contract.getConfig().keepsHistory).to.be.true();
      expect(contract.getConfig().$formatVersion).to.equal('0');
      expect(contract.getConfig()).to.not.have.property('sizedIntegerTypes');

      // wasm-dpp reads no extended document bytes back. A reader rebuilds the document type
      // from the version 0 config the bytes carry, so the document is written as under a
      // contract built at protocol version 1 with that config
      const builtWithTheConfig = new DataContract(rawContract({
        config: { $formatVersion: '0', keepsHistory: true },
      }));
      const documentId = crypto.randomBytes(32);
      const now = new Date().getTime();
      const rawDocument = {
        $protocolVersion: 1,
        $id: documentId,
        $type: 'payment',
        $dataContractId: contractId,
        $ownerId: ownerId,
        $revision: 1,
        $createdAt: now,
        $updatedAt: now,
        data: { amount: 42 },
      };

      const written = new ExtendedDocument(rawDocument, contract).toBuffer();

      expect(written).to.deep.equal(
        new ExtendedDocument(rawDocument, builtWithTheConfig).toBuffer(),
      );
    });

    it('should throw and leave a protocol version 1 contract unchanged if given sizedIntegerTypes', () => {
      const objectBefore = dataContract.toObject();
      const bytesBefore = dataContract.toBuffer();

      try {
        dataContract.setConfig({ sizedIntegerTypes: true });
        expect.fail('should refuse the config');
      } catch (e) {
        expect(String(e.message || e)).to.include('sizedIntegerTypes');
      }

      expect(dataContract.toObject()).to.deep.equal(objectBefore);
      expect(dataContract.toBuffer()).to.deep.equal(bytesBefore);
    });
  });

  describe('#setIdentityNonce', () => {
    it('should set entropy', () => {
      dataContract.setIdentityNonce(identityNonce);

      expect(dataContract.getIdentityNonce()).to.deep.equal(identityNonce);
    });
  });

  describe.skip('#setConfig', () => {
    it('should set config', () => {
      const config = {
        allow: true,
        readonly: true,
        keepsHistory: true,
        documentsKeepHistoryContractDefault: true,
        documentsMutableContractDefault: true,
      };

      dataContract.setConfig(config);

      const restoredConfig = dataContract.getConfig();

      expect(config).to.deep.equal(restoredConfig);
    });
  });
});
