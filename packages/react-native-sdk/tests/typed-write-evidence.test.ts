/**
 * The `...WithWaitResult` forms of the three votes signed with a stored voting
 * key, the typed writes of the native SDKs: each resolves with what native
 * resolves with, unchanged, for every evidence the native modules give. Those
 * are the `typedWrites` of `android/src/test/resources/wallet-write-evidence.json`,
 * the shapes `BatchMarshalTypedWriteTest` holds the Android module to and iOS's
 * `DashSdkBatchMarshal` gives for the same SDK values: the vote's one wait, or
 * the wallet writes' two reasons for none. A missing or unreadable evidence
 * resolves; a rejection stays the plain form's error.
 */
import { readFileSync } from 'fs';
import path from 'path';
import * as api from '../src/index';
import type { BatchOutcome, WaitEvidenceResult, WalletWriteEvidenceResult } from '../src/tokens';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

beforeEach(() => {
  resetNativeModule();
});

interface FixtureCase {
  name: string;
  js: unknown;
}

const fixture = JSON.parse(
  readFileSync(path.join(__dirname, '../android/src/test/resources/wallet-write-evidence.json'), 'utf8'),
) as { typedWrites: FixtureCase[] };

const metadata = (height: number) => ({
  height: String(height),
  coreChainLockedHeight: 7,
  epoch: 3,
  timeMs: String(1800000000000 + height),
  protocolVersion: 16,
  chainId: 'dash-test-1',
});

/** The JavaScript shape of each case, as the public type: what both native modules give. */
const typed: Record<string, WaitEvidenceResult> = {
  // A vote whose wait came back with its receipt.
  voteWaited: {
    kind: 'available',
    evidence: {
      guarantee: { type: 'affectedState' },
      executionProved: true,
      ownerBalance: null,
      metadata: metadata(120),
      receipt: { blockHeight: '120', code: 0, gasUsed: '1000' },
      stateBeforeBlock: { type: 'notInResponse' },
    },
  },
  // Any reason (`*`): each platform words it; the vote stands.
  voteMalformedIdentity: { kind: 'unreadable', reason: '*' },
  voteNotWritten: { kind: 'notWritten' },
  voteUnreadable: { kind: 'unreadable', reason: '*' },
};

const M = 'manager-1';
const P = 'Ac4wfhBLDXYfrdXeqBhVz2fW6rTNTKgxNhUwPbkbbxDT';
const voter: api.MasternodeVoter = { identityId: '11'.repeat(32), proTxHash: '22'.repeat(32) };

interface Form {
  method: string;
  call: () => Promise<unknown>;
}

const forms: Form[] = [
  {
    method: 'castDecisionProposalVoteWithWaitResult',
    call: () => api.castDecisionProposalVoteWithWaitResult(M, P, 'yes', voter),
  },
  {
    method: 'castMultipleChoiceProposalVoteWithWaitResult',
    call: () => api.castMultipleChoiceProposalVoteWithWaitResult(M, P, { kind: 'abstain' }, voter),
  },
  {
    method: 'castContestedResourceVoteWithWaitResult',
    call: () => api.castContestedResourceVoteWithWaitResult(M, {
      dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
      documentTypeName: 'domain',
      indexName: 'parentNameAndLabel',
      indexValues: ['dash', 'a11ce'],
      choice: { kind: 'lock' },
      voter,
    }),
  },
];

/** `true` only when `A` and `B` are the same type. */
type Equals<A, B> = (<T>() => T extends A ? 1 : 2) extends (<T>() => T extends B ? 1 : 2) ? true : false;
type Resolved<F extends (...args: never[]) => Promise<unknown>> = Awaited<ReturnType<F>>;
type ResolvesWith<F extends (...args: never[]) => Promise<unknown>, T> = Equals<Resolved<F>, T>;

/** What each vote resolves with: the evidence of its one wait, or why there is none. */
type Declared = [
  ResolvesWith<typeof api.castDecisionProposalVoteWithWaitResult, WaitEvidenceResult>,
  ResolvesWith<typeof api.castMultipleChoiceProposalVoteWithWaitResult, WaitEvidenceResult>,
  ResolvesWith<typeof api.castContestedResourceVoteWithWaitResult, WaitEvidenceResult>,
];

/** The reasons for no evidence, or for no outcome of a batch: the cases that are not `available`. */
type NoEvidence<R> = Exclude<R, { kind: 'available' }>;

describe('evidence of a typed write', () => {
  it('should give every evidence the native modules give as the public type', () => {
    const fromNative = Object.fromEntries(fixture.typedWrites.map((entry) => [entry.name, entry.js]));

    expect(fromNative).toStrictEqual(typed);
  });

  it('should declare what each vote resolves with, and give no evidence in the wallet writes\' words', () => {
    // Compiles only when each form resolves with the type named beside it, and
    // when the results, a batch's outcome included, name the reasons alike.
    const checks: Declared = [true, true, true];
    const sameReasons: Equals<NoEvidence<WaitEvidenceResult>, NoEvidence<WalletWriteEvidenceResult>> = true;
    const sameForABatch: Equals<NoEvidence<BatchOutcome>, NoEvidence<WalletWriteEvidenceResult>> = true;
    const batchResolvesWith: ResolvesWith<typeof api.executeBatch, BatchOutcome> = true;

    expect(checks).toHaveLength(forms.length);
    expect([sameReasons, sameForABatch, batchResolvesWith]).toStrictEqual([true, true, true]);
  });

  describe.each(forms)('$method', ({ method, call }) => {
    it.each(fixture.typedWrites)('should resolve with the $name evidence as native gave it', async ({ js }) => {
      nativeModuleOf('DashSdkVoting')[method].mockResolvedValueOnce(js);

      await expect(call()).resolves.toStrictEqual(js);
    });

    it('should reject with the plain form\'s error, its payment class kept', async () => {
      nativeModuleOf('DashSdkVoting')[method].mockRejectedValueOnce({
        code: api.NATIVE_ERROR_CODE,
        message: 'the vote was refused',
        userInfo: {
          domain: 'sdk',
          code: 7,
          consensusCode: null,
          consensusKind: null,
          delivery: 'maybeSent',
          retryable: false,
          message: 'the vote was refused',
        },
      });

      const error = await call().then(() => null, (reason: unknown) => reason);

      expect(api.isDashSdkError(error)).toBe(true);
      expect((error as api.DashSdkError).delivery).toBe('maybeSent');
    });
  });
});
