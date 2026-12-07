const getDataContractFixture = require('../../../../../lib/test/fixtures/getDataContractFixture');
const { default: loadWasmDpp } = require('../../../../..');
const { StateTransitionTypes, getLatestProtocolVersion } = require('../../../../..');

describe('DataContractCreateTransition', () => {
  let stateTransition;
  let dataContract;
  let DataContractCreateTransition;
  let Identifier;

  before(async () => {
    ({
      DataContractCreateTransition, Identifier,
    } = await loadWasmDpp());
  });

  beforeEach(async () => {
    dataContract = await getDataContractFixture();

    stateTransition = new DataContractCreateTransition({
      protocolVersion: 1,
      dataContract: dataContract.toObject(),
      identityNonce: 1,
    });
  });
  //
  // describe('#getProtocolVersion', () => {
  //   it('should return the current protocol version', () => {
  //     const result = stateTransition.getProtocolVersion();
  //
  //     expect(result).to.equal(getLatestProtocolVersion());
  //   });
  // });

  describe('#getType', () => {
    it('should return State Transition type', () => {
      const result = stateTransition.getType();

      expect(result).to.equal(StateTransitionTypes.DataContractCreate);
    });
  });

  describe('#getDataContract', () => {
    it('should return Data Contract', () => {
      const result = stateTransition.getDataContract();

      expect(result.toObject()).to.deep.equal(dataContract.toObject());
    });

    it('should return Data Contract with specific protocol version', () => {
      const result = stateTransition.getDataContract(1);

      expect(result.toObject()).to.deep.equal(dataContract.toObject());
    });

    it('should return Data Contract written at the protocol version it was read at', () => {
      const latestDataContract = stateTransition.getDataContract();

      expect(latestDataContract.toBuffer()).to.deep.equal(
        latestDataContract.toBuffer(getLatestProtocolVersion()),
      );

      // Read at protocol version 1, whose config cannot carry `sizedIntegerTypes`
      expect(() => stateTransition.getDataContract(1).toBuffer()).to.throw(
        'the data contract cannot be written at protocol version 1 without losing part of it',
      );
    });
  });

  describe.skip('#toJSON', () => {
    it('should return State Transition as plain JS object', () => {
      const dc = dataContract.toJSON();
      delete dc.$defs;

      expect(stateTransition.toJSON(true)).to.deep.equal({
        protocolVersion: 1,
        type: StateTransitionTypes.DataContractCreate,
        dataContract: dc,
        entropy: dataContract.getEntropy().toString('base64'),
      });
    });
  });

  describe('#toBuffer', () => {
    it('should return serialized State Transition', () => {
      const result = stateTransition.toBuffer();
      expect(result).to.be.instanceOf(Buffer);
      // The fixture contract carries a V2 config (protocol version 14), whose optional
      // moderation declaration is one more bincode byte than a V1 config.
      expect(result).to.have.lengthOf(2371);
    });

    it('should be able to restore contract config from bytes', () => {
      const config = stateTransition.getDataContract().getConfig();
      config.keepsHistory = true;
      // stateTransition.setDataContractConfig(config);
      expect(stateTransition.getDataContract().getConfig().keepsHistory).to.be.true();
      const buffer = stateTransition.toBuffer();
      const restoredSt = DataContractCreateTransition.fromBuffer(buffer);
      expect(restoredSt.getDataContract().getConfig().keepsHistory).to.be.true();
    });
  });

  describe('#getOwnerId', () => {
    it('should return owner id', async () => {
      const result = stateTransition.getOwnerId();
      const reference = stateTransition.getDataContract().getOwnerId();

      expect(result.toBuffer()).to.deep.equal(reference.toBuffer());
    });
  });

  describe('#getModifiedDataIds', () => {
    it('should return ids of affected data contracts', () => {
      const result = stateTransition.getModifiedDataIds();

      expect(result.length).to.be.equal(1);
      const contractId = result[0];

      expect(contractId).to.be.an.instanceOf(Identifier);
      expect(contractId.toBuffer()).to.be.deep.equal(dataContract.getId().toBuffer());
    });
  });

  describe('#isDataContractStateTransition', () => {
    it('should return true', () => {
      expect(stateTransition.isDataContractStateTransition()).to.be.true();
    });
  });

  describe('#isDocumentStateTransition', () => {
    it('should return false', () => {
      expect(stateTransition.isDocumentStateTransition()).to.be.false();
    });
  });

  describe('#isIdentityStateTransition', () => {
    it('should return false', () => {
      expect(stateTransition.isIdentityStateTransition()).to.be.false();
    });
  });
});
