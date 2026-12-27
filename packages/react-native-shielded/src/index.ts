/**
 * The Dash Platform shielded wallet for React Native, and nothing else of
 * Platform. The interface follows EdgeApp/dash-shielded-native (MIT), which
 * this package started from: {@link Tools} for what needs no open wallet, and
 * a {@link Synchronizer} per open wallet.
 */
import NativeDashShielded from './NativeDashShielded';
import type { NativePoll, NativeTransaction } from './NativeDashShielded';
import { toDashShieldedError } from './errors';
import type {
  Addresses,
  CreateTransferOpts,
  InitializerConfig,
  Network,
  ProposalSuccess,
  ProposeTransferOpts,
  ShieldedTransaction,
  SpendSuccess,
  SynchronizerCallbacks,
  SyncStatus,
  ViewingKeySet,
} from './types';

export * from './types';
export { DashShieldedError } from './errors';
export type { DashShieldedErrorCode } from './errors';

/** How long after one poll the next runs: often while a scan runs, seldom once it is done. */
const POLL_DELAY_SYNCING_MS = 500;
const POLL_DELAY_IDLE_MS = 2000;

/** Run a native call, turning its rejection into a `DashShieldedError`. */
async function call<T>(run: () => Promise<T>): Promise<T> {
  try {
    return await run();
  } catch (error) {
    throw toDashShieldedError(error);
  }
}

function toTransaction(native: NativeTransaction): ShieldedTransaction {
  const transaction: ShieldedTransaction = {
    txid: native.txid,
    direction: native.direction as ShieldedTransaction['direction'],
    value: native.value,
    memos: native.memos,
    status: native.status as ShieldedTransaction['status'],
  };
  if (native.blockTimeInSeconds != null) {
    transaction.blockTimeInSeconds = native.blockTimeInSeconds;
  }
  if (native.minedHeight != null) {
    transaction.minedHeight = native.minedHeight;
  }
  if (native.fee != null) {
    transaction.fee = native.fee;
  }
  if (native.toAddress != null) {
    transaction.toAddress = native.toAddress;
  }
  return transaction;
}

/** Calls that need no open wallet. */
export const Tools = {
  deriveViewingKey: async (mnemonicSeed: string, network: Network): Promise<ViewingKeySet> => {
    const fullViewingKey = await call(() => NativeDashShielded.deriveViewingKey(mnemonicSeed, network));
    return { fullViewingKey };
  },
  deriveShieldedAddress: (
    mnemonicSeed: string,
    network: Network,
    account: number = 0,
  ): Promise<string> => call(() => NativeDashShielded.deriveShieldedAddressFromSeed(mnemonicSeed, network, account)),
  isValidAddress: (address: string, network: Network = 'mainnet'): Promise<boolean> => call(() => NativeDashShielded.isValidAddress(address, network)),
  /** Builds the proving key now, so the first spend does not wait for it. */
  warmUpProver: (): Promise<void> => call(() => NativeDashShielded.warmUpProver()),
  isProverReady: (): Promise<boolean> => call(() => NativeDashShielded.isProverReady()),
};

/** One open wallet. Make it with {@link makeSynchronizer}. */
export class Synchronizer {
  readonly alias: string;
  readonly network: Network;
  private timer?: ReturnType<typeof setTimeout>;
  private callbacks?: SynchronizerCallbacks;
  private lastStatus?: string;
  private lastBalance?: string;
  private lastTransactions?: string;
  private lastUpdate?: string;

  constructor(alias: string, network: Network) {
    this.alias = alias;
    this.network = network;
  }

  /** Opens the wallet, restoring what an earlier run stored under this alias. */
  async initialize(config: InitializerConfig): Promise<void> {
    const seed = config.mnemonicSeed ?? config.seedHex;
    if (seed == null) {
      throw toDashShieldedError({ message: 'Missing mnemonicSeed' });
    }
    await call(() => NativeDashShielded.initialize(
      seed,
      config.account,
      config.alias,
      config.network,
      config.defaultHost,
      config.defaultPort,
    ));
  }

  /** Closes the wallet and releases its files, so the alias can be opened again. */
  async stop(): Promise<string> {
    this.unsubscribe();
    return call(() => NativeDashShielded.stop(this.alias));
  }

  startSync(): Promise<void> {
    return call(() => NativeDashShielded.startSync(this.alias));
  }

  stopSync(): Promise<void> {
    return call(() => NativeDashShielded.stopSync(this.alias));
  }

  deriveShieldedAddress(): Promise<Addresses> {
    return call(() => NativeDashShielded.deriveShieldedAddress(this.alias));
  }

  /** A transparent Platform address of this wallet, which an unshield can pay. */
  platformReceiveAddress(account: number = 0): Promise<string> {
    return call(() => NativeDashShielded.platformReceiveAddress(this.alias, account));
  }

  /** Moves shielded value to a transparent Platform address. Resolves with that address. */
  unshield(toAddress: string, amountCredits: string, mnemonicSeed: string): Promise<string> {
    return call(() => NativeDashShielded.unshield(this.alias, toAddress, amountCredits, mnemonicSeed));
  }

  /** Moves shielded value to a Core chain address. Resolves with that address. */
  shieldedWithdraw(
    toCoreAddress: string,
    amountCredits: string,
    mnemonicSeed: string,
    coreFeePerByte: number = 1,
  ): Promise<string> {
    return call(() => NativeDashShielded.shieldedWithdraw(
      this.alias,
      toCoreAddress,
      amountCredits,
      coreFeePerByte,
      mnemonicSeed,
    ));
  }

  /** The exact fee of a shielded transfer, and an id to send it with. Reserves nothing. */
  proposeTransfer(opts: ProposeTransferOpts): Promise<ProposalSuccess> {
    return call(() => NativeDashShielded.proposeTransfer(
      this.alias,
      opts.amountCredits,
      opts.toAddress,
      opts.memo ?? null,
    ));
  }

  /**
   * Sends a proposed transfer with the notes and fee the proposal quoted.
   * Rejects with a `DashShieldedError` whose `code` says whether it was sent.
   */
  createTransfer(opts: CreateTransferOpts): Promise<SpendSuccess> {
    return call(() => NativeDashShielded.createTransfer(this.alias, opts.proposalId, opts.mnemonicSeed));
  }

  /**
   * Starts reporting the wallet's state to `callbacks`. Each is called when
   * what it reports changes, and once at the start.
   */
  subscribe(callbacks: SynchronizerCallbacks): void {
    this.unsubscribe();
    this.callbacks = callbacks;
    this.pump(callbacks);
  }

  unsubscribe(): void {
    if (this.timer != null) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
    this.callbacks = undefined;
    this.lastStatus = undefined;
    this.lastBalance = undefined;
    this.lastTransactions = undefined;
    this.lastUpdate = undefined;
  }

  /** One poll, then the next after a delay, for as long as `callbacks` is the subscription. */
  private pump(callbacks: SynchronizerCallbacks): void {
    const again = (delay: number): void => {
      if (this.callbacks === callbacks) {
        this.timer = setTimeout(() => this.pump(callbacks), delay);
      }
    };
    NativeDashShielded.poll(this.alias).then(
      (snapshot) => {
        if (this.callbacks !== callbacks) {
          return;
        }
        this.report(callbacks, snapshot);
        again(snapshot.status === 'SYNCING' ? POLL_DELAY_SYNCING_MS : POLL_DELAY_IDLE_MS);
      },
      (error: unknown) => {
        if (this.callbacks !== callbacks) {
          return;
        }
        callbacks.onError({
          alias: this.alias,
          level: 'error',
          message: toDashShieldedError(error).message,
        });
        again(POLL_DELAY_IDLE_MS);
      },
    );
  }

  private report(callbacks: SynchronizerCallbacks, snapshot: NativePoll): void {
    // A failed sync pass arrives as the status `ERROR: <why>`. It is an error
    // to report, not a state: the scan goes on, so the wallet is still syncing.
    const failed = snapshot.status.startsWith('ERROR');
    const status: SyncStatus = failed ? 'SYNCING' : (snapshot.status as SyncStatus);
    if (snapshot.status !== this.lastStatus) {
      this.lastStatus = snapshot.status;
      if (failed) {
        callbacks.onError({ alias: this.alias, level: 'error', message: snapshot.status });
      }
      callbacks.onStatusChanged({ alias: this.alias, name: status });
    }

    const balance = `${snapshot.availableCredits}/${snapshot.totalCredits}`;
    if (balance !== this.lastBalance) {
      this.lastBalance = balance;
      callbacks.onBalanceChanged({
        availableCredits: snapshot.availableCredits,
        totalCredits: snapshot.totalCredits,
      });
    }

    const transactions = JSON.stringify(snapshot.transactions);
    if (transactions !== this.lastTransactions) {
      this.lastTransactions = transactions;
      callbacks.onTransactionsChanged({
        transactions: snapshot.transactions.map(toTransaction),
      });
    }

    const update = `${snapshot.scanProgress}/${snapshot.networkBlockHeight}`;
    if (update !== this.lastUpdate) {
      this.lastUpdate = update;
      callbacks.onUpdate({
        alias: this.alias,
        scanProgress: snapshot.scanProgress,
        networkBlockHeight: snapshot.networkBlockHeight,
      });
    }
  }
}

/** Opens the wallet of `config` and returns its {@link Synchronizer}. */
export const makeSynchronizer = async (config: InitializerConfig): Promise<Synchronizer> => {
  const synchronizer = new Synchronizer(config.alias, config.network);
  await synchronizer.initialize(config);
  return synchronizer;
};
