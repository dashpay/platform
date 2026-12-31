/**
 * The names area's own checks: its public types against the plain shapes of
 * `NativeDashSdkNames.ts`, and the arguments its optional parameters send.
 */
import type {
  NativeContestedDpnsNames,
  NativeDpnsAvailability,
  NativeDpnsContestedVoter,
  NativeDpnsContestedVoteState,
  NativeDpnsMarketplaceName,
  NativeDpnsMarketplaceSyncSummary,
  NativeDpnsNameGiveUpChoices,
  NativeDpnsNameGivenUp,
  NativeDpnsNameHistoryEvent,
  NativeDpnsNameState,
  NativeDpnsSyncSummary,
  NativeDpnsUsername,
  NativeStoredDpnsName,
} from '../src/NativeDashSdkNames';
import type {
  ContestedDpnsNames,
  DpnsAvailability,
  DpnsContestedVoter,
  DpnsContestedVoteState,
  DpnsMarketplaceName,
  DpnsMarketplaceSyncSummary,
  DpnsNameGiveUpChoices,
  DpnsNameGivenUp,
  DpnsNameHistoryEvent,
  DpnsNameState,
  DpnsSyncSummary,
  DpnsUsername,
  StoredDpnsName,
} from '../src/names';
import { giveUpDpnsName, registerDpnsName } from '../src/names';
import { nativeModuleOf } from './react-native-mock';
import { I, M, W } from './helpers/forwarding';
import { shape } from './helpers/shapes';

const native = nativeModuleOf('DashSdkNames');

describe('names', () => {
  it('should keep every public type of names.ts within its native shape', () => {
    expect([
      shape<DpnsSyncSummary, NativeDpnsSyncSummary>(true),
      shape<DpnsAvailability, NativeDpnsAvailability>(true),
      shape<StoredDpnsName, NativeStoredDpnsName>(true),
      shape<ContestedDpnsNames, NativeContestedDpnsNames>(true),
      shape<DpnsNameGiveUpChoices, NativeDpnsNameGiveUpChoices>(true),
      shape<DpnsNameGivenUp, NativeDpnsNameGivenUp>(true),
      shape<DpnsMarketplaceName, NativeDpnsMarketplaceName>(true),
      shape<DpnsNameState, NativeDpnsNameState>(true),
      shape<DpnsNameHistoryEvent, NativeDpnsNameHistoryEvent>(true),
      shape<DpnsMarketplaceSyncSummary, NativeDpnsMarketplaceSyncSummary>(true),
      shape<DpnsUsername, NativeDpnsUsername>(true),
      shape<DpnsContestedVoteState, NativeDpnsContestedVoteState>(true),
      shape<DpnsContestedVoter, NativeDpnsContestedVoter>(true),
    ]).toStrictEqual(Array(13).fill(true));
  });

  it('should send an omitted maxContestFund as null, never a default amount', async () => {
    native.registerDpnsName.mockResolvedValue('alice.dash');

    await registerDpnsName(M, W, I, 'alice', undefined);

    expect(native.registerDpnsName).toHaveBeenLastCalledWith(M, W, I, 'alice', null);
  });

  it('should pass the give-up arguments object as it was given, an unknown method included', async () => {
    native.giveUpDpnsName.mockRejectedValue(new Error('refused natively'));
    const args = { ownerIdentityId: I, name: 'alice', expectedDocumentId: I, method: 'burn' as 'delete' };

    await expect(giveUpDpnsName(M, W, args)).rejects.toThrow('refused natively');

    expect(native.giveUpDpnsName).toHaveBeenLastCalledWith(M, W, args);
  });
});
