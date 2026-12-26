const { v0: { PlatformPromiseClient } } = require('../../../../../..');

describe('PlatformPromiseClient', () => {
  let platformPromiseClient;
  let request;
  let response;

  beforeEach(function main() {
    request = 'test request';
    response = 'test response';

    platformPromiseClient = new PlatformPromiseClient('https://localhost/');
    platformPromiseClient.client = {
      broadcastStateTransition: this.sinon.stub().resolves(response),
      getIdentity: this.sinon.stub().resolves(response),
      getIdentitiesContractKeys: this.sinon.stub().resolves(response),
      getDataContract: this.sinon.stub().resolves(response),
      getAssetLockOutpointInfo: this.sinon.stub().resolves(response),
      getDocuments: this.sinon.stub().resolves(response),
      getEpochsInfo: this.sinon.stub().resolves(response),
      getProtocolVersionUpgradeVoteStatus: this.sinon.stub().resolves(response),
      getProtocolVersionUpgradeState: this.sinon.stub().resolves(response),
      getIdentityContractNonce: this.sinon.stub().resolves(response),
      getIdentityNonce: this.sinon.stub().resolves(response),
      getIdentityKeys: this.sinon.stub().resolves(response),
      getIdentityBalance: this.sinon.stub().resolves(response),
      getYesNoVotePollState: this.sinon.stub().resolves(response),
      getMasternodeYesNoVote: this.sinon.stub().resolves(response),
      getEmergencySwitches: this.sinon.stub().resolves(response),
      getEmergencySwitchFlips: this.sinon.stub().resolves(response),
      getContractExecution: this.sinon.stub().resolves(response),
      getAddressesPublicKeys: this.sinon.stub().resolves(response),
      getPrivateDocumentEntries: this.sinon.stub().resolves(response),
      getRecentStateTransitionStatus: this.sinon.stub().resolves(response),
      getOwnerTransactionsInBlock: this.sinon.stub().resolves(response),
      getBlocks: this.sinon.stub().resolves(response),
      subscribeToEvents: this.sinon.stub().returns(response),
    };
  });

  describe('#broadcastStateTransition', () => {
    it('should broadcast state transition', async () => {
      const result = await platformPromiseClient.broadcastStateTransition(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.broadcastStateTransition).to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.broadcastStateTransition({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getIdentity', () => {
    it('should get identity', async () => {
      const result = await platformPromiseClient.getIdentity(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getIdentity)
        .to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getIdentity({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getIdentitiesContractKeys', () => {
    it('should get identities', async () => {
      const result = await platformPromiseClient.getIdentitiesContractKeys(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getIdentitiesContractKeys)
        .to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getIdentitiesContractKeys({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getDataContract', () => {
    it('should get data contract', async () => {
      const result = await platformPromiseClient.getDataContract(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getDataContract).to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getDataContract({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getAssetLockOutpointInfo', () => {
    it('should get asset lock outpoint info', async () => {
      const result = await platformPromiseClient.getAssetLockOutpointInfo(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getAssetLockOutpointInfo)
        .to.be.calledOnceWith(request);
    });

    it('should keep the message conversion when the caller passes interceptors', async () => {
      const passThrough = (options, nextCall) => nextCall(options);

      await platformPromiseClient.getAssetLockOutpointInfo(
        request,
        {},
        { interceptors: [passThrough], deadline: 5 },
      );

      const [, , callOptions] = platformPromiseClient.client.getAssetLockOutpointInfo
        .firstCall.args;
      expect(callOptions.deadline).to.equal(5);
      expect(callOptions.interceptors).to.have.lengthOf(2);
      expect(callOptions.interceptors[0]).to.equal(passThrough);
      expect(callOptions.interceptors[1]).to.be.a('function');
      expect(callOptions.interceptors[1]).to.not.equal(passThrough);
    });

    it('should throw an error when metadata is not an object', () => {
      expect(() => platformPromiseClient.getAssetLockOutpointInfo({}, 'metadata'))
        .to.throw('metadata must be an object');
    });
  });

  describe('#getDocuments', () => {
    it('should get documents', async () => {
      const result = await platformPromiseClient.getDocuments(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getDocuments).to.be.calledOnceWith(request);
    });
  });

  describe('#getEpochsInfo', () => {
    it('should get epochs info', async () => {
      const result = await platformPromiseClient.getEpochsInfo(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getEpochsInfo).to.be.calledOnceWith(request);
    });
  });

  describe('#getProtocolVersionUpgradeVoteStatus', () => {
    it('should get version upgrade votes status', async () => {
      const result = await platformPromiseClient.getProtocolVersionUpgradeVoteStatus(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getProtocolVersionUpgradeVoteStatus)
        .to.be.calledOnceWith(request);
    });
  });

  describe('#getProtocolVersionUpgradeState', () => {
    it('should get version upgrade state', async () => {
      const result = await platformPromiseClient.getProtocolVersionUpgradeState(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getProtocolVersionUpgradeState)
        .to.be.calledOnceWith(request);
    });
  });

  describe('#getIdentityContractNonce', () => {
    it('should get identity contract nonce', async () => {
      const result = await platformPromiseClient.getIdentityContractNonce(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getIdentityContractNonce)
        .to.be.calledOnceWith(request);
    });
  });

  describe('#getIdentityNonce', () => {
    it('should get identity nonce', async () => {
      const result = await platformPromiseClient.getIdentityNonce(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getIdentityNonce)
        .to.be.calledOnceWith(request);
    });
  });

  describe('#getIdentityKeys', () => {
    it('should get identity keys', async () => {
      const result = await platformPromiseClient.getIdentityKeys(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getIdentityKeys)
        .to.be.calledOnceWith(request);
    });
  });

  describe('#getIdentityBalance', () => {
    it('should get identity balance', async () => {
      const result = await platformPromiseClient.getIdentityBalance(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getIdentityBalance)
        .to.be.calledOnceWith(request);
    });
  });

  describe('#getYesNoVotePollState', () => {
    it('should get yes/no vote poll state', async () => {
      const result = await platformPromiseClient.getYesNoVotePollState(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getYesNoVotePollState)
        .to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getYesNoVotePollState({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getMasternodeYesNoVote', () => {
    it('should get masternode yes/no vote', async () => {
      const result = await platformPromiseClient.getMasternodeYesNoVote(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getMasternodeYesNoVote)
        .to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getMasternodeYesNoVote({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getEmergencySwitches', () => {
    it('should get emergency switches', async () => {
      const result = await platformPromiseClient.getEmergencySwitches(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getEmergencySwitches)
        .to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getEmergencySwitches({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getEmergencySwitchFlips', () => {
    it('should get emergency switch flips', async () => {
      const result = await platformPromiseClient.getEmergencySwitchFlips(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getEmergencySwitchFlips)
        .to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getEmergencySwitchFlips({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getContractExecution', () => {
    it('should get what is kept about contracts with code', async () => {
      const result = await platformPromiseClient.getContractExecution(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getContractExecution)
        .to.be.calledOnceWith(request);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getContractExecution({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getAddressesPublicKeys', () => {
    it('should get the public keys addresses have stored', async () => {
      const result = await platformPromiseClient.getAddressesPublicKeys(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getAddressesPublicKeys)
        .to.be.calledOnceWith(request);
    });

    it('should keep the message conversion when the caller passes interceptors', async () => {
      const passThrough = (options, nextCall) => nextCall(options);

      await platformPromiseClient.getAddressesPublicKeys(
        request,
        {},
        { interceptors: [passThrough], deadline: 5 },
      );

      const [, , callOptions] = platformPromiseClient.client.getAddressesPublicKeys
        .firstCall.args;
      expect(callOptions.deadline).to.equal(5);
      expect(callOptions.interceptors).to.have.lengthOf(2);
      expect(callOptions.interceptors[0]).to.equal(passThrough);
      expect(callOptions.interceptors[1]).to.be.a('function');
      expect(callOptions.interceptors[1]).to.not.equal(passThrough);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getAddressesPublicKeys({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getPrivateDocumentEntries', () => {
    it('should get private document entries', async () => {
      const result = await platformPromiseClient.getPrivateDocumentEntries(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getPrivateDocumentEntries)
        .to.be.calledOnceWith(request);
    });

    it('should keep the message conversion when the caller passes interceptors', async () => {
      const passThrough = (options, nextCall) => nextCall(options);

      await platformPromiseClient.getPrivateDocumentEntries(
        request,
        {},
        { interceptors: [passThrough], deadline: 5 },
      );

      const [, , callOptions] = platformPromiseClient.client.getPrivateDocumentEntries
        .firstCall.args;
      expect(callOptions.deadline).to.equal(5);
      expect(callOptions.interceptors).to.have.lengthOf(2);
      expect(callOptions.interceptors[0]).to.equal(passThrough);
      expect(callOptions.interceptors[1]).to.be.a('function');
      expect(callOptions.interceptors[1]).to.not.equal(passThrough);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getPrivateDocumentEntries({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getOwnerTransactionsInBlock', () => {
    it('should get the transactions of an owner in a block', async () => {
      const result = await platformPromiseClient.getOwnerTransactionsInBlock(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getOwnerTransactionsInBlock)
        .to.be.calledOnceWith(request);
    });

    it('should keep the message conversion when the caller passes interceptors', async () => {
      const passThrough = (options, nextCall) => nextCall(options);

      await platformPromiseClient.getOwnerTransactionsInBlock(
        request,
        {},
        { interceptors: [passThrough], deadline: 5 },
      );

      const [, , callOptions] = platformPromiseClient.client.getOwnerTransactionsInBlock
        .firstCall.args;
      expect(callOptions.deadline).to.equal(5);
      expect(callOptions.interceptors).to.have.lengthOf(2);
      expect(callOptions.interceptors[0]).to.equal(passThrough);
      expect(callOptions.interceptors[1]).to.be.a('function');
      expect(callOptions.interceptors[1]).to.not.equal(passThrough);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getOwnerTransactionsInBlock({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getBlocks', () => {
    it('should get blocks', async () => {
      const result = await platformPromiseClient.getBlocks(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getBlocks)
        .to.be.calledOnceWith(request);
    });

    it('should keep the message conversion when the caller passes interceptors', async () => {
      const passThrough = (options, nextCall) => nextCall(options);

      await platformPromiseClient.getBlocks(
        request,
        {},
        { interceptors: [passThrough], deadline: 5 },
      );

      const [, , callOptions] = platformPromiseClient.client.getBlocks.firstCall.args;
      expect(callOptions.deadline).to.equal(5);
      expect(callOptions.interceptors).to.have.lengthOf(2);
      expect(callOptions.interceptors[0]).to.equal(passThrough);
      expect(callOptions.interceptors[1]).to.be.a('function');
      expect(callOptions.interceptors[1]).to.not.equal(passThrough);
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getBlocks({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#getRecentStateTransitionStatus', () => {
    it('should get the node\'s status of a state transition', async () => {
      const result = await platformPromiseClient.getRecentStateTransitionStatus(request);

      expect(result).to.equal(response);
      expect(platformPromiseClient.client.getRecentStateTransitionStatus)
        .to.be.calledOnceWith(request);
    });

    it('should keep the message conversion when the caller passes interceptors', async () => {
      const passThrough = (options, nextCall) => nextCall(options);

      await platformPromiseClient.getRecentStateTransitionStatus(
        request,
        {},
        { interceptors: [passThrough], deadline: 5 },
      );

      const [, , callOptions] = platformPromiseClient.client.getRecentStateTransitionStatus
        .firstCall.args;
      expect(callOptions.deadline).to.equal(5);
      expect(callOptions.interceptors).to.have.lengthOf(2);
      expect(callOptions.interceptors[0]).to.equal(passThrough);
      expect(callOptions.interceptors[1]).to.be.a('function');
    });

    it('should throw an error when metadata is not an object', async () => {
      try {
        platformPromiseClient.getRecentStateTransitionStatus({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });

  describe('#subscribeToEvents', () => {
    it('should return the stream of the service without waiting for it', () => {
      const stream = platformPromiseClient.subscribeToEvents(request);

      expect(stream).to.equal(response);
      expect(platformPromiseClient.client.subscribeToEvents)
        .to.be.calledOnceWith(request);
    });

    it('should keep the message conversion when the caller passes interceptors', () => {
      const passThrough = (options, nextCall) => nextCall(options);

      platformPromiseClient.subscribeToEvents(
        request,
        {},
        { interceptors: [passThrough], deadline: 5 },
      );

      const [, , callOptions] = platformPromiseClient.client.subscribeToEvents
        .firstCall.args;
      expect(callOptions.deadline).to.equal(5);
      expect(callOptions.interceptors).to.have.lengthOf(2);
      expect(callOptions.interceptors[0]).to.equal(passThrough);
      expect(callOptions.interceptors[1]).to.be.a('function');
    });

    it('should throw an error when metadata is not an object', () => {
      try {
        platformPromiseClient.subscribeToEvents({}, 'metadata');

        expect.fail('Error was not thrown');
      } catch (e) {
        expect(e.message).to.equal('metadata must be an object');
      }
    });
  });
});
