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
  let Identifier;
  let getLatestProtocolVersion;

  const doubleSha256 = (bytes) => crypto.createHash('sha256')
    .update(crypto.createHash('sha256').update(bytes).digest())
    .digest();

  before(async () => {
    ({
      DataContract, Identifier, getLatestProtocolVersion,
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

    it('should write a contract at the protocol version it was built at', async () => {
      const latestDataContract = await getDataContractFixture();

      expect(latestDataContract.toBuffer()).to.deep.equal(
        latestDataContract.toBuffer(getLatestProtocolVersion()),
      );
    });

    it('should throw if the protocol version given cannot carry the whole contract', async () => {
      const latestDataContract = await getDataContractFixture();

      expect(() => latestDataContract.toBuffer(1)).to.throw(
        'the data contract cannot be written at protocol version 1 without losing part of it',
      );
    });

    it('should write a contract at a later protocol version than it was built at', () => {
      const result = dataContract.toBuffer(getLatestProtocolVersion());

      expect(result).to.be.instanceOf(Buffer);
      expect(result).to.not.deep.equal(dataContract.toBuffer());
    });

    it('should throw if a config set later does not fit the protocol version the contract was built at', async () => {
      const latestDataContract = await getDataContractFixture();
      dataContract.setConfig(latestDataContract.getConfig());

      expect(() => dataContract.toBuffer()).to.throw(
        'the data contract cannot be written at protocol version 1 without losing part of it',
      );
      expect(dataContract.toBuffer(getLatestProtocolVersion())).to.be.instanceOf(Buffer);
    });
  });

  describe('#hash', () => {
    it('should return DataContract hash', () => {
      const wasmResult = dataContract.hash();

      expect(wasmResult).to.be.instanceOf(Uint8Array);
      expect(Buffer.from(wasmResult)).to.deep.equal(doubleSha256(dataContract.toBuffer()));
    });

    it('should hash a contract at the protocol version it was built at', async () => {
      const latestDataContract = await getDataContractFixture();

      const result = latestDataContract.hash();

      expect(result).to.deep.equal(latestDataContract.hash(getLatestProtocolVersion()));
      expect(Buffer.from(result)).to.deep.equal(doubleSha256(latestDataContract.toBuffer()));
    });

    it('should throw if the protocol version given cannot carry the whole contract', async () => {
      const latestDataContract = await getDataContractFixture();

      expect(() => latestDataContract.hash(1)).to.throw(
        'the data contract cannot be written at protocol version 1 without losing part of it',
      );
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
