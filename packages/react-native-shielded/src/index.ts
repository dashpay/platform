/**
 * The Dash Platform shielded wallet for React Native, and nothing else of
 * Platform. The interface follows EdgeApp/dash-shielded-native (MIT), which
 * this package started from: {@link Tools} for what needs no open wallet, and
 * a {@link Synchronizer} per open wallet.
 */
import NativeDashShielded from './NativeDashShielded';
import type { NativePoll, NativeTransaction, NativeUnresolvedTransfer } from './NativeDashShielded';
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
  TransferHold,
  UnresolvedTransfer,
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

function toUnresolvedTransfer(native: NativeUnresolvedTransfer): UnresolvedTransfer {
  const transfer: UnresolvedTransfer = { account: native.account, txid: native.txid };
  if (native.toAddress != null) {
    transfer.toAddress = native.toAddress;
  }
  if (native.amountCredits != null) {
    transfer.amountCredits = native.amountCredits;
  }
  if (native.feeCredits != null) {
    transfer.feeCredits = native.feeCredits;
  }
  if (native.startedAtSeconds != null) {
    transfer.startedAtSeconds = native.startedAtSeconds;
  }
  return transfer;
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

/** A running `subscribe`: what it told the host last, and the timer of its next poll. */
interface Subscription {
  readonly callbacks: SynchronizerCallbacks;
  readonly told: Map<string, string>;
  polling: boolean;
  timer?: ReturnType<typeof setTimeout>;
}

/** One open wallet. Make it with {@link makeSynchronizer}. */
export class Synchronizer {
  readonly alias: string;
  readonly network: Network;
  private subscription?: Subscription;

  /** How many `stop` calls are waiting. Nothing is polled meanwhile: it would only say so. */
  private stopping = 0;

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
    // Every later call goes to this object's alias, so it must be the one that is opened.
    if (config.alias !== this.alias || config.network !== this.network) {
      throw toDashShieldedError({
        message: `This Synchronizer is for ${this.alias} on ${this.network}, `
          + `not for ${config.alias} on ${config.network}`,
      });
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

  /**
   * Closes the wallet and releases its files, so the alias can be opened
   * again. Ends the subscription. When it rejects, the wallet is still held
   * and the subscription goes on: call it again.
   */
  async stop(): Promise<string> {
    this.stopping += 1;
    clearTimeout(this.subscription?.timer);
    try {
      const stopped = await call(() => NativeDashShielded.stop(this.alias));
      this.unsubscribe();
      return stopped;
    } finally {
      this.stopping -= 1;
      // After a failure this goes on with whatever subscription there is by now.
      this.poll();
    }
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
   * What holds this wallet's transfers. A transfer that may have been sent holds the wallet until
   * a sync settles it: until then `createTransfer` rejects with `NOT_SENT`. Read it again after a
   * sync and after every `createTransfer`, and keep no record of it.
   */
  async transferHold(): Promise<TransferHold> {
    const { transfers, unreadable } = await call(() => NativeDashShielded.transferHold(this.alias));
    return { transfers: transfers.map(toUnresolvedTransfer), unreadable };
  }

  /**
   * Ends the hold of one of {@link transferHold}'s transfers, for a user who checked and does not
   * wait for a sync to settle it. Cancels nothing: the transfer may have been paid, or may still
   * be, so another one can pay twice. Tell the user so, after a sync, and pass their answer.
   */
  releaseTransferHold(
    transfer: Pick<UnresolvedTransfer, 'account' | 'txid'>,
    acknowledgePossibleExecution: boolean,
  ): Promise<void> {
    return call(() => NativeDashShielded.releaseTransferHold(
      this.alias,
      transfer.account,
      transfer.txid,
      acknowledgePossibleExecution,
    ));
  }

  /**
   * Ends the hold of the saved transfers that do not read back now. No sync can settle those, so
   * this is the one way out. As with {@link releaseTransferHold}, another transfer can pay twice.
   */
  releaseUnreadableTransferHold(acknowledgePossibleExecution: boolean): Promise<void> {
    return call(() => NativeDashShielded.releaseUnreadableTransferHold(
      this.alias,
      acknowledgePossibleExecution,
    ));
  }

  /**
   * Starts reporting the wallet's state to `callbacks`. Each is called when
   * what it reports changes, and once at the start. One that throws is
   * reported to `onError` and called again after the next poll.
   */
  subscribe(callbacks: SynchronizerCallbacks): void {
    this.unsubscribe();
    this.subscription = { callbacks, told: new Map(), polling: false };
    this.poll();
  }

  unsubscribe(): void {
    clearTimeout(this.subscription?.timer);
    this.subscription = undefined;
  }

  /** Polls for the running subscription, then again after a delay, one poll at a time. */
  private async poll(): Promise<void> {
    const { subscription } = this;
    if (subscription == null || subscription.polling || this.stopping > 0) {
      return;
    }
    subscription.polling = true;
    let delay = POLL_DELAY_IDLE_MS;
    let deliver: () => void;
    try {
      const snapshot = await NativeDashShielded.poll(this.alias);
      if (snapshot.status === 'SYNCING') {
        delay = POLL_DELAY_SYNCING_MS;
      }
      deliver = () => this.report(subscription, snapshot);
    } catch (error) {
      deliver = () => this.reportError(subscription, toDashShieldedError(error).message);
    }
    subscription.polling = false;
    if (this.stopping > 0) {
      return;
    }
    deliver();
    // A callback may have ended the subscription, or begun to stop the wallet.
    if (this.subscription === subscription && this.stopping === 0) {
      subscription.timer = setTimeout(() => this.poll(), delay);
    }
  }

  private report(subscription: Subscription, snapshot: NativePoll): void {
    const { callbacks } = subscription;
    // A failed sync pass arrives as the status `ERROR: <why>`. It is an error
    // to report, not a state: the scan goes on, so the wallet is still syncing.
    const failed = snapshot.status.startsWith('ERROR');
    const name = failed ? 'SYNCING' : (snapshot.status as SyncStatus);
    this.tell(subscription, 'failure', failed ? snapshot.status : '', () => {
      if (failed) {
        this.reportError(subscription, snapshot.status);
      }
    });
    this.tell(subscription, 'status', name, () => callbacks.onStatusChanged({ alias: this.alias, name }));

    const { availableCredits, totalCredits } = snapshot;
    this.tell(subscription, 'balance', `${availableCredits}/${totalCredits}`, () => callbacks.onBalanceChanged({
      availableCredits,
      totalCredits,
    }));

    this.tell(subscription, 'transactions', JSON.stringify(snapshot.transactions), () => callbacks
      .onTransactionsChanged({ transactions: snapshot.transactions.map(toTransaction) }));

    const { scanProgress, networkBlockHeight } = snapshot;
    this.tell(subscription, 'update', `${scanProgress}/${networkBlockHeight}`, () => callbacks.onUpdate({
      alias: this.alias,
      scanProgress,
      networkBlockHeight,
    }));
  }

  /**
   * Calls `deliver` when `value` differs from what the host was told last
   * about `what`. One host callback that throws stops neither the others nor
   * the polling, and is not taken as told.
   */
  private tell(subscription: Subscription, what: string, value: string, deliver: () => void): void {
    if (this.subscription !== subscription || subscription.told.get(what) === value) {
      return;
    }
    try {
      deliver();
      subscription.told.set(what, value);
    } catch (error) {
      this.reportError(subscription, `The ${what} callback failed: ${toDashShieldedError(error).message}`);
    }
  }

  private reportError(subscription: Subscription, message: string): void {
    if (this.subscription !== subscription) {
      return;
    }
    try {
      subscription.callbacks.onError({ alias: this.alias, level: 'error', message });
    } catch {
      // There is nobody left to tell.
    }
  }
}

/** Opens the wallet of `config` and returns its {@link Synchronizer}. */
export const makeSynchronizer = async (config: InitializerConfig): Promise<Synchronizer> => {
  const synchronizer = new Synchronizer(config.alias, config.network);
  await synchronizer.initialize(config);
  return synchronizer;
};
