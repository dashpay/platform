/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `contracts.ts`, where a screen's fill-in reads the
 * result (a list, an object). Every call not listed in any `results/*.ts`
 * resolves `null`.
 */
/** The evidence of a write's one wait, under its step (`WalletWriteEvidenceResult`). */
const written = (step: string) => ({
  kind: 'available',
  steps: [
    {
      step: step,
      wait: {
        kind: 'waited',
        evidence: {
          guarantee: { type: 'affectedState' },
          executionProved: true,
          ownerBalance: null,
          metadata: {
            height: '44',
            coreChainLockedHeight: 900,
            epoch: 3,
            timeMs: '1766000000000',
            protocolVersion: 16,
            chainId: 'dashmate_local',
          },
          receipt: { blockHeight: '44', code: 0, gasUsed: '2100' },
          stateBeforeBlock: { type: 'notInResponse' },
        },
      },
    },
  ],
});

export const RESULTS: Readonly<Record<string, unknown>> = {
  eraseDocumentWithWaitResult: {
    value: { kind: 'notSubmitted', reason: 'notNewestOwner', owner: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec', before: null },
    evidence: { kind: 'available', steps: [] },
  },
  createDocumentWithWaitResult: { value: '{"$id":"x"}', evidence: written('document_create') },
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
