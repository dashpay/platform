const rewireStream = require('../../../../lib/utils/rewireStream');

const { PlatformClient } = require('./platform_pb_service');

// Inline promisify shim — avoids requiring Node's `util` module so this file
// can be bundled for browsers without a polyfill. If the codegen template
// is regenerated, restore this shim.
function promisify(fn) {
  return (...args) => new Promise((resolve, reject) => {
    fn(...args, (err, result) => (err ? reject(err) : resolve(result)));
  });
}

class PlatformPromiseClient {
  /**
   * @param {string} hostname
   * @param {?Object} credentials
   * @param {?Object} options
   */
  constructor(hostname, credentials, options = {}) {
    this.client = new PlatformClient(hostname, options);

    this.protocolVersion = undefined;
  }

  /**
   * @param {!BroadcastStateTransitionRequest} broadcastStateTransitionRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!BroadcastStateTransitionResponse>}
   */
  broadcastStateTransition(broadcastStateTransitionRequest, metadata = {}) {
    return promisify(
      this.client.broadcastStateTransition.bind(this.client),
    )(
      broadcastStateTransitionRequest,
      metadata,
    );
  }

  /**
   * @param {!GetAssetLockOutpointInfoRequest} getAssetLockOutpointInfoRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetAssetLockOutpointInfoResponse>}
   */
  getAssetLockOutpointInfo(getAssetLockOutpointInfoRequest, metadata = {}) {
    return promisify(
      this.client.getAssetLockOutpointInfo.bind(this.client),
    )(
      getAssetLockOutpointInfoRequest,
      metadata,
    );
  }

  /**
   * @param {!GetIdentityRequest} getIdentityRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetIdentityResponse>}
   */
  getIdentity(getIdentityRequest, metadata = {}) {
    return promisify(
      this.client.getIdentity.bind(this.client),
    )(
      getIdentityRequest,
      metadata,
    );
  }

  /**
   * @param {!GetIdentitiesContractKeysRequest} getIdentitiesContractKeysRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetIdentitiesContractKeysResponse>}
   */
  getIdentitiesContractKeys(getIdentitiesContractKeysRequest, metadata = {}) {
    return promisify(
      this.client.getIdentitiesContractKeys.bind(this.client),
    )(
      getIdentitiesContractKeysRequest,
      metadata,
    );
  }

  /**
   *
   * @param {!GetDataContractRequest} getDataContractRequest
   * @param {?Object<string, string>} metadata
   * @returns {Promise<!GetDataContractResponse>}
   */
  getDataContract(getDataContractRequest, metadata = {}) {
    return promisify(
      this.client.getDataContract.bind(this.client),
    )(
      getDataContractRequest,
      metadata,
    );
  }

  /**
   *
   * @param {!GetDataContractHistoryRequest} getDataContractHistoryRequest
   * @param {?Object<string, string>} metadata
   * @returns {Promise<!GetDataContractResponse>}
   */
  getDataContractHistory(getDataContractHistoryRequest, metadata = {}) {
    return promisify(
        this.client.getDataContractHistory.bind(this.client),
    )(
        getDataContractHistoryRequest,
        metadata,
    );
  }

  /**
   *
   * @param {!GetDocumentHistoryRequest} getDocumentHistoryRequest
   * @param {?Object<string, string>} metadata
   * @returns {Promise<!GetDocumentHistoryResponse>}
   */
  getDocumentHistory(getDocumentHistoryRequest, metadata = {}) {
    return promisify(
      this.client.getDocumentHistory.bind(this.client),
    )(
      getDocumentHistoryRequest,
      metadata,
    );
  }

  /**
   *
   * @param {!GetDocumentsRequest} getDocumentsRequest
   * @param {?Object<string, string>} metadata
   * @returns {Promise<!GetDocumentsResponse>}
   */
  getDocuments(getDocumentsRequest, metadata = {}) {
    return promisify(
      this.client.getDocuments.bind(this.client),
    )(
      getDocumentsRequest,
      metadata,
    );
  }

  /**
   * @param {!GetIdentityByPublicKeyHash} getIdentityByPublicKeyHashRequest
   * @param {?Object<string, string>} metadata
   * @returns {Promise<!GetIdentityByPublicKeyHashResponse>}
   */
  getIdentityByPublicKeyHash(
    getIdentityByPublicKeyHashRequest, metadata = {}
  ) {
    return promisify(
      this.client.getIdentityByPublicKeyHash.bind(this.client),
    )(
      getIdentityByPublicKeyHashRequest,
      metadata,
    );
  }

  /**
   * @param {!WaitForStateTransitionResultRequest} waitForStateTransitionResultRequest
   * @param {?Object<string, string>} metadata
   * @returns {Promise<!WaitForStateTransitionResultResponse>}
   */
  waitForStateTransitionResult(
    waitForStateTransitionResultRequest, metadata = {}
  ) {
    return promisify(
      this.client.waitForStateTransitionResult.bind(this.client),
    )(
      waitForStateTransitionResultRequest,
      metadata,
    );
  }

  /**
   * @param {!GetConsensusParamsRequest} getConsensusParamsRequest
   * @param {?Object<string, string>} metadata
   * @returns {Promise<!GetConsensusParamsResponse>}
   */
  getConsensusParams(
    getConsensusParamsRequest, metadata = {}
  ) {
    return promisify(
      this.client.getConsensusParams.bind(this.client),
    )(
      getConsensusParamsRequest,
      metadata,
    );
  }

  /**
   * @param {!GetEpochsInfoRequest} getEpochsInfoRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetEpochsInfoResponse>}
   */
  getEpochsInfo(getEpochsInfoRequest, metadata = {}) {
    return promisify(
      this.client.getEpochsInfo.bind(this.client),
    )(
      getEpochsInfoRequest,
      metadata,
    );
  }

  /**
   * @param {!GetProtocolVersionUpgradeVoteStatusRequest} getProtocolVersionUpgradeVoteStatusRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetProtocolVersionUpgradeVoteStatusResponse>}
   */
  getProtocolVersionUpgradeVoteStatus(getProtocolVersionUpgradeVoteStatusRequest, metadata = {}) {
    return promisify(
      this.client.getProtocolVersionUpgradeVoteStatus.bind(this.client),
    )(
      getProtocolVersionUpgradeVoteStatusRequest,
      metadata,
    );
  }

  /**
   * @param {!GetProtocolVersionUpgradeStateRequest} getProtocolVersionUpgradeStateRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetProtocolVersionUpgradeStateResponse>}
   */
  getProtocolVersionUpgradeState(getProtocolVersionUpgradeStateRequest, metadata = {}) {
    return promisify(
      this.client.getProtocolVersionUpgradeState.bind(this.client),
    )(
      getProtocolVersionUpgradeStateRequest,
      metadata,
    );
  }

  /**
   * @param {!GetIdentityContractNonceRequest} getIdentityContractNonceRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetIdentityContractNonceResponse>}
   */
  getIdentityContractNonce(getIdentityContractNonceRequest, metadata = {}) {
    return promisify(
      this.client.getIdentityContractNonce.bind(this.client),
    )(
      getIdentityContractNonceRequest,
      metadata,
    );
  }

  /**
   * @param {!GetIdentityNonceRequest} getIdentityNonceRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetIdentityNonceResponse>}
   */
  getIdentityNonce(getIdentityNonceRequest, metadata = {}) {
    return promisify(
      this.client.getIdentityNonce.bind(this.client),
    )(
      getIdentityNonceRequest,
      metadata,
    );
  }

  /**
   * @param {!GetIdentityKeysRequest} getIdentityKeysRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetIdentityKeysResponse>}
   */
  getIdentityKeys(getIdentityKeysRequest, metadata = {}) {
    return promisify(
      this.client.getIdentityKeys.bind(this.client),
    )(
      getIdentityKeysRequest,
      metadata,
    );
  }

  /**
   * @param {!GetStatusRequest} getStatusRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetIdentityKeysResponse>}
   */
  getStatus(getStatusRequest, metadata = {}) {
    return promisify(
      this.client.getStatus.bind(this.client),
    )(
      getStatusRequest,
      metadata,
    );
  }

  /**
   * @param {!GetYesNoVotePollStateRequest} getYesNoVotePollStateRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetYesNoVotePollStateResponse>}
   */
  getYesNoVotePollState(getYesNoVotePollStateRequest, metadata = {}) {
    return promisify(
      this.client.getYesNoVotePollState.bind(this.client),
    )(
      getYesNoVotePollStateRequest,
      metadata,
    );
  }

  /**
   * @param {!GetMasternodeYesNoVoteRequest} getMasternodeYesNoVoteRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetMasternodeYesNoVoteResponse>}
   */
  getMasternodeYesNoVote(getMasternodeYesNoVoteRequest, metadata = {}) {
    return promisify(
      this.client.getMasternodeYesNoVote.bind(this.client),
    )(
      getMasternodeYesNoVoteRequest,
      metadata,
    );
  }

  /**
   * @param {!GetEmergencySwitchesRequest} getEmergencySwitchesRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetEmergencySwitchesResponse>}
   */
  getEmergencySwitches(getEmergencySwitchesRequest, metadata = {}) {
    return promisify(
      this.client.getEmergencySwitches.bind(this.client),
    )(
      getEmergencySwitchesRequest,
      metadata,
    );
  }

  /**
   * @param {!GetEmergencySwitchFlipsRequest} getEmergencySwitchFlipsRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetEmergencySwitchFlipsResponse>}
   */
  getEmergencySwitchFlips(getEmergencySwitchFlipsRequest, metadata = {}) {
    return promisify(
      this.client.getEmergencySwitchFlips.bind(this.client),
    )(
      getEmergencySwitchFlipsRequest,
      metadata,
    );
  }

  /**
   * What is stored about contracts with code (protocol version 17)
   *
   * @param {!GetContractExecutionRequest} getContractExecutionRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetContractExecutionResponse>}
   */
  getContractExecution(getContractExecutionRequest, metadata = {}) {
    return promisify(
      this.client.getContractExecution.bind(this.client),
    )(
      getContractExecutionRequest,
      metadata,
    );
  }

  /**
   * The public keys platform addresses have stored (protocol version 16)
   *
   * @param {!GetAddressesPublicKeysRequest} getAddressesPublicKeysRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetAddressesPublicKeysResponse>}
   */
  getAddressesPublicKeys(getAddressesPublicKeysRequest, metadata = {}) {
    return promisify(
      this.client.getAddressesPublicKeys.bind(this.client),
    )(
      getAddressesPublicKeysRequest,
      metadata,
    );
  }

  /**
   * @param {!GetPrivateDocumentEntriesRequest} getPrivateDocumentEntriesRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetPrivateDocumentEntriesResponse>}
   */
  getPrivateDocumentEntries(getPrivateDocumentEntriesRequest, metadata = {}) {
    return promisify(
      this.client.getPrivateDocumentEntries.bind(this.client),
    )(
      getPrivateDocumentEntriesRequest,
      metadata,
    );
  }

  /**
   * @param {!GetOwnerTransactionsInBlockRequest} getOwnerTransactionsInBlockRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetOwnerTransactionsInBlockResponse>}
   */
  getOwnerTransactionsInBlock(getOwnerTransactionsInBlockRequest, metadata = {}) {
    return promisify(
      this.client.getOwnerTransactionsInBlock.bind(this.client),
    )(
      getOwnerTransactionsInBlockRequest,
      metadata,
    );
  }

  /**
   * @param {!GetBlocksRequest} getBlocksRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetBlocksResponse>}
   */
  getBlocks(getBlocksRequest, metadata = {}) {
    return promisify(
      this.client.getBlocks.bind(this.client),
    )(
      getBlocksRequest,
      metadata,
    );
  }

  /**
   * What the answering node knows of a state transition, by hash, without waiting: committed,
   * pending in its mempool, or unknown. Unproved and per node: use it to decide whether waiting
   * longer makes sense, never to decide that a transition cannot execute.
   *
   * @param {!GetRecentStateTransitionStatusRequest} getRecentStateTransitionStatusRequest
   * @param {?Object<string, string>} metadata
   * @return {Promise<!GetRecentStateTransitionStatusResponse>}
   */
  getRecentStateTransitionStatus(getRecentStateTransitionStatusRequest, metadata = {}) {
    return promisify(
      this.client.getRecentStateTransitionStatus.bind(this.client),
    )(
      getRecentStateTransitionStatusRequest,
      metadata,
    );
  }

  /**
   * Committed state transitions matching the request's filters, block by block, with
   * checkpoints to resume from. The node asserts what it sends and does not prove it.
   *
   * @param {!SubscribeToEventsRequest} subscribeToEventsRequest
   * @param {?Object<string, string>} metadata
   * @return {!grpc.web.ClientReadableStream<!SubscribeToEventsResponse>|undefined}
   */
  subscribeToEvents(subscribeToEventsRequest, metadata = {}) {
    const stream = this.client.subscribeToEvents(
      subscribeToEventsRequest,
      metadata,
    );

    rewireStream(stream);

    return stream;
  }

  /**
   * @param {string} protocolVersion
   */
  setProtocolVersion(protocolVersion) {
    this.setProtocolVersion = protocolVersion;
  }
}

module.exports = PlatformPromiseClient;
