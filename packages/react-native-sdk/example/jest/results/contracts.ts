/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `contracts.ts`, where a screen's fill-in reads the
 * result (a list, an object). Every call not listed in any `results/*.ts`
 * resolves `null`.
 */
export const RESULTS: Readonly<Record<string, unknown>> = {
  splitDataContractUpdateSource: {
    documents: '{}',
    tokens: null,
    groups: null,
    keywords: null,
    description: null,
    config: null,
    carriesSharedDefinitions: false,
  },
  privateDocumentRecipientKeys: [{ keyId: 4, purpose: 1 }],
  readPrivateDocumentEntries: {
    entries: [],
    cursorPosition: '0',
    provedTotalCount: null,
    restarted: false,
    pagesRead: 1,
    rejectedCount: 0,
    identityCount: 1,
    unscannedKeyCount: 0,
    complete: true,
  },
  contractModerationEntries: { entries: [], nextStartAfter: null },
  contractFeeShareHolders: { holders: [], nextStartAfter: null },
  contractFeeShareOffers: { offers: [], nextStartAfter: null },
  contractDocumentRemovals: { removals: [], nextStartAfter: null },
  contractDocumentRemovalsByIds: { removals: [], nextStartAfter: null },
  contractTeamActions: {
    actions: [],
    nextStartAtActionId: null,
    nextStartAtActionIdIncluded: null,
  },
};
