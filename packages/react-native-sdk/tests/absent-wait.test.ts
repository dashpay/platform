/**
 * The reasons a wallet write's step can hold no wait (`WalletWriteAbsentWait`),
 * as the native modules name them: the three the wallet gives
 * (`platform_wallet::AbsentWait`), each by its own name, and `other` for one
 * this version does not know. A form passes each on unchanged.
 */
import * as api from '../src/index';
import type { WalletWriteAbsentWait, WalletWriteEvidenceResult } from '../src/tokens';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

beforeEach(() => {
  resetNativeModule();
});

/** `true` only when `A` and `B` are the same type. */
type Equals<A, B> = (<T>() => T extends A ? 1 : 2) extends (<T>() => T extends B ? 1 : 2) ? true : false;

describe('the reasons a step holds no wait', () => {
  it('should name the wallet\'s three reasons, and other for one this version does not know', () => {
    // Compiles only when the union holds exactly these names.
    const named: Equals<
      WalletWriteAbsentWait['type'],
      'earlierResultAdopted' | 'provedByLaterRead' | 'effectProvedByLaterRead' | 'other'
    > = true;

    expect(named).toBe(true);
  });

  it.each<WalletWriteAbsentWait>([
    { type: 'earlierResultAdopted' },
    { type: 'provedByLaterRead' },
    { type: 'effectProvedByLaterRead' },
    { type: 'other', tag: 3, json: '{"type":"later_reason","tag":3}' },
  ])('should pass the reason $type on unchanged', async (reason) => {
    const evidence: WalletWriteEvidenceResult = {
      kind: 'available',
      steps: [{ step: 'identity_credit_withdrawal', wait: { kind: 'absent', reason } }],
    };
    nativeModuleOf('DashSdkIdentities').withdrawCreditsWithWaitResult.mockResolvedValueOnce(evidence);

    const result = await api.withdrawCreditsWithWaitResult('manager-1', 'aa'.repeat(32), {
      identityId: '11'.repeat(32),
      amount: '200000',
      toAddress: 'yXdxA',
    });

    expect(result).toStrictEqual(evidence);
  });
});
