/**
 * The evidence of a wallet write's one wait, as the native mock resolves it
 * in `__tests__/Coverage.test.tsx` for the `...WithWaitResult` calls of every
 * area.
 */
/** The evidence of a write's one wait, under its step (`WalletWriteEvidenceResult`). */
export const written = (step: string) => ({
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
