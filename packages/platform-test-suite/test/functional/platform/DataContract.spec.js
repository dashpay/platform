const Dash = require('dash');
const { signStateTransition } = require('dash/build/SDK/Client/Platform/signStateTransition');

const getDataContractFixture = require('../../../lib/test/fixtures/getDataContractFixture');

const createClientWithFundedWallet = require('../../../lib/test/createClientWithFundedWallet');
const waitForSTPropagated = require('../../../lib/waitForSTPropagated');

const {
  Errors: {
    StateTransitionBroadcastError,
  },
  PlatformProtocol: {
    IdentityNotFoundError,
    InvalidDataContractVersionError,
    IncompatibleDocumentTypeSchemaError,
  },
} = Dash;

// A published data contract carries platform-stamped metadata (createdAt,
// updatedAt and their block-height / epoch counterparts) that a locally
// created, never-published fixture does not. `toObject()` emits these fields
// from the contract's native serialization format, so strip them before
// comparing structural equality between a fixture and a fetched contract.
const getContractObject = (dataContract) => {
  const contractObject = dataContract.toObject();

  delete contractObject.createdAt;
  delete contractObject.updatedAt;
  delete contractObject.createdAtBlockHeight;
  delete contractObject.updatedAtBlockHeight;
  delete contractObject.createdAtEpoch;
  delete contractObject.updatedAtEpoch;

  return contractObject;
};

describe('Platform', () => {
  describe('Data Contract', function main() {
    this.timeout(700000);

    let client;
    let dataContractFixture;
    let identity;

    before(async () => {
      client = await createClientWithFundedWallet(350000000); // 3.5 Dash

      // Looks like updating the contact and keeping history requires about
      // 7 million credits in fees. Investigate this further.
      identity = await client.platform.identities.register(300000000); // 3 Dash
      const nextNonce = await client.platform
        .nonceManager.bumpIdentityNonce(identity.getId());
      dataContractFixture = await getDataContractFixture(nextNonce);
    });

    after(async () => {
      if (client) {
        await client.disconnect();
      }
    });

    it('should fail to create new data contract with unknown owner', async () => {
      // if no identity is specified
      // random is generated within the function
      dataContractFixture = await getDataContractFixture(1);

      let broadcastError;

      try {
        await client.platform.contracts.publish(dataContractFixture, identity);
      } catch (e) {
        broadcastError = e;
      }

      expect(broadcastError).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(broadcastError.getCause().getCode()).to.equal(20000);
      expect(broadcastError.getCause()).to.be.an.instanceOf(IdentityNotFoundError);
    });

    it('should expose validation error when document property positions are not contiguous', async () => {
      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      const identityNonce = await client.platform.nonceManager
        .bumpIdentityNonce(identity.getId());
      const invalidDataContract = await getDataContractFixture(identityNonce, identity.getId());

      const documentSchema = invalidDataContract.getDocumentSchema('niceDocument');
      documentSchema.properties.name.position = 5;
      invalidDataContract.setDocumentSchema('niceDocument', documentSchema, { skipValidation: true });

      let broadcastError;

      try {
        await client.platform.contracts.publish(invalidDataContract, identity);
      } catch (e) {
        broadcastError = e;
      }

      expect(broadcastError).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(broadcastError.getCode()).to.equal(10411);
      expect(broadcastError.getMessage()).to.equal('position field is not present for document type "niceDocument"');
    });

    it('should create new data contract with previously created identity as an owner', async () => {
      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      const identityNonce = await client.platform.nonceManager
        .bumpIdentityNonce(identity.getId());
      dataContractFixture = await getDataContractFixture(identityNonce, identity.getId());

      await client.platform.contracts.publish(dataContractFixture, identity);
    });

    it('should be able to get newly created data contract', async () => {
      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      const fetchedDataContract = await client.platform.contracts.get(
        dataContractFixture.getId(),
      );

      expect(fetchedDataContract).to.be.not.null();
      expect(getContractObject(dataContractFixture)).to.deep.equal(getContractObject(fetchedDataContract));
    });

    it('should not be able to update an existing data contract if version is incorrect', async () => {
      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      const fetchedDataContract = await client.platform.contracts.get(
        dataContractFixture.getId(),
      );

      fetchedDataContract.setVersion(fetchedDataContract.getVersion() + 2);

      let broadcastError;

      try {
        await client.platform.contracts.update(fetchedDataContract, identity);
      } catch (e) {
        broadcastError = e;
      }

      expect(broadcastError).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(broadcastError.getCause().getCode()).to.equal(10212);
      expect(broadcastError.getCause()).to.be.an.instanceOf(InvalidDataContractVersionError);
    });

    it('should charge archive fees on a paid contract update refusal near 100 kB', async function testArchiveFee() {
      const { platform } = client;
      if (await platform.getNetworkProtocolVersion() < 16) {
        this.skip();
      }

      const dpp = await platform.getContractWriteDpp();
      const id = dataContractFixture.getId();
      const owner = identity.getId();
      const balance = async () => BigInt((await platform.identities.get(owner)).getBalance());

      // State validation rejects the skipped version after admission. Both
      // updates write only the nonce and differ in the size of one comment.
      const refuse = async (length) => {
        const contract = await platform.contracts.get(id);
        contract.setVersion(contract.getVersion() + 2);
        contract.setDocumentSchema('extra', {
          type: 'object',
          properties: {
            p: { type: 'string', position: 0, $comment: 'x'.repeat(length) },
          },
          additionalProperties: false,
        });
        const nonce = await platform.nonceManager.bumpIdentityContractNonce(owner, id);
        const transition = dpp.dataContract.createDataContractUpdateTransition(contract, nonce);
        await signStateTransition(platform, transition, identity, 2);
        const bytes = transition.toBuffer().length;
        const before = await balance();
        let error;
        try {
          await platform.broadcastStateTransition(transition);
        } catch (e) {
          error = e;
        }
        expect(error).to.be.an.instanceOf(StateTransitionBroadcastError);
        expect(error.getCause()).to.be.an.instanceOf(InvalidDataContractVersionError);
        await waitForSTPropagated();
        const charged = before - await balance();
        expect(charged > BigInt(bytes) * 6750n).to.be.true();
        return { bytes, charged };
      };

      const small = await refuse(1000);
      const large = await refuse(90000);
      expect(large.bytes).to.be.within(90000, 99999);
      const deltaBytes = BigInt(large.bytes - small.bytes);
      const extra = (large.charged - small.charged) - deltaBytes * 6750n;
      // PV16 charges 5,000 credits per full 64-byte block of signable bytes.
      // Both updates have the same signature overhead, so the block count delta
      // is either floor or ceil of the byte delta divided by 64.
      const minHashFee = (deltaBytes / 64n) * 5000n;
      const maxHashFee = ((deltaBytes + 63n) / 64n) * 5000n;
      // Allow up to 20 credits per byte for schema validation before refusal.
      const maxExtra = maxHashFee + deltaBytes * 20n;
      expect(
        extra >= minHashFee && extra <= maxExtra,
        `extra ${extra} for ${deltaBytes} bytes must be in [${minHashFee}, ${maxExtra}]`,
      ).to.be.true();
    });

    it('should not be able to update an existing data contract if schema is not backward compatible', async () => {
      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      const fetchedDataContract = await client.platform.contracts.get(
        dataContractFixture.getId(),
      );

      const documentSchema = fetchedDataContract.getDocumentSchema('withByteArrays');
      delete documentSchema.properties.identifierField;
      fetchedDataContract.setDocumentSchema('withByteArrays', documentSchema);

      let broadcastError;

      try {
        await client.platform.contracts.update(fetchedDataContract, identity);
      } catch (e) {
        broadcastError = e;
      }

      expect(broadcastError).to.be.an.instanceOf(StateTransitionBroadcastError);
      expect(broadcastError.getCause().getCode()).to.equal(10246);
      expect(broadcastError.getCause()).to.be.an.instanceOf(IncompatibleDocumentTypeSchemaError);
    });

    it('should be able to update an existing data contract', async () => {
      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      const fetchedDataContract = await client.platform.contracts.get(
        dataContractFixture.getId(),
      );

      const newDocumentType = 'myAwesomeDocument';

      // binary contract representation doesn't have a contract config in it,
      // and we set default value on deserialization, so we need to set it
      // here to avoid the error, as original contract has a non-default
      // value here
      fetchedDataContract.setConfig({
        canBeDeleted: false,
        readonly: false,
        keepsHistory: true,
        documentsKeepHistoryContractDefault: false,
        documentsMutableContractDefault: true,
      });
      fetchedDataContract.setDocumentSchema(newDocumentType, {
        type: 'object',
        indices: [
          {
            name: 'firstName',
            properties: [
              { firstName: 'asc' },
            ],
            unique: true,
          },
          {
            name: 'firstNameLastName',
            properties: [
              { firstName: 'asc' },
              { lastName: 'asc' },
            ],
            unique: true,
          },
        ],
        properties: {
          firstName: {
            type: 'string',
            maxLength: 63,
            position: 0,
          },
          lastName: {
            type: 'string',
            maxLength: 63,
            position: 1,
          },
        },
        required: ['firstName', '$createdAt', '$updatedAt', 'lastName'],
        additionalProperties: false,
      });

      await client.platform.contracts.update(fetchedDataContract, identity);

      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      client.getApps().set('customContract', {
        contractId: fetchedDataContract.getId(),
        contract: fetchedDataContract,
      });

      const document = await client.platform.documents.create(
        `customContract.${newDocumentType}`,
        identity,
        {
          firstName: 'myName',
          lastName: 'myLastName',
        },
      );

      await client.platform.documents.broadcast({
        create: [document],
      }, identity);

      // Additional wait time to mitigate testnet latency
      await waitForSTPropagated();

      const [fetchedDocument] = await client.platform.documents.get(
        `customContract.${newDocumentType}`,
        { where: [['firstName', '==', 'myName']] },
      );

      expect(fetchedDocument.getData()).to.deep.equal(
        {
          firstName: 'myName',
          lastName: 'myLastName',
        },
      );

      const contractHistory = await client.platform.contracts
        .history(dataContractFixture.getId(), 0, 10, 0);

      // By default, history is not really sorted, since it's a map
      const historyPairs = Object.entries(contractHistory);
      historyPairs.sort((a, b) => a[0] - b[0]);

      expect(historyPairs).to.have.lengthOf(2);

      const [originalContractDate, originalContract] = Object.entries(contractHistory)[0];
      expect(getContractObject(originalContract)).to.be.deep.equal(getContractObject(dataContractFixture));

      const [updatedContractDate, updatedContract] = Object.entries(contractHistory)[1];
      // Version is updated separately inside SDK on a cloned contract, so we need to update it
      //  here manually to compare
      fetchedDataContract.incrementVersion();
      expect(getContractObject(updatedContract)).to.be.deep.equal(getContractObject(fetchedDataContract));

      expect(Number(updatedContractDate)).to.be.greaterThan(Number(originalContractDate));
    });
  });
});
