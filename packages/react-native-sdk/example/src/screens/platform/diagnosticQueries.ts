/**
 * The reads "Run all queries" makes, over every area's query screens, with
 * the testnet inputs the reference apps run them with (`TestData` in
 * `DiagnosticsView.swift`, `QUERY_REGISTRY` in KotlinExampleApp).
 *
 * It holds the queries of either app's list that the package has, and the
 * ones that need no input of their own (the address tree reads, the
 * contested names). As in both apps, left out are the queries of a feature
 * a network may not have activated yet (proposals, emergency switches) and
 * those with no known testnet input (a block, an address, a transition). A
 * query one SDK lacks runs only on the platform whose SDK has it.
 *
 * Each `name` is the package's call. Ids are passed in the form each call
 * takes: most queries Base58, the token and group ones hex.
 */
import { Platform } from 'react-native';
import {
  calculateTokenId,
  contestedResourceIdentityVotes,
  contestedResources,
  contestedResourceVoteState,
  contestedResourceVotersForIdentity,
  countDocuments,
  dpnsCheckAvailability,
  dpnsGetAllContestedUsernames,
  dpnsGetUsernames,
  dpnsResolve,
  dpnsSearch,
  fetchDataContract,
  fetchDataContractHistory,
  fetchDataContracts,
  fetchDataContractsByRange,
  fetchDataContractWithSerialization,
  fetchDocument,
  fetchIdentity,
  getAddressTrunkState,
  getCompactedAddressBalanceChanges,
  getCurrentEpoch,
  getCurrentQuorumsInfo,
  getEpochsInfo,
  getEvonodesProposedEpochBlocksByIds,
  getEvonodesProposedEpochBlocksByRange,
  getFinalizedEpochInfos,
  getGroupActions,
  getGroupActionSigners,
  getGroupInfo,
  getGroupInfos,
  getIdentitiesBalances,
  getIdentitiesByNonUniquePublicKeyHash,
  getIdentitiesContractKeys,
  getIdentitiesTokenBalances,
  getIdentitiesTokenInfos,
  getIdentityBalance,
  getIdentityBalanceAndRevision,
  getIdentityByPublicKeyHash,
  getIdentityContractNonce,
  getIdentityKeys,
  getIdentityNonce,
  getIdentityTokenBalances,
  getIdentityTokenInfos,
  getPrefundedSpecializedBalance,
  getProtocolVersionUpgradeState,
  getProtocolVersionUpgradeVoteStatus,
  getRecentAddressBalanceChanges,
  getSdkStatus,
  getStatus,
  getTokenContractInfo,
  getTokenDirectPurchasePrices,
  getTokenPerpetualDistributionLastClaim,
  getTokenPreProgrammedDistributions,
  getTokenStatuses,
  getTokenTotalSupply,
  getTotalCreditsInPlatform,
  groveDbPathElements,
  hasShielded,
  protocolVersionInfo,
  queryDocuments,
  sdkVersion,
  votePollsByEndDate,
} from '@dashevo/react-native-sdk';
import { DPNS_POLL } from '../voting/support';

/** The testnet inputs of `DiagnosticsView.swift`'s `TestData`; `…Hex` is the same id in hex. */
export const TEST_DATA = {
  identityId: '5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk',
  identityIdHex:
    '3ea88cc9622ec22d94db9e2e7a823be13c263d0328146ba80afec33b34ba81af',
  identityId2: '4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF',
  identityId2Hex:
    '3012c19b98ec0033addb36cd64b7f510670f2a351a4304b5f6994144286efdac',
  dpnsContractId: DPNS_POLL.dataContractId,
  dpnsContractIdHex:
    'e668c659af66aee1e72c186dde7b5b7e0a1d712a09c40d5721f622bf53c53155',
  contractWithHistory: 'HLY575cNazmc5824FxqaEMEBuzFeE4a98GDRNKbyJqCM',
  publicKeyHash: 'b7e904ce25ed97594e72f7af0e66f298031c1754',
  nonUniquePublicKeyHash: '518038dc858461bcee90478fd994bba8057b7531',
  documentType: 'domain',
  documentId: '7NYmEKQsYtniQRUmxwdPGeVcirMoPh5ZPyAKz8BWFy3r',
  /**
   * The Document History system contract, on every network from protocol
   * version 13. A count needs a document type that is countable, which
   * DPNS's `domain` is not: the SDK refuses a count it could not verify.
   */
  countableContractId: '6voHRaoiPcfmMhbqCA9dixH98xcgPQ9UEcuaXjpVu3LD',
  countableDocumentType: 'transfer',
  username: 'therealslimshaddy5',
  tokenId: 'Hqyu8WcRwXCTwbNxdga4CN5gsVEGc67wng4TFzceyLUv',
  tokenIdHex:
    'fa47348fb5205c359fdbdaf3f30dfb1f815f32f6283fd5008294ec3e7c3d942f',
  groupContractIdHex:
    '2eb8eb34f195849dd14b81801f1cfcf31cfff2a1a5a3996b42123cc188b6c015',
  groupActionIdHex:
    '520e32d0586b6a53622da1acd4e8552c4dd91d429e59f372d5f5927d89cfce9c',
  /** A DPNS label as Platform indexes it: "alice" is "a11ce". */
  contestedLabel: 'a11ce',
  evonodeId: '78adfbe419a528bb0f17e9a31b4ecc4f6b73ad1c97cdcef90f96bb6f0c432c87',
  rangeStartAfter:
    '85F15A31D3838293A9C1D72A1A0FA21E66110CE20878BD4C1024C4AE1D5BE824',
  prefundedSpecializedBalanceId: 'AzaU7zqCT7X1kxh8yWxkT9PxAgNqWDu4Gz13emwcRyAT',
  /** DataContractDocuments in GroveDB, the path SwiftExampleApp presets. */
  groveDbPath: ['40'],
} as const;

export interface DiagnosticQuery {
  name: string;
  category:
    | 'Environment'
    | 'Identity'
    | 'Data contract'
    | 'Documents'
    | 'DPNS'
    | 'Voting'
    | 'Protocol'
    | 'Epoch'
    | 'Token'
    | 'Group'
    | 'Address'
    | 'System';
  run: (managerId: string) => Promise<unknown>;
}

const LIMIT = 5;

const CONTEST = {
  dataContractId: DPNS_POLL.dataContractId,
  documentTypeName: DPNS_POLL.documentTypeName,
  indexName: DPNS_POLL.indexName,
};
const CONTEST_POLL = {
  ...CONTEST,
  indexValues: [DPNS_POLL.parentDomain, TEST_DATA.contestedLabel],
};

/** Every query to run on this platform, by category, in the reference apps' order. */
export function diagnosticQueries(): DiagnosticQuery[] {
  const ios = Platform.OS === 'ios';
  const {
    identityId,
    identityIdHex,
    identityId2,
    identityId2Hex,
    dpnsContractId,
    documentType,
    tokenIdHex,
    groupContractIdHex,
  } = TEST_DATA;
  return [
    ...(ios
      ? ([
          { name: 'getSdkStatus', category: 'Environment', run: getSdkStatus },
          {
            name: 'protocolVersionInfo',
            category: 'Environment',
            run: protocolVersionInfo,
          },
        ] as const)
      : ([
          {
            name: 'sdkVersion',
            category: 'Environment',
            run: () => sdkVersion(),
          },
          {
            name: 'hasShielded',
            category: 'Environment',
            run: () => hasShielded(),
          },
        ] as const)),

    {
      name: 'fetchIdentity',
      category: 'Identity',
      run: m => fetchIdentity(m, identityId),
    },
    {
      name: 'getIdentityKeys',
      category: 'Identity',
      run: m => getIdentityKeys(m, identityId),
    },
    {
      name: 'getIdentitiesContractKeys',
      category: 'Identity',
      run: m =>
        getIdentitiesContractKeys(m, {
          identityIds: [identityId, identityId2],
          contractId: dpnsContractId,
          documentType,
          purposes: [0, 1, 2, 3],
        }),
    },
    {
      name: 'getIdentityNonce',
      category: 'Identity',
      run: m => getIdentityNonce(m, identityId),
    },
    {
      name: 'getIdentityContractNonce',
      category: 'Identity',
      run: m => getIdentityContractNonce(m, identityId, dpnsContractId),
    },
    {
      name: 'getIdentityBalance',
      category: 'Identity',
      run: m => getIdentityBalance(m, identityId),
    },
    {
      name: 'getIdentitiesBalances',
      category: 'Identity',
      run: m => getIdentitiesBalances(m, [identityIdHex, identityId2Hex]),
    },
    {
      name: 'getIdentityBalanceAndRevision',
      category: 'Identity',
      run: m => getIdentityBalanceAndRevision(m, identityId),
    },
    {
      name: 'getIdentityByPublicKeyHash',
      category: 'Identity',
      run: m => getIdentityByPublicKeyHash(m, TEST_DATA.publicKeyHash),
    },
    {
      name: 'getIdentitiesByNonUniquePublicKeyHash',
      category: 'Identity',
      run: m =>
        getIdentitiesByNonUniquePublicKeyHash(
          m,
          TEST_DATA.nonUniquePublicKeyHash,
          null,
        ),
    },

    {
      name: 'fetchDataContract',
      category: 'Data contract',
      run: m => fetchDataContract(m, dpnsContractId),
    },
    {
      name: 'fetchDataContractWithSerialization',
      category: 'Data contract',
      run: m => fetchDataContractWithSerialization(m, dpnsContractId),
    },
    {
      name: 'fetchDataContractHistory',
      category: 'Data contract',
      run: m =>
        fetchDataContractHistory(m, TEST_DATA.contractWithHistory, {
          limit: 10,
        }),
    },
    {
      name: 'fetchDataContracts',
      category: 'Data contract',
      run: m => fetchDataContracts(m, [dpnsContractId]),
    },
    {
      name: 'fetchDataContractsByRange',
      category: 'Data contract',
      run: m => fetchDataContractsByRange(m, { limit: LIMIT }),
    },

    {
      name: 'queryDocuments',
      category: 'Documents',
      run: m =>
        queryDocuments(m, {
          contractId: dpnsContractId,
          documentType,
          limit: LIMIT,
        }),
    },
    {
      name: 'fetchDocument',
      category: 'Documents',
      run: m =>
        fetchDocument(m, dpnsContractId, documentType, TEST_DATA.documentId),
    },
    {
      name: 'countDocuments',
      category: 'Documents',
      run: m =>
        countDocuments(m, {
          contractId: TEST_DATA.countableContractId,
          documentType: TEST_DATA.countableDocumentType,
        }),
    },

    {
      name: 'dpnsGetUsernames',
      category: 'DPNS',
      run: m => dpnsGetUsernames(m, identityId, LIMIT),
    },
    {
      name: 'dpnsCheckAvailability',
      category: 'DPNS',
      run: m => dpnsCheckAvailability(m, TEST_DATA.username),
    },
    {
      name: 'dpnsResolve',
      category: 'DPNS',
      run: m => dpnsResolve(m, TEST_DATA.username),
    },
    {
      name: 'dpnsSearch',
      category: 'DPNS',
      run: m => dpnsSearch(m, 'dash', LIMIT),
    },
    {
      name: 'dpnsGetAllContestedUsernames',
      category: 'DPNS',
      run: m => dpnsGetAllContestedUsernames(m, LIMIT),
    },

    {
      name: 'contestedResources',
      category: 'Voting',
      run: m =>
        contestedResources(m, {
          ...CONTEST,
          startIndexValues: [DPNS_POLL.parentDomain],
          limit: LIMIT,
          orderAscending: true,
        }),
    },
    {
      name: 'contestedResourceVoteState',
      category: 'Voting',
      run: m =>
        contestedResourceVoteState(m, {
          ...CONTEST_POLL,
          resultType: 'documents_and_vote_tally',
          allowIncludeLockedAndAbstainingVoteTally: false,
          count: LIMIT,
        }),
    },
    {
      name: 'contestedResourceVotersForIdentity',
      category: 'Voting',
      run: m =>
        contestedResourceVotersForIdentity(m, {
          ...CONTEST_POLL,
          contestantId: identityId,
          count: LIMIT,
          orderAscending: true,
        }),
    },
    {
      name: 'contestedResourceIdentityVotes',
      category: 'Voting',
      run: m =>
        contestedResourceIdentityVotes(m, {
          identityId,
          limit: LIMIT,
          orderAscending: true,
        }),
    },
    {
      name: 'votePollsByEndDate',
      category: 'Voting',
      run: m => votePollsByEndDate(m, { limit: LIMIT, orderAscending: true }),
    },

    {
      name: 'getProtocolVersionUpgradeState',
      category: 'Protocol',
      run: getProtocolVersionUpgradeState,
    },
    {
      name: 'getProtocolVersionUpgradeVoteStatus',
      category: 'Protocol',
      run: m => getProtocolVersionUpgradeVoteStatus(m, null, LIMIT),
    },

    {
      name: 'getEpochsInfo',
      category: 'Epoch',
      run: m => getEpochsInfo(m, { count: 1, ascending: true }),
    },
    { name: 'getCurrentEpoch', category: 'Epoch', run: getCurrentEpoch },
    ...(ios
      ? ([
          {
            name: 'getFinalizedEpochInfos',
            category: 'Epoch',
            run: (m: string) =>
              getFinalizedEpochInfos(m, { count: 1, ascending: true }),
          },
        ] as const)
      : []),
    {
      name: 'getEvonodesProposedEpochBlocksByIds',
      category: 'Epoch',
      run: m =>
        getEvonodesProposedEpochBlocksByIds(m, 5, [TEST_DATA.evonodeId]),
    },
    {
      name: 'getEvonodesProposedEpochBlocksByRange',
      category: 'Epoch',
      run: m =>
        getEvonodesProposedEpochBlocksByRange(m, {
          epoch: 100,
          limit: LIMIT,
          startAfter: TEST_DATA.rangeStartAfter,
          ...(ios ? { orderAscending: true } : {}),
        }),
    },

    {
      name: 'calculateTokenId',
      category: 'Token',
      run: m => calculateTokenId(m, TEST_DATA.dpnsContractIdHex, 0),
    },
    {
      name: 'getIdentityTokenBalances',
      category: 'Token',
      run: m => getIdentityTokenBalances(m, identityIdHex, [tokenIdHex]),
    },
    {
      name: 'getIdentitiesTokenBalances',
      category: 'Token',
      run: m => getIdentitiesTokenBalances(m, [identityIdHex], tokenIdHex),
    },
    {
      name: 'getIdentityTokenInfos',
      category: 'Token',
      run: m =>
        getIdentityTokenInfos(m, {
          identityId: identityIdHex,
          tokenIds: [tokenIdHex],
        }),
    },
    {
      name: 'getIdentitiesTokenInfos',
      category: 'Token',
      run: m => getIdentitiesTokenInfos(m, [identityIdHex], tokenIdHex),
    },
    {
      name: 'getTokenStatuses',
      category: 'Token',
      run: m => getTokenStatuses(m, [tokenIdHex]),
    },
    {
      name: 'getTokenDirectPurchasePrices',
      category: 'Token',
      run: m => getTokenDirectPurchasePrices(m, [tokenIdHex]),
    },
    {
      name: 'getTokenContractInfo',
      category: 'Token',
      run: m => getTokenContractInfo(m, TEST_DATA.tokenId),
    },
    {
      name: 'getTokenPerpetualDistributionLastClaim',
      category: 'Token',
      run: m =>
        getTokenPerpetualDistributionLastClaim(m, identityIdHex, tokenIdHex),
    },
    {
      name: 'getTokenTotalSupply',
      category: 'Token',
      run: m => getTokenTotalSupply(m, tokenIdHex),
    },
    {
      name: 'getTokenPreProgrammedDistributions',
      category: 'Token',
      run: m =>
        getTokenPreProgrammedDistributions(m, {
          tokenId: tokenIdHex,
          limit: LIMIT,
        }),
    },

    {
      name: 'getGroupInfo',
      category: 'Group',
      run: m => getGroupInfo(m, groupContractIdHex, 0),
    },
    {
      name: 'getGroupInfos',
      category: 'Group',
      run: m =>
        getGroupInfos(m, {
          contractId: groupContractIdHex,
          startGroupContractPositionIncluded: true,
          count: LIMIT,
        }),
    },
    {
      name: 'getGroupActions',
      category: 'Group',
      run: m =>
        getGroupActions(m, {
          contractId: groupContractIdHex,
          groupContractPosition: 0,
          status: 'active',
          startActionIdIncluded: true,
          count: LIMIT,
        }),
    },
    {
      name: 'getGroupActionSigners',
      category: 'Group',
      run: m =>
        getGroupActionSigners(m, {
          contractId: groupContractIdHex,
          groupContractPosition: 0,
          status: 'active',
          actionId: TEST_DATA.groupActionIdHex,
        }),
    },

    {
      name: 'getAddressTrunkState',
      category: 'Address',
      run: getAddressTrunkState,
    },
    {
      name: 'getRecentAddressBalanceChanges',
      category: 'Address',
      run: m => getRecentAddressBalanceChanges(m, '0'),
    },
    {
      name: 'getCompactedAddressBalanceChanges',
      category: 'Address',
      run: m => getCompactedAddressBalanceChanges(m, '0'),
    },

    ...(ios
      ? ([{ name: 'getStatus', category: 'System', run: getStatus }] as const)
      : []),
    {
      name: 'getTotalCreditsInPlatform',
      category: 'System',
      run: getTotalCreditsInPlatform,
    },
    {
      name: 'getCurrentQuorumsInfo',
      category: 'System',
      run: getCurrentQuorumsInfo,
    },
    {
      name: 'getPrefundedSpecializedBalance',
      category: 'System',
      run: m =>
        getPrefundedSpecializedBalance(
          m,
          TEST_DATA.prefundedSpecializedBalanceId,
        ),
    },
    {
      name: 'groveDbPathElements',
      category: 'System',
      run: m =>
        groveDbPathElements(
          m,
          [...TEST_DATA.groveDbPath],
          [TEST_DATA.dpnsContractIdHex],
        ),
    },
  ];
}
