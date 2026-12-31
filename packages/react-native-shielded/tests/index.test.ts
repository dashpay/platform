import {
  DashShieldedError, makeSynchronizer, Synchronizer, Tools,
} from '../src/index';
import type { SynchronizerCallbacks } from '../src/index';
import { nativeModule, resetNativeModule } from './react-native-mock';

const SNAPSHOT = {
  alias: 'main',
  status: 'SYNCING',
  scanProgress: 40,
  networkBlockHeight: 100,
  availableCredits: '0',
  totalCredits: '0',
  transactions: [],
};

const ENTRY = {
  txid: 'ab',
  blockTimeInSeconds: 10,
  minedHeight: null,
  direction: 'IN',
  value: '700',
  fee: null,
  toAddress: null,
  memos: ['hello'],
  status: 'PENDING',
};

function callbacks(): jest.Mocked<SynchronizerCallbacks> {
  return {
    onBalanceChanged: jest.fn(),
    onStatusChanged: jest.fn(),
    onTransactionsChanged: jest.fn(),
    onUpdate: jest.fn(),
    onError: jest.fn(),
  };
}

/** Lets the promise of the poll under way settle. */
const settle = async (): Promise<void> => {
  await Promise.resolve();
  await Promise.resolve();
};

beforeEach(() => {
  resetNativeModule();
  jest.useFakeTimers();
});

afterEach(() => {
  jest.useRealTimers();
});

describe('Tools', () => {
  it('should return the viewing key as a key set', async () => {
    nativeModule.deriveViewingKey.mockResolvedValue('00ff');

    await expect(Tools.deriveViewingKey('seed', 'testnet')).resolves.toStrictEqual({
      fullViewingKey: '00ff',
    });
    expect(nativeModule.deriveViewingKey).toHaveBeenCalledWith('seed', 'testnet');
  });

  it('should derive the address of the first account unless another is named', async () => {
    nativeModule.deriveShieldedAddressFromSeed.mockResolvedValue('tdash1z');

    await Tools.deriveShieldedAddress('seed', 'testnet');
    await Tools.deriveShieldedAddress('seed', 'testnet', 3);

    expect(nativeModule.deriveShieldedAddressFromSeed).toHaveBeenNthCalledWith(1, 'seed', 'testnet', 0);
    expect(nativeModule.deriveShieldedAddressFromSeed).toHaveBeenNthCalledWith(2, 'seed', 'testnet', 3);
  });

  it('should check an address against mainnet unless another network is named', async () => {
    nativeModule.isValidAddress.mockResolvedValue(true);

    await Tools.isValidAddress('dash1z');
    await Tools.isValidAddress('tdash1z', 'testnet');

    expect(nativeModule.isValidAddress).toHaveBeenNthCalledWith(1, 'dash1z', 'mainnet');
    expect(nativeModule.isValidAddress).toHaveBeenNthCalledWith(2, 'tdash1z', 'testnet');
  });
});

describe('makeSynchronizer', () => {
  it('should open the wallet with the mnemonic', async () => {
    nativeModule.initialize.mockResolvedValue(undefined);

    const synchronizer = await makeSynchronizer({
      network: 'testnet',
      mnemonicSeed: 'words',
      account: 0,
      alias: 'main',
      defaultHost: '',
      defaultPort: 0,
    });

    expect(synchronizer.alias).toBe('main');
    expect(nativeModule.initialize).toHaveBeenCalledWith('words', 0, 'main', 'testnet', '', 0);
  });

  it('should open the wallet with the seed when no mnemonic is given', async () => {
    nativeModule.initialize.mockResolvedValue(undefined);

    await makeSynchronizer({
      network: 'devnet:mezcal',
      seedHex: 'aa',
      account: 1,
      alias: 'dev',
      defaultHost: '10.0.0.1',
      defaultPort: 1443,
    });

    expect(nativeModule.initialize).toHaveBeenCalledWith('aa', 1, 'dev', 'devnet:mezcal', '10.0.0.1', 1443);
  });

  it('should refuse to open another wallet than the one its calls go to', async () => {
    const synchronizer = new Synchronizer('main', 'testnet');
    const config = {
      mnemonicSeed: 'words', account: 0, defaultHost: '', defaultPort: 0,
    };

    await expect(synchronizer.initialize({ ...config, alias: 'other', network: 'testnet' }))
      .rejects.toBeInstanceOf(DashShieldedError);
    await expect(synchronizer.initialize({ ...config, alias: 'main', network: 'mainnet' }))
      .rejects.toBeInstanceOf(DashShieldedError);
    expect(nativeModule.initialize).not.toHaveBeenCalled();
  });

  it('should refuse a config with neither mnemonic nor seed, without a native call', async () => {
    await expect(makeSynchronizer({
      network: 'testnet', account: 0, alias: 'main', defaultHost: '', defaultPort: 0,
    })).rejects.toBeInstanceOf(DashShieldedError);
    expect(nativeModule.initialize).not.toHaveBeenCalled();
  });
});

describe('Synchronizer spends', () => {
  const synchronizer = new Synchronizer('main', 'testnet');

  it('should pass a transfer proposal through, with no memo as null', async () => {
    nativeModule.proposeTransfer.mockResolvedValue({ proposalId: 'p-1', feeCredits: '9' });

    await expect(synchronizer.proposeTransfer({ toAddress: 'tdash1z', amountCredits: '5' }))
      .resolves.toStrictEqual({ proposalId: 'p-1', feeCredits: '9' });
    await synchronizer.proposeTransfer({ toAddress: 'tdash1z', amountCredits: '5', memo: 'hi' });

    expect(nativeModule.proposeTransfer).toHaveBeenNthCalledWith(1, 'main', '5', 'tdash1z', null);
    expect(nativeModule.proposeTransfer).toHaveBeenNthCalledWith(2, 'main', '5', 'tdash1z', 'hi');
  });

  it('should send a withdrawal at one duff per byte unless a rate is given', async () => {
    nativeModule.shieldedWithdraw.mockResolvedValue('yAddress');

    await synchronizer.shieldedWithdraw('yAddress', '5', 'words');
    await synchronizer.shieldedWithdraw('yAddress', '5', 'words', 4);

    expect(nativeModule.shieldedWithdraw).toHaveBeenNthCalledWith(1, 'main', 'yAddress', '5', 1, 'words');
    expect(nativeModule.shieldedWithdraw).toHaveBeenNthCalledWith(2, 'main', 'yAddress', '5', 4, 'words');
  });

  it.each([
    ['NOT_SENT', 'NOT_SENT', false, false],
    ['NOT_SENT_RETRYABLE', 'NOT_SENT', false, true],
    ['MAYBE_SENT', 'MAYBE_SENT', true, false],
  ] as const)('should reject a spend that failed natively with %s', async (native, code, maybeSent, retryable) => {
    nativeModule.createTransfer.mockRejectedValue(Object.assign(new Error('refused'), { code: native }));

    const error = await synchronizer
      .createTransfer({ proposalId: 'p-1', mnemonicSeed: 'words' })
      .catch((caught: unknown) => caught);

    expect(error).toBeInstanceOf(DashShieldedError);
    expect(error).toMatchObject({
      code, maybeSent, retryable, message: 'refused',
    });
  });

  it('should read what holds the wallet, without what the wallet cannot read', async () => {
    nativeModule.transferHold.mockResolvedValue({
      transfers: [
        {
          account: 0, txid: 'ab', toAddress: 'tdash1z', amountCredits: '5', feeCredits: '1', startedAtSeconds: 10,
        },
        {
          account: 1, txid: 'cd', toAddress: null, amountCredits: null, feeCredits: null, startedAtSeconds: null,
        },
      ],
      unreadable: true,
    });

    await expect(synchronizer.transferHold()).resolves.toStrictEqual({
      transfers: [
        {
          account: 0, txid: 'ab', toAddress: 'tdash1z', amountCredits: '5', feeCredits: '1', startedAtSeconds: 10,
        },
        { account: 1, txid: 'cd' },
      ],
      unreadable: true,
    });
  });

  it('should pass the acknowledgement of a release on as it was given', async () => {
    await synchronizer.releaseTransferHold({ account: 1, txid: 'cd' }, false);
    await synchronizer.releaseUnreadableTransferHold(true);

    expect(nativeModule.releaseTransferHold).toHaveBeenCalledWith(synchronizer.alias, 1, 'cd', false);
    expect(nativeModule.releaseUnreadableTransferHold).toHaveBeenCalledWith(synchronizer.alias, true);
  });

  it('should reject with SHIELDED_ERROR when the rejection carries no known code', async () => {
    nativeModule.unshield.mockRejectedValue(Object.assign(new Error('boom'), { code: 'EUNSPECIFIED' }));

    await expect(synchronizer.unshield('tdash1k', '5', 'words')).rejects.toMatchObject({
      code: 'SHIELDED_ERROR',
      maybeSent: false,
      message: 'boom',
    });
  });
});

describe('Synchronizer subscription', () => {
  it('should go on, and deliver again, after a callback that throws', async () => {
    nativeModule.poll.mockResolvedValue(SNAPSHOT);
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();
    listener.onStatusChanged.mockImplementationOnce(() => { throw new Error('host bug'); });

    synchronizer.subscribe(listener);
    await settle();
    expect(listener.onError).toHaveBeenCalledWith({
      alias: 'main', level: 'error', message: 'The status callback failed: host bug',
    });
    expect(listener.onBalanceChanged).toHaveBeenCalledTimes(1);
    jest.advanceTimersByTime(500);
    await settle();

    expect(listener.onStatusChanged).toHaveBeenCalledTimes(2);
    expect(listener.onBalanceChanged).toHaveBeenCalledTimes(1);
    synchronizer.unsubscribe();
  });

  it('should go on after an onError that throws', async () => {
    nativeModule.poll.mockRejectedValueOnce(new Error('unknown alias')).mockResolvedValue(SNAPSHOT);
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();
    listener.onError.mockImplementation(() => { throw new Error('host bug'); });

    synchronizer.subscribe(listener);
    await settle();
    jest.advanceTimersByTime(2000);
    await settle();

    expect(listener.onStatusChanged).toHaveBeenCalledTimes(1);
    synchronizer.unsubscribe();
  });

  it('should end a subscription made while the wallet was stopping', async () => {
    let stopped: (value: string) => void = () => {};
    nativeModule.stop.mockReturnValue(new Promise((resolve) => { stopped = resolve; }));
    const synchronizer = new Synchronizer('main', 'testnet');

    const stop = synchronizer.stop();
    synchronizer.subscribe(callbacks());
    stopped('STOPPED');
    await stop;
    jest.advanceTimersByTime(10000);
    await settle();

    expect(nativeModule.poll).not.toHaveBeenCalled();
  });

  it('should not bring back a subscription ended while the wallet failed to stop', async () => {
    let fail: (error: Error) => void = () => {};
    nativeModule.poll.mockResolvedValue(SNAPSHOT);
    nativeModule.stop.mockReturnValue(new Promise((_resolve, reject) => { fail = reject; }));
    const synchronizer = new Synchronizer('main', 'testnet');

    synchronizer.subscribe(callbacks());
    await settle();
    const stop = synchronizer.stop();
    synchronizer.unsubscribe();
    fail(new Error('a worker is still running'));
    await expect(stop).rejects.toBeInstanceOf(DashShieldedError);
    jest.advanceTimersByTime(10000);
    await settle();

    expect(nativeModule.poll).toHaveBeenCalledTimes(1);
  });

  it('should run one poll at a time after a failed stop', async () => {
    let answer: (value: typeof SNAPSHOT) => void = () => {};
    nativeModule.poll.mockReturnValueOnce(new Promise((resolve) => { answer = resolve; })).mockResolvedValue(SNAPSHOT);
    nativeModule.stop.mockRejectedValueOnce(new Error('a worker is still running'));
    const synchronizer = new Synchronizer('main', 'testnet');

    synchronizer.subscribe(callbacks());
    await expect(synchronizer.stop()).rejects.toBeInstanceOf(DashShieldedError);
    expect(nativeModule.poll).toHaveBeenCalledTimes(1);
    answer(SNAPSHOT);
    await settle();
    jest.advanceTimersByTime(500);
    await settle();

    expect(nativeModule.poll).toHaveBeenCalledTimes(2);
    synchronizer.unsubscribe();
  });

  it('should keep reporting a wallet that did not stop', async () => {
    nativeModule.poll.mockResolvedValue(SNAPSHOT);
    nativeModule.stop.mockRejectedValueOnce(new Error('a worker is still running'));
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();

    synchronizer.subscribe(listener);
    await settle();
    await expect(synchronizer.stop()).rejects.toMatchObject({ message: 'a worker is still running' });
    nativeModule.poll.mockResolvedValue({ ...SNAPSHOT, status: 'SYNCED' });
    jest.advanceTimersByTime(500);
    await settle();

    expect(listener.onStatusChanged).toHaveBeenLastCalledWith({ alias: 'main', name: 'SYNCED' });
    synchronizer.unsubscribe();
  });

  it('should report every part of the first poll once', async () => {
    nativeModule.poll.mockResolvedValue(SNAPSHOT);
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();

    synchronizer.subscribe(listener);
    await settle();

    expect(listener.onStatusChanged).toHaveBeenCalledWith({ alias: 'main', name: 'SYNCING' });
    expect(listener.onBalanceChanged).toHaveBeenCalledWith({ availableCredits: '0', totalCredits: '0' });
    expect(listener.onTransactionsChanged).toHaveBeenCalledWith({ transactions: [] });
    expect(listener.onUpdate).toHaveBeenCalledWith({ alias: 'main', scanProgress: 40, networkBlockHeight: 100 });
    expect(listener.onError).not.toHaveBeenCalled();
    synchronizer.unsubscribe();
  });

  it('should report only what changed in a later poll', async () => {
    nativeModule.poll
      .mockResolvedValueOnce(SNAPSHOT)
      .mockResolvedValue({ ...SNAPSHOT, availableCredits: '700', totalCredits: '700', transactions: [ENTRY] });
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();

    synchronizer.subscribe(listener);
    await settle();
    jest.advanceTimersByTime(500);
    await settle();
    jest.advanceTimersByTime(500);
    await settle();

    expect(nativeModule.poll).toHaveBeenCalledTimes(3);
    expect(listener.onStatusChanged).toHaveBeenCalledTimes(1);
    expect(listener.onUpdate).toHaveBeenCalledTimes(1);
    expect(listener.onBalanceChanged).toHaveBeenCalledTimes(2);
    expect(listener.onTransactionsChanged).toHaveBeenCalledTimes(2);
    // A height, fee and destination the entry does not have are left out, not null.
    expect(listener.onTransactionsChanged).toHaveBeenLastCalledWith({
      transactions: [{
        txid: 'ab', blockTimeInSeconds: 10, direction: 'IN', value: '700', memos: ['hello'], status: 'PENDING',
      }],
    });
    synchronizer.unsubscribe();
  });

  it('should poll every 500 ms while syncing and every 2 s once synced', async () => {
    nativeModule.poll
      .mockResolvedValueOnce(SNAPSHOT)
      .mockResolvedValue({ ...SNAPSHOT, status: 'SYNCED' });
    const synchronizer = new Synchronizer('main', 'testnet');

    synchronizer.subscribe(callbacks());
    await settle();
    jest.advanceTimersByTime(499);
    expect(nativeModule.poll).toHaveBeenCalledTimes(1);
    jest.advanceTimersByTime(1);
    await settle();
    expect(nativeModule.poll).toHaveBeenCalledTimes(2);
    jest.advanceTimersByTime(1999);
    expect(nativeModule.poll).toHaveBeenCalledTimes(2);
    jest.advanceTimersByTime(1);
    await settle();
    expect(nativeModule.poll).toHaveBeenCalledTimes(3);
    synchronizer.unsubscribe();
  });

  it('should report a failed sync pass as an error and keep the wallet syncing', async () => {
    nativeModule.poll.mockResolvedValue({ ...SNAPSHOT, status: 'ERROR: no node answered' });
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();

    synchronizer.subscribe(listener);
    await settle();
    jest.advanceTimersByTime(2000);
    await settle();

    expect(listener.onError).toHaveBeenCalledTimes(1);
    expect(listener.onError).toHaveBeenCalledWith({
      alias: 'main', level: 'error', message: 'ERROR: no node answered',
    });
    expect(listener.onStatusChanged).toHaveBeenCalledWith({ alias: 'main', name: 'SYNCING' });
    synchronizer.unsubscribe();
  });

  it('should report a poll that rejects and poll again', async () => {
    nativeModule.poll.mockRejectedValueOnce(new Error('unknown alias')).mockResolvedValue(SNAPSHOT);
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();

    synchronizer.subscribe(listener);
    await settle();
    expect(listener.onError).toHaveBeenCalledWith({ alias: 'main', level: 'error', message: 'unknown alias' });
    jest.advanceTimersByTime(2000);
    await settle();

    expect(listener.onStatusChanged).toHaveBeenCalledTimes(1);
    synchronizer.unsubscribe();
  });

  it('should stop polling and reporting after unsubscribe, also for a poll under way', async () => {
    let resolvePoll: (value: typeof SNAPSHOT) => void = () => {};
    nativeModule.poll.mockReturnValue(new Promise((resolve) => { resolvePoll = resolve; }));
    const synchronizer = new Synchronizer('main', 'testnet');
    const listener = callbacks();

    synchronizer.subscribe(listener);
    synchronizer.unsubscribe();
    resolvePoll(SNAPSHOT);
    await settle();
    jest.advanceTimersByTime(10000);
    await settle();

    expect(listener.onStatusChanged).not.toHaveBeenCalled();
    expect(nativeModule.poll).toHaveBeenCalledTimes(1);
  });

  it('should report everything again to a new subscription', async () => {
    nativeModule.poll.mockResolvedValue(SNAPSHOT);
    const synchronizer = new Synchronizer('main', 'testnet');
    const first = callbacks();
    const second = callbacks();

    synchronizer.subscribe(first);
    await settle();
    synchronizer.subscribe(second);
    await settle();

    expect(second.onStatusChanged).toHaveBeenCalledTimes(1);
    expect(second.onBalanceChanged).toHaveBeenCalledTimes(1);
    jest.advanceTimersByTime(500);
    await settle();
    expect(first.onStatusChanged).toHaveBeenCalledTimes(1);
    synchronizer.unsubscribe();
  });

  it('should unsubscribe on stop and close the wallet', async () => {
    nativeModule.poll.mockResolvedValue(SNAPSHOT);
    nativeModule.stop.mockResolvedValue('STOPPED');
    const synchronizer = new Synchronizer('main', 'testnet');

    synchronizer.subscribe(callbacks());
    await settle();
    await expect(synchronizer.stop()).resolves.toBe('STOPPED');
    jest.advanceTimersByTime(10000);
    await settle();

    expect(nativeModule.stop).toHaveBeenCalledWith('main');
    expect(nativeModule.poll).toHaveBeenCalledTimes(1);
  });
});
