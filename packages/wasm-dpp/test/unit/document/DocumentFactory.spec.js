const bs58 = require('bs58');
const crypto = require('crypto');

const getDataContractFixture = require('../../../lib/test/fixtures/getDataContractFixture');
const getDocumentsFixture = require('../../../lib/test/fixtures/getDocumentsFixture');
const generateRandomIdentifierAsync = require('../../../lib/test/utils/generateRandomIdentifierAsync');

let {
  Identifier, DocumentFactory, ExtendedDocument, getLatestProtocolVersion,
  MaxDocumentsTransitionsExceededError, IdentityContractNonceOutOfBoundsError,
  InvalidDocumentTypeInDataContractError, InvalidDocumentError,
  JsonSchemaError, NoDocumentsSuppliedError, MismatchOwnerIdsError, InvalidInitialRevisionError,
  InvalidActionNameError, DocumentCreateTransition,
} = require('../../..');

const { default: loadWasmDpp, SerializedObjectParsingError } = require('../../..');

describe('DocumentFactory', () => {
  let stateRepositoryMock;
  let ownerIdJs;
  let ownerId;
  let dataContract;
  let document;
  let documents;
  let rawDocument;
  let factory;
  let dataContractId;

  beforeEach(async () => {
    ({
      Identifier, DocumentFactory, ExtendedDocument, getLatestProtocolVersion,
      MaxDocumentsTransitionsExceededError, IdentityContractNonceOutOfBoundsError,
      // Errors:
      InvalidDocumentTypeInDataContractError,
      InvalidDocumentError,
      JsonSchemaError,
      NoDocumentsSuppliedError,
      MismatchOwnerIdsError,
      InvalidInitialRevisionError,
      InvalidActionNameError,
      DocumentCreateTransition,
    } = await loadWasmDpp());
  });

  beforeEach(async () => {
    dataContract = await getDataContractFixture();
    dataContractId = dataContract.getId();

    documents = await getDocumentsFixture(dataContract);
    ownerId = documents[0].getOwnerId();

    ([, , , document] = documents);

    factory = new DocumentFactory(1, { generate: () => crypto.randomBytes(32) });
  });

  describe('create', () => {
    it('should return new Document with specified type and data', () => {
      // NiceDocument is used instead of IndexedDocument, because the NiceDocument
      // should be valid for this test and it passes the DataContract validation.
      // The previous version of test passed due to the fact that
      // the mocked DataContract validator always returned true.
      const [niceDocument] = documents;

      const contractId = bs58.decode('FQco85WbwNgb5ix8QQAH6wurMcgEC5ENSCv5ixG9cj12');
      const name = 'Cutie';

      ownerIdJs = bs58.decode('5zcXZpTLWFwZjKjq3ME5KVavtZa9YUaZESVzrndehBhq');
      ownerId = Identifier.from(ownerIdJs);

      dataContract.setId(Identifier.from(contractId));

      const newDocument = factory.create(
        dataContract,
        ownerIdJs,
        niceDocument.getType(),
        { name },
      );

      expect(newDocument).to.be.an.instanceOf(ExtendedDocument);

      expect(newDocument.getType()).to.equal(niceDocument.getType());

      expect(newDocument.get('name')).to.equal(name);

      expect(newDocument.getDataContractId().toBuffer()).to.deep.equal(contractId);

      expect(newDocument.getOwnerId().toBuffer()).to.deep.equal(ownerIdJs);

      expect(newDocument.getRevision()).to.equal(DocumentCreateTransition.INITIAL_REVISION);

      // in case of rust version, it is impossible to test the ID, because the ID
      // is generated based on entropy generator which generates different output
      // every time and it cannot be mocked. ID generation should be verified
      // in a true unit test. Not here.
      expect(newDocument.getEntropy()).not.to.deep.be.equal(Buffer.alloc(32));

      expect(newDocument.getCreatedAt()).to.be.an.instanceOf(Date);
    });

    it('should throw an error if type is not defined', () => {
      const type = 'wrong';

      try {
        factory.create(dataContract, ownerId, type, {});

        expect.fail('InvalidDocumentTypeError should be thrown');
      } catch (e) {
        expect(e).to.be.an.instanceOf(InvalidDocumentTypeInDataContractError);
        expect(e.getType()).to.equal(type);
        expect(e.getDataContractId().toBuffer()).to.deep.equal(dataContractId);
      }
    });

    it('should throw an error if validation failed', () => {
      try {
        factory.create(dataContract, ownerId, 'invalidType', {});

        expect.fail('InvalidDocumentError should be thrown');
      } catch (e) {
        expect(e).to.be.an.instanceOf(InvalidDocumentTypeInDataContractError);
      }
    });
  });

  describe.skip('createFromObject', () => {
    it('should return new Data Contract with data from passed object', async () => {
      const result = await factory.createFromObject(rawDocument);

      expect(result).to.be.an.instanceOf(ExtendedDocument);
      expect(result.toObject()).to.deep.equal(document.toObject());

      expect(stateRepositoryMock.fetchDataContract).to.have.been.calledOnce();
    });

    it('should return new Document without validation if "skipValidation" option is passed - Rust', async () => {
      delete rawDocument.lastName;
      const result = await factory.createFromObject(rawDocument, { skipValidation: true });
      expect(result).to.be.an.instanceOf(ExtendedDocument);

      expect(result.toObject()).to.deep.equal(rawDocument);
      expect(stateRepositoryMock.fetchDataContract).to.have.been.calledOnce();
    });

    it('should throw InvalidDocumentError if passed object is not valid', async () => {
      delete rawDocument.lastName;

      try {
        await factory.createFromObject(rawDocument);

        expect.fail('InvalidDocumentError should be thrown');
      } catch (e) {
        expect(e).to.be.an.instanceOf(InvalidDocumentError);
        expect(e.getErrors()).to.have.length(1);

        // Identifiers don't survive conversion back and forth unless done through
        // a Document constructor
        const rawDocumentFromError = e.getRawDocument();
        rawDocumentFromError.$id = Buffer.from(rawDocumentFromError.$id);
        rawDocumentFromError.$dataContractId = Buffer.from(rawDocumentFromError.$dataContractId);
        rawDocumentFromError.$ownerId = Buffer.from(rawDocumentFromError.$ownerId);

        expect(rawDocumentFromError).to.deep.equal(rawDocument);

        const [consensusError] = e.getErrors();
        expect(consensusError).to.be.an.instanceOf(JsonSchemaError);
      }
    });

    it('should throw InvalidDocumentError if Data Contract is not valid', async () => {
      dataContract.setDocuments({ '$%34': { '^&*': 'Keck' } });
      stateRepositoryMock.fetchDataContract.resolves(dataContract);

      try {
        await factory.createFromObject(rawDocument);

        expect.fail('InvalidDocumentTypeInDataContractError should be thrown');
      } catch (e) {
        expect(e).to.be.an.instanceOf(InvalidDocumentTypeInDataContractError);

        expect(stateRepositoryMock.fetchDataContract.callCount).to.be.equal(1);
        const callArguments = stateRepositoryMock.fetchDataContract.getCall(0).args[0];

        expect(callArguments.toBuffer()).to.be.deep.equal(dataContract.getId().toBuffer());
      }
    });
  });

  describe.skip('createFromBuffer', () => {
    let serializedDocument;

    beforeEach(() => {
      // eslint-disable-next-line prefer-destructuring
      document = documents[8]; // document with binary fields
      serializedDocument = document.toBuffer();
      rawDocument = document.toObject();
    });

    it('should return new Document from serialized one', async () => {
      const result = await factory.createFromBuffer(serializedDocument);
      expect(result.toObject()).to.deep.equal(document.toObject());
      expect(stateRepositoryMock.fetchDataContract).to.have.been.calledOnce();
    });

    it('should throw InvalidDocumentError if the decoding fails with consensus error', async () => {
      stateRepositoryMock.fetchDataContract.resolves(null);
      serializedDocument = document.toBuffer();

      try {
        await factory.createFromBuffer(serializedDocument);

        expect.fail('should throw InvalidDocumentError');
      } catch (e) {
        expect(e).to.be.an.instanceOf(InvalidDocumentError);
      }
    });

    it('should throw an error if decoding fails with any other error', async () => {
      const serializeDocument = Buffer.alloc(160, 1);
      try {
        await factory.createFromBuffer(serializeDocument);

        expect.fail('should throw an error');
      } catch (e) {
        expect(e).to.be.instanceOf(SerializedObjectParsingError);
      }
    });
  });

  describe('createStateTransition', () => {
    it('should throw and error if documents have unknown action', async () => {
      try {
        factory.createStateTransition({
          unknown: documents,
        }, {});

        expect.fail('Error was not thrown');
      } catch (e) {
        // documents of unknown actions are filtered out
        expect(e).to.be.an.instanceOf(InvalidActionNameError);
        expect(e.getActions()).to.have.deep.members(['unknown']);
      }
    });

    it('should throw and error if no documents were supplied', async () => {
      try {
        factory.createStateTransition({}, {});
        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e).to.be.an.instanceOf(NoDocumentsSuppliedError);
      }
    });

    it.skip('should throw and error if documents have mixed owner ids', async () => {
      const newId = await generateRandomIdentifierAsync();
      documents[0].setOwnerId(newId);
      const rawDocuments = documents.map((d) => d.toObject());

      try {
        factory.createStateTransition({
          create: documents,
        });
        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e).to.be.an.instanceOf(MismatchOwnerIdsError);
        const rawDocumentsFromError = e.getDocuments().map((d) => d.toObject());
        expect(rawDocumentsFromError).to.have.deep.members(rawDocuments);
      }
    });

    it.skip('should throw and error if create documents have invalid initial version', async () => {
      documents[0].setRevision(3);
      const expectedDocument = documents[0].toObject();
      try {
        factory.createStateTransition({
          create: documents,
        });
        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e).to.be.an.instanceOf(InvalidInitialRevisionError);
        expect(e.getDocument().toObject()).to.deep.equal(expectedDocument);
      }
    });

    it('should reject two documents at protocol version 1', () => {
      try {
        factory.createStateTransition({
          create: documents.slice(0, 2),
        }, {
          [ownerId.toString()]: { [dataContractId.toString()]: '1' },
        });
        expect.fail('Expected the protocol version 1 batch limit');
      } catch (e) {
        expect(e).to.be.an.instanceOf(MaxDocumentsTransitionsExceededError);
        expect(e.getCode()).to.equal(10412);
      }
    });

    it('should reject a nonce supplied only for a different owner', async () => {
      const other = await generateRandomIdentifierAsync();
      try {
        factory.createStateTransition({ create: [documents[0]] }, {
          [other.toString()]: { [dataContractId.toString()]: '1' },
        });
        expect.fail('Expected a missing nonce counter');
      } catch (e) {
        expect(e).to.equal('Missing nonce for the document owner and data contract');
      }
    });

    it('should reject an explicit zero nonce', () => {
      try {
        factory.createStateTransition({ create: [documents[0]] }, {
          [ownerId.toString()]: { [dataContractId.toString()]: '0' },
        });
        expect.fail('Expected a nonzero nonce');
      } catch (e) {
        expect(e).to.be.an.instanceOf(IdentityContractNonceOutOfBoundsError);
      }
    });

    it('should preserve the caller order of deletes and creates when assigning nonces', () => {
      const latestFactory = new DocumentFactory(getLatestProtocolVersion());
      const create = documents.slice(0, 2);
      const remove = [documents[5]];
      const counters = { [ownerId.toString()]: { [dataContractId.toString()]: '7' } };
      const wire = (actions) => latestFactory.createStateTransition(actions, counters)
        .getTransitions().map((t) => [t.getAction(), t.getIdentityContractNonce()]);

      expect(wire({ delete: remove, create })).to.deep.equal([[2, 7n], [0, 8n], [0, 9n]]);
      expect(wire({ create, delete: remove })).to.deep.equal([[0, 7n], [0, 8n], [2, 9n]]);
    });

    it('should create a multi-document batch at the latest protocol version', async () => {
      const [newDocument] = await getDocumentsFixture(dataContract);
      newDocument.setData({ lastName: 'Keck' });

      const identityId = newDocument.getOwnerId();

      const latestFactory = new DocumentFactory(getLatestProtocolVersion());
      const stateTransition = latestFactory.createStateTransition({
        create: documents.slice(0, 2),
        replace: [newDocument],
      }, {
        [identityId.toString()]: {
          [dataContract.getId().toString()]: '1',
        },
      });

      const transitions = stateTransition.getTransitions();
      expect(transitions.map((t) => t.getAction())).to.deep.equal([0, 0, 1]);
      expect(transitions.map((t) => t.getIdentityContractNonce())).to.deep.equal([1n, 2n, 3n]);
      expect(transitions[2].getId()).to.deep.equal(newDocument.getId());
      expect(transitions[2].getRevision()).to.equal(2n);
    });
  });
});
