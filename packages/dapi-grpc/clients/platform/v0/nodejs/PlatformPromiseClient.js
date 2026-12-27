const grpc = require('@grpc/grpc-js');
const { promisify } = require('util');

const {
  convertObjectToMetadata,
  utils: {
    isObject,
  },
  client: {
    interceptors: {
      jsonToProtobufInterceptorFactory,
    },
    converters: {
      jsonToProtobufFactory,
      protobufToJsonFactory,
    },
  },
} = require('@dashevo/grpc-common');

const { URL } = require('url');
const {
  org: {
    dash: {
      platform: {
        dapi: {
          v0: {
            BroadcastStateTransitionRequest: PBJSBroadcastStateTransitionRequest,
            BroadcastStateTransitionResponse: PBJSBroadcastStateTransitionResponse,
            GetAssetLockOutpointInfoRequest: PBJSGetAssetLockOutpointInfoRequest,
            GetAssetLockOutpointInfoResponse: PBJSGetAssetLockOutpointInfoResponse,
            GetIdentityRequest: PBJSGetIdentityRequest,
            GetIdentityResponse: PBJSGetIdentityResponse,
            GetIdentitiesContractKeysRequest: PBJSGetIdentitiesContractKeysRequest,
            GetIdentitiesContractKeysResponse: PBJSGetIdentitiesContractKeysResponse,
            GetDataContractRequest: PBJSGetDataContractRequest,
            GetDataContractResponse: PBJSGetDataContractResponse,
            GetDataContractHistoryRequest: PBJSGetDataContractHistoryRequest,
            GetDataContractHistoryResponse: PBJSGetDataContractHistoryResponse,
            GetDocumentHistoryRequest: PBJSGetDocumentHistoryRequest,
            GetDocumentHistoryResponse: PBJSGetDocumentHistoryResponse,
            GetDocumentsRequest: PBJSGetDocumentsRequest,
            GetDocumentsResponse: PBJSGetDocumentsResponse,
            GetIdentityByPublicKeyHashRequest: PBJSGetIdentityByPublicKeyHashRequest,
            GetIdentityByPublicKeyHashResponse: PBJSGetIdentityByPublicKeyHashResponse,
            WaitForStateTransitionResultRequest: PBJSWaitForStateTransitionResultRequest,
            WaitForStateTransitionResultResponse: PBJSWaitForStateTransitionResultResponse,
            GetConsensusParamsRequest: PBJSGetConsensusParamsRequest,
            GetConsensusParamsResponse: PBJSGetConsensusParamsResponse,
            GetEpochsInfoRequest: PBJSGetEpochsInfoRequest,
            GetEpochsInfoResponse: PBJSGetEpochsInfoResponse,
            GetProtocolVersionUpgradeVoteStatusRequest:
              PBJSGetProtocolVersionUpgradeVoteStatusRequest,
            GetProtocolVersionUpgradeVoteStatusResponse:
              PBJSGetProtocolVersionUpgradeVoteStatusResponse,
            GetProtocolVersionUpgradeStateRequest: PBJSGetProtocolVersionUpgradeStateRequest,
            GetProtocolVersionUpgradeStateResponse: PBJSGetProtocolVersionUpgradeStateResponse,
            GetIdentityContractNonceRequest: PBJSGetIdentityContractNonceRequest,
            GetIdentityContractNonceResponse: PBJSGetIdentityContractNonceResponse,
            GetIdentityNonceRequest: PBJSGetIdentityNonceRequest,
            GetIdentityNonceResponse: PBJSGetIdentityNonceResponse,
            GetIdentityKeysRequest: PBJSGetIdentityKeysRequest,
            GetIdentityKeysResponse: PBJSGetIdentityKeysResponse,
            GetTotalCreditsInPlatformRequest: PBJSGetTotalCreditsInPlatformRequest,
            GetTotalCreditsInPlatformResponse: PBJSGetTotalCreditsInPlatformResponse,
            GetStatusRequest: PBJSGetStatusRequest,
            GetStatusResponse: PBJSGetStatusResponse,
            GetIdentityBalanceRequest: PBJSGetIdentityBalanceRequest,
            GetIdentityBalanceResponse: PBJSGetIdentityBalanceResponse,
            GetYesNoVotePollStateRequest: PBJSGetYesNoVotePollStateRequest,
            GetYesNoVotePollStateResponse: PBJSGetYesNoVotePollStateResponse,
            GetMasternodeYesNoVoteRequest: PBJSGetMasternodeYesNoVoteRequest,
            GetMasternodeYesNoVoteResponse: PBJSGetMasternodeYesNoVoteResponse,
            GetEmergencySwitchesRequest: PBJSGetEmergencySwitchesRequest,
            GetEmergencySwitchesResponse: PBJSGetEmergencySwitchesResponse,
            GetEmergencySwitchFlipsRequest: PBJSGetEmergencySwitchFlipsRequest,
            GetEmergencySwitchFlipsResponse: PBJSGetEmergencySwitchFlipsResponse,
            GetAddressesPublicKeysRequest: PBJSGetAddressesPublicKeysRequest,
            GetAddressesPublicKeysResponse: PBJSGetAddressesPublicKeysResponse,
            GetPrivateDocumentEntriesRequest: PBJSGetPrivateDocumentEntriesRequest,
            GetPrivateDocumentEntriesResponse: PBJSGetPrivateDocumentEntriesResponse,
            GetRecentStateTransitionStatusRequest: PBJSGetRecentStateTransitionStatusRequest,
            GetRecentStateTransitionStatusResponse: PBJSGetRecentStateTransitionStatusResponse,
            GetOwnerTransactionsInBlockRequest: PBJSGetOwnerTransactionsInBlockRequest,
            GetOwnerTransactionsInBlockResponse: PBJSGetOwnerTransactionsInBlockResponse,
            GetBlocksRequest: PBJSGetBlocksRequest,
            GetBlockSeedRequest: PBJSGetBlockSeedRequest,
            GetBlocksResponse: PBJSGetBlocksResponse,
            GetBlockSeedResponse: PBJSGetBlockSeedResponse,
            SubscribeToEventsRequest: PBJSSubscribeToEventsRequest,
            SubscribeToEventsResponse: PBJSSubscribeToEventsResponse,
          },
        },
      },
    },
  },
} = require('./platform_pbjs');

const {
  BroadcastStateTransitionResponse: ProtocBroadcastStateTransitionResponse,
  GetAssetLockOutpointInfoResponse: ProtocGetAssetLockOutpointInfoResponse,
  GetIdentityResponse: ProtocGetIdentityResponse,
  GetIdentitiesContractKeysResponse: ProtocGetIdentitiesContractKeysResponse,
  GetDataContractResponse: ProtocGetDataContractResponse,
  GetDataContractHistoryResponse: ProtocGetDataContractHistoryResponse,
  GetDocumentHistoryResponse: ProtocGetDocumentHistoryResponse,
  GetDocumentsResponse: ProtocGetDocumentsResponse,
  GetIdentityByPublicKeyHashResponse: ProtocGetIdentityByPublicKeyHashResponse,
  WaitForStateTransitionResultResponse: ProtocWaitForStateTransitionResultResponse,
  GetConsensusParamsResponse: ProtocGetConsensusParamsResponse,
  GetEpochsInfoResponse: ProtocGetEpochsInfoResponse,
  GetProtocolVersionUpgradeVoteStatusResponse: ProtocGetProtocolVersionUpgradeVoteStatusResponse,
  GetProtocolVersionUpgradeStateResponse: ProtocGetProtocolVersionUpgradeStateResponse,
  GetIdentityContractNonceResponse: ProtocGetIdentityContractNonceResponse,
  GetIdentityNonceResponse: ProtocGetIdentityNonceResponse,
  GetIdentityKeysResponse: ProtocGetIdentityKeysResponse,
  GetTotalCreditsInPlatformResponse: ProtocGetTotalCreditsInPlatformResponse,
  GetStatusResponse: ProtocGetStatusResponse,
  GetIdentityBalanceResponse: ProtocGetIdentityBalanceResponse,
  GetYesNoVotePollStateResponse: ProtocGetYesNoVotePollStateResponse,
  GetMasternodeYesNoVoteResponse: ProtocGetMasternodeYesNoVoteResponse,
  GetEmergencySwitchesResponse: ProtocGetEmergencySwitchesResponse,
  GetEmergencySwitchFlipsResponse: ProtocGetEmergencySwitchFlipsResponse,
  GetAddressesPublicKeysResponse: ProtocGetAddressesPublicKeysResponse,
  GetPrivateDocumentEntriesResponse: ProtocGetPrivateDocumentEntriesResponse,
  GetRecentStateTransitionStatusResponse: ProtocGetRecentStateTransitionStatusResponse,
  GetOwnerTransactionsInBlockResponse: ProtocGetOwnerTransactionsInBlockResponse,
  GetBlocksResponse: ProtocGetBlocksResponse,
  GetBlockSeedResponse: ProtocGetBlockSeedResponse,
  SubscribeToEventsResponse: ProtocSubscribeToEventsResponse,
} = require('./platform_protoc');

const getPlatformDefinition = require('../../../../lib/getPlatformDefinition');

const PlatformNodeJSClient = getPlatformDefinition(0);

class PlatformPromiseClient {
  /**
   * @param {string} hostname
   * @param {?Object} credentials
   * @param {?Object} options
   */
  constructor(hostname, credentials, options = {}) {
    if (credentials !== undefined) {
      throw new Error('"credentials" option is not supported yet');
    }

    const url = new URL(hostname);
    const { protocol, host: strippedHostname } = url;

    // See this issue https://github.com/nodejs/node/issues/3176
    // eslint-disable-next-line no-param-reassign
    credentials = protocol.replace(':', '') === 'https' ? grpc.credentials.createSsl() : grpc.credentials.createInsecure();

    this.client = new PlatformNodeJSClient(strippedHostname, credentials, options);

    this.client.broadcastStateTransition = promisify(
      this.client.broadcastStateTransition.bind(this.client),
    );

    this.client.getAssetLockOutpointInfo = promisify(
      this.client.getAssetLockOutpointInfo.bind(this.client),
    );

    this.client.getIdentity = promisify(
      this.client.getIdentity.bind(this.client),
    );

    this.client.getIdentitiesContractKeys = promisify(
      this.client.getIdentitiesContractKeys.bind(this.client),
    );

    this.client.getDataContract = promisify(
      this.client.getDataContract.bind(this.client),
    );

    this.client.getDataContractHistory = promisify(
      this.client.getDataContractHistory.bind(this.client),
    );

    this.client.getDocumentHistory = promisify(
      this.client.getDocumentHistory.bind(this.client),
    );

    this.client.getDocuments = promisify(
      this.client.getDocuments.bind(this.client),
    );

    this.client.getIdentityByPublicKeyHash = promisify(
      this.client.getIdentityByPublicKeyHash.bind(this.client),
    );

    this.client.waitForStateTransitionResult = promisify(
      this.client.waitForStateTransitionResult.bind(this.client),
    );

    this.client.getConsensusParams = promisify(
      this.client.getConsensusParams.bind(this.client),
    );

    this.client.getEpochsInfo = promisify(
      this.client.getEpochsInfo.bind(this.client),
    );

    this.client.getProtocolVersionUpgradeVoteStatus = promisify(
      this.client.getProtocolVersionUpgradeVoteStatus.bind(this.client),
    );

    this.client.getProtocolVersionUpgradeState = promisify(
      this.client.getProtocolVersionUpgradeState.bind(this.client),
    );

    this.client.getIdentityContractNonce = promisify(
      this.client.getIdentityContractNonce.bind(this.client),
    );

    this.client.getIdentityNonce = promisify(
      this.client.getIdentityNonce.bind(this.client),
    );

    this.client.getIdentityKeys = promisify(
      this.client.getIdentityKeys.bind(this.client),
    );

    this.client.getTotalCreditsInPlatform = promisify(
      this.client.getTotalCreditsInPlatform.bind(this.client),
    );

    this.client.getStatus = promisify(
      this.client.getStatus.bind(this.client),
    );

    this.client.getIdentityBalance = promisify(
      this.client.getIdentityBalance.bind(this.client),
    );

    this.client.getYesNoVotePollState = promisify(
      this.client.getYesNoVotePollState.bind(this.client),
    );

    this.client.getMasternodeYesNoVote = promisify(
      this.client.getMasternodeYesNoVote.bind(this.client),
    );

    this.client.getEmergencySwitches = promisify(
      this.client.getEmergencySwitches.bind(this.client),
    );

    this.client.getEmergencySwitchFlips = promisify(
      this.client.getEmergencySwitchFlips.bind(this.client),
    );

    this.client.getAddressesPublicKeys = promisify(
      this.client.getAddressesPublicKeys.bind(this.client),
    );

    this.client.getPrivateDocumentEntries = promisify(
      this.client.getPrivateDocumentEntries.bind(this.client),
    );

    this.client.getRecentStateTransitionStatus = promisify(
      this.client.getRecentStateTransitionStatus.bind(this.client),
    );

    this.client.getOwnerTransactionsInBlock = promisify(
      this.client.getOwnerTransactionsInBlock.bind(this.client),
    );

    this.client.getBlocks = promisify(
      this.client.getBlocks.bind(this.client),
    );

    this.client.getBlockSeed = promisify(
      this.client.getBlockSeed.bind(this.client),
    );

    this.protocolVersion = undefined;
  }

  /**
   * @param {!BroadcastStateTransitionRequest} broadcastStateTransitionRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!BroadcastStateTransitionResponse>}
   */
  broadcastStateTransition(broadcastStateTransitionRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.broadcastStateTransition(
      broadcastStateTransitionRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocBroadcastStateTransitionResponse,
              PBJSBroadcastStateTransitionResponse,
            ),
            protobufToJsonFactory(
              PBJSBroadcastStateTransitionRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetAssetLockOutpointInfoRequest} getAssetLockOutpointInfoRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetAssetLockOutpointInfoResponse>}
   */
  getAssetLockOutpointInfo(
    getAssetLockOutpointInfoRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // Preserve the conversion interceptor when callers add authentication, tracing, or
    // other interceptors of their own.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.getAssetLockOutpointInfo(
      getAssetLockOutpointInfoRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetAssetLockOutpointInfoResponse,
              PBJSGetAssetLockOutpointInfoResponse,
            ),
            protobufToJsonFactory(
              PBJSGetAssetLockOutpointInfoRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * @param {!GetIdentityRequest} getIdentityRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetIdentityResponse>}
   */
  getIdentity(getIdentityRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getIdentity(
      getIdentityRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetIdentityResponse,
              PBJSGetIdentityResponse,
            ),
            protobufToJsonFactory(
              PBJSGetIdentityRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetIdentitiesContractKeysRequest} getIdentitiesContractKeysRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!GetIdentitiesContractKeysResponse>}
   */
  getIdentitiesContractKeys(
    getIdentitiesContractKeysRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }
    return this.client.getIdentitiesContractKeys(
      getIdentitiesContractKeysRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetIdentitiesContractKeysResponse,
              PBJSGetIdentitiesContractKeysResponse,
            ),
            protobufToJsonFactory(
              PBJSGetIdentitiesContractKeysRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   *
   * @param {!GetDataContractRequest} getDataContractRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!GetDataContractResponse>}
   */
  getDataContract(getDataContractRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getDataContract(
      getDataContractRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetDataContractResponse,
              PBJSGetDataContractResponse,
            ),
            protobufToJsonFactory(
              PBJSGetDataContractRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   *
   * @param {!GetDataContractHistoryRequest} getDataContractHistoryRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!GetDataContractResponse>}
   */
  getDataContractHistory(getDataContractHistoryRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getDataContractHistory(
      getDataContractHistoryRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetDataContractHistoryResponse,
              PBJSGetDataContractHistoryResponse,
            ),
            protobufToJsonFactory(
              PBJSGetDataContractHistoryRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   *
   * @param {!GetDocumentHistoryRequest} getDocumentHistoryRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!GetDocumentHistoryResponse>}
   */
  getDocumentHistory(getDocumentHistoryRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getDocumentHistory(
      getDocumentHistoryRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetDocumentHistoryResponse,
              PBJSGetDocumentHistoryResponse,
            ),
            protobufToJsonFactory(
              PBJSGetDocumentHistoryRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   *
   * @param {!GetDocumentsRequest} getDocumentsRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!GetDocumentsResponse>}
   */
  getDocuments(getDocumentsRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getDocuments(
      getDocumentsRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetDocumentsResponse,
              PBJSGetDocumentsResponse,
            ),
            protobufToJsonFactory(
              PBJSGetDocumentsRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetIdentityByPublicKeyHashRequest} getIdentityByPublicKeyHashRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!GetIdentityByPublicKeyHashResponse>}
   */
  getIdentityByPublicKeyHash(
    getIdentityByPublicKeyHashRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getIdentityByPublicKeyHash(
      getIdentityByPublicKeyHashRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetIdentityByPublicKeyHashResponse,
              PBJSGetIdentityByPublicKeyHashResponse,
            ),
            protobufToJsonFactory(
              PBJSGetIdentityByPublicKeyHashRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!WaitForStateTransitionResultRequest} waitForStateTransitionResultRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!WaitForStateTransitionResultResponse>}
   */
  waitForStateTransitionResult(waitForStateTransitionResultRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.waitForStateTransitionResult(
      waitForStateTransitionResultRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocWaitForStateTransitionResultResponse,
              PBJSWaitForStateTransitionResultResponse,
            ),
            protobufToJsonFactory(
              PBJSWaitForStateTransitionResultRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetConsensusParamsRequest} getConsensusParamsRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @returns {Promise<!GetConsensusParamsResponse>}
   */
  getConsensusParams(getConsensusParamsRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getConsensusParams(
      getConsensusParamsRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetConsensusParamsResponse,
              PBJSGetConsensusParamsResponse,
            ),
            protobufToJsonFactory(
              PBJSGetConsensusParamsRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetEpochsInfoRequest} getEpochsInfoRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetEpochsInfoResponse>}
   */
  getEpochsInfo(getEpochsInfoRequest, metadata = {}, options = {}) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getEpochsInfo(
      getEpochsInfoRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetEpochsInfoResponse,
              PBJSGetEpochsInfoResponse,
            ),
            protobufToJsonFactory(
              PBJSGetEpochsInfoRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetProtocolVersionUpgradeVoteStatusRequest} getProtocolVersionUpgradeVoteStatusRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetProtocolVersionUpgradeVoteStatusResponse>}
   */
  getProtocolVersionUpgradeVoteStatus(
    getProtocolVersionUpgradeVoteStatusRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getProtocolVersionUpgradeVoteStatus(
      getProtocolVersionUpgradeVoteStatusRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetProtocolVersionUpgradeVoteStatusResponse,
              PBJSGetProtocolVersionUpgradeVoteStatusResponse,
            ),
            protobufToJsonFactory(
              PBJSGetProtocolVersionUpgradeVoteStatusRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetProtocolVersionUpgradeStateRequest} getProtocolVersionUpgradeStateRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetProtocolVersionUpgradeStateResponse>}
   */
  getProtocolVersionUpgradeState(
    getProtocolVersionUpgradeStateRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getProtocolVersionUpgradeState(
      getProtocolVersionUpgradeStateRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetProtocolVersionUpgradeStateResponse,
              PBJSGetProtocolVersionUpgradeStateResponse,
            ),
            protobufToJsonFactory(
              PBJSGetProtocolVersionUpgradeStateRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!PBJSGetIdentityContractNonceRequest} getIdentityContractNonceRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetIdentityContractNonceResponse>}
   */
  getIdentityContractNonce(
    getIdentityContractNonceRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getIdentityContractNonce(
      getIdentityContractNonceRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetIdentityContractNonceResponse,
              PBJSGetIdentityContractNonceResponse,
            ),
            protobufToJsonFactory(
              PBJSGetIdentityContractNonceRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  getIdentityNonce(
    getIdentityNonceRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getIdentityNonce(
      getIdentityNonceRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetIdentityNonceResponse,
              PBJSGetIdentityNonceResponse,
            ),
            protobufToJsonFactory(
              PBJSGetIdentityNonceRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  getIdentityKeys(
    getIdentityKeysRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getIdentityKeys(
      getIdentityKeysRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetIdentityKeysResponse,
              PBJSGetIdentityKeysResponse,
            ),
            protobufToJsonFactory(
              PBJSGetIdentityKeysRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  getTotalCreditsInPlatform(
    getTotalCreditsInPlatformRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getTotalCreditsInPlatform(
      getTotalCreditsInPlatformRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetTotalCreditsInPlatformResponse,
              PBJSGetTotalCreditsInPlatformResponse,
            ),
            protobufToJsonFactory(
              PBJSGetTotalCreditsInPlatformRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  getStatus(
    getStatusRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getStatus(
      getStatusRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetStatusResponse,
              PBJSGetStatusResponse,
            ),
            protobufToJsonFactory(
              PBJSGetStatusRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  getIdentityBalance(
    getIdentityBalanceRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getIdentityBalance(
      getIdentityBalanceRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetIdentityBalanceResponse,
              PBJSGetIdentityBalanceResponse,
            ),
            protobufToJsonFactory(
              PBJSGetIdentityBalanceRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetYesNoVotePollStateRequest} getYesNoVotePollStateRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetYesNoVotePollStateResponse>}
   */
  getYesNoVotePollState(
    getYesNoVotePollStateRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getYesNoVotePollState(
      getYesNoVotePollStateRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetYesNoVotePollStateResponse,
              PBJSGetYesNoVotePollStateResponse,
            ),
            protobufToJsonFactory(
              PBJSGetYesNoVotePollStateRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetMasternodeYesNoVoteRequest} getMasternodeYesNoVoteRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetMasternodeYesNoVoteResponse>}
   */
  getMasternodeYesNoVote(
    getMasternodeYesNoVoteRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getMasternodeYesNoVote(
      getMasternodeYesNoVoteRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetMasternodeYesNoVoteResponse,
              PBJSGetMasternodeYesNoVoteResponse,
            ),
            protobufToJsonFactory(
              PBJSGetMasternodeYesNoVoteRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetEmergencySwitchesRequest} getEmergencySwitchesRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetEmergencySwitchesResponse>}
   */
  getEmergencySwitches(
    getEmergencySwitchesRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getEmergencySwitches(
      getEmergencySwitchesRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetEmergencySwitchesResponse,
              PBJSGetEmergencySwitchesResponse,
            ),
            protobufToJsonFactory(
              PBJSGetEmergencySwitchesRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * @param {!GetEmergencySwitchFlipsRequest} getEmergencySwitchFlipsRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetEmergencySwitchFlipsResponse>}
   */
  getEmergencySwitchFlips(
    getEmergencySwitchFlipsRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    return this.client.getEmergencySwitchFlips(
      getEmergencySwitchFlipsRequest,
      convertObjectToMetadata(metadata),
      {
        interceptors: [
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetEmergencySwitchFlipsResponse,
              PBJSGetEmergencySwitchFlipsResponse,
            ),
            protobufToJsonFactory(
              PBJSGetEmergencySwitchFlipsRequest,
            ),
          ),
        ],
        ...options,
      },
    );
  }

  /**
   * The public keys platform addresses have stored (protocol version 16)
   *
   * @param {!GetAddressesPublicKeysRequest} getAddressesPublicKeysRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetAddressesPublicKeysResponse>}
   */
  getAddressesPublicKeys(
    getAddressesPublicKeysRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // A caller's interceptors run outside the conversion between protobuf messages and the
    // plain objects the service sends, so they see the messages and the conversion still runs.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.getAddressesPublicKeys(
      getAddressesPublicKeysRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetAddressesPublicKeysResponse,
              PBJSGetAddressesPublicKeysResponse,
            ),
            protobufToJsonFactory(
              PBJSGetAddressesPublicKeysRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * @param {!GetPrivateDocumentEntriesRequest} getPrivateDocumentEntriesRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetPrivateDocumentEntriesResponse>}
   */
  getPrivateDocumentEntries(
    getPrivateDocumentEntriesRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // A caller's interceptors run outside the conversion between protobuf messages and the
    // plain objects the service sends, so they see the messages and the conversion still runs.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.getPrivateDocumentEntries(
      getPrivateDocumentEntriesRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetPrivateDocumentEntriesResponse,
              PBJSGetPrivateDocumentEntriesResponse,
            ),
            protobufToJsonFactory(
              PBJSGetPrivateDocumentEntriesRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * What the answering node knows of a state transition, by hash, without waiting: committed,
   * pending in its mempool, or unknown. Unproved and per node: use it to decide whether waiting
   * longer makes sense, never to decide that a transition cannot execute.
   *
   * @param {!GetRecentStateTransitionStatusRequest} getRecentStateTransitionStatusRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetRecentStateTransitionStatusResponse>}
   */
  getRecentStateTransitionStatus(
    getRecentStateTransitionStatusRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // A caller's interceptors run outside the conversion between protobuf messages and the
    // plain objects the service sends, so they see the messages and the conversion still runs.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.getRecentStateTransitionStatus(
      getRecentStateTransitionStatusRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetRecentStateTransitionStatusResponse,
              PBJSGetRecentStateTransitionStatusResponse,
            ),
            protobufToJsonFactory(
              PBJSGetRecentStateTransitionStatusRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * @param {!GetOwnerTransactionsInBlockRequest} getOwnerTransactionsInBlockRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetOwnerTransactionsInBlockResponse>}
   */
  getOwnerTransactionsInBlock(
    getOwnerTransactionsInBlockRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // A caller's interceptors run outside the conversion between protobuf messages and the
    // plain objects the service sends, so they see the messages and the conversion still runs.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.getOwnerTransactionsInBlock(
      getOwnerTransactionsInBlockRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetOwnerTransactionsInBlockResponse,
              PBJSGetOwnerTransactionsInBlockResponse,
            ),
            protobufToJsonFactory(
              PBJSGetOwnerTransactionsInBlockRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * @param {!GetBlocksRequest} getBlocksRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetBlocksResponse>}
   */
  getBlocks(
    getBlocksRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // A caller's interceptors run outside the conversion between protobuf messages and the
    // plain objects the service sends, so they see the messages and the conversion still runs.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.getBlocks(
      getBlocksRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetBlocksResponse,
              PBJSGetBlocksResponse,
            ),
            protobufToJsonFactory(
              PBJSGetBlocksRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * @param {!GetBlockSeedRequest} getBlockSeedRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {Promise<!GetBlockSeedResponse>}
   */
  getBlockSeed(
    getBlockSeedRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // A caller's interceptors run outside the conversion between protobuf messages and the
    // plain objects the service sends, so they see the messages and the conversion still runs.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.getBlockSeed(
      getBlockSeedRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocGetBlockSeedResponse,
              PBJSGetBlockSeedResponse,
            ),
            protobufToJsonFactory(
              PBJSGetBlockSeedRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * Committed state transitions matching the request's filters, block by block, with
   * checkpoints to resume from. The node asserts what it sends and does not prove it.
   *
   * @param {!SubscribeToEventsRequest} subscribeToEventsRequest
   * @param {?Object<string, string>} metadata
   * @param {CallOptions} [options={}]
   * @return {!grpc.web.ClientReadableStream<!SubscribeToEventsResponse>|undefined}
   */
  subscribeToEvents(
    subscribeToEventsRequest,
    metadata = {},
    options = {},
  ) {
    if (!isObject(metadata)) {
      throw new Error('metadata must be an object');
    }

    // A caller's interceptors run outside the conversion between protobuf messages and the
    // plain objects the service sends, so they see the messages and the conversion still runs.
    const { interceptors: callerInterceptors = [], ...callOptions } = options;

    return this.client.subscribeToEvents(
      subscribeToEventsRequest,
      convertObjectToMetadata(metadata),
      {
        ...callOptions,
        interceptors: [
          ...callerInterceptors,
          jsonToProtobufInterceptorFactory(
            jsonToProtobufFactory(
              ProtocSubscribeToEventsResponse,
              PBJSSubscribeToEventsResponse,
            ),
            protobufToJsonFactory(
              PBJSSubscribeToEventsRequest,
            ),
          ),
        ],
      },
    );
  }

  /**
   * @param {string} protocolVersion
   */
  setProtocolVersion(protocolVersion) {
    this.setProtocolVersion = protocolVersion;
  }
}

module.exports = PlatformPromiseClient;
