/**
 * Turbo Module spec of the native module `DashShielded`. Codegen generates
 * the Objective-C++ protocol `NativeDashShieldedSpec` and the Java base class
 * `org.dashfoundation.shielded.reactnative.NativeDashShieldedSpec`, which
 * `ios/DashShielded.mm` and `DashShieldedModule.kt` implement over
 * `libdashshielded` (`packages/rs-shielded-wallet-ffi`).
 *
 * Amounts are decimal strings of credits. Every promise rejects with one of
 * the codes `errors.ts` reads: `NOT_SENT`, `NOT_SENT_RETRYABLE` and
 * `MAYBE_SENT` from a call that spends, `SHIELDED_ERROR` otherwise.
 */
import type { TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `Addresses`. */
export type NativeAddresses = {
  shieldedAddress: string;
};

/** Plain shape of `ShieldedTransaction`. */
export type NativeTransaction = {
  txid: string;
  blockTimeInSeconds: number | null;
  minedHeight: number | null;
  direction: string;
  value: string;
  fee: string | null;
  toAddress: string | null;
  memos: string[];
  status: string;
};

/** What one `poll` returns: sync state, balance and history. */
export type NativePoll = {
  alias: string;
  status: string;
  scanProgress: number;
  networkBlockHeight: number;
  availableCredits: string;
  totalCredits: string;
  transactions: NativeTransaction[];
};

/** Plain shape of `ProposalSuccess`. */
export type NativeProposal = {
  proposalId: string;
  feeCredits: string;
};

/** Plain shape of `SpendSuccess`. */
export type NativeSpend = {
  txid: string;
  amountCredits: string;
  feeCredits: string;
  toAddress: string;
};

/** Plain shape of `UnresolvedTransfer`. */
export type NativeUnresolvedTransfer = {
  account: number;
  txid: string;
  toAddress: string | null;
  amountCredits: string | null;
  feeCredits: string | null;
  startedAtSeconds: number | null;
};

/** Plain shape of `TransferHold`. */
export type NativeTransferHold = {
  transfers: NativeUnresolvedTransfer[];
  unreadable: boolean;
};

export interface Spec extends TurboModule {
  initialize(
    mnemonicSeed: string,
    account: number,
    alias: string,
    network: string,
    defaultHost: string,
    defaultPort: number,
  ): Promise<void>;
  stop(alias: string): Promise<string>;
  startSync(alias: string): Promise<void>;
  stopSync(alias: string): Promise<void>;
  deriveShieldedAddress(alias: string): Promise<NativeAddresses>;
  platformReceiveAddress(alias: string, account: number): Promise<string>;
  poll(alias: string): Promise<NativePoll>;
  proposeTransfer(
    alias: string,
    amountCredits: string,
    toAddress: string,
    memo: string | null,
  ): Promise<NativeProposal>;
  createTransfer(alias: string, proposalId: string, mnemonicSeed: string): Promise<NativeSpend>;
  transferHold(alias: string): Promise<NativeTransferHold>;
  releaseTransferHold(
    alias: string,
    account: number,
    txid: string,
    acknowledgePossibleExecution: boolean,
  ): Promise<void>;
  releaseUnreadableTransferHold(alias: string, acknowledgePossibleExecution: boolean): Promise<void>;
  unshield(
    alias: string,
    toAddress: string,
    amountCredits: string,
    mnemonicSeed: string,
  ): Promise<string>;
  shieldedWithdraw(
    alias: string,
    toCoreAddress: string,
    amountCredits: string,
    coreFeePerByte: number,
    mnemonicSeed: string,
  ): Promise<string>;
  isValidAddress(address: string, network: string): Promise<boolean>;
  deriveViewingKey(mnemonicSeed: string, network: string): Promise<string>;
  deriveShieldedAddressFromSeed(
    mnemonicSeed: string,
    network: string,
    account: number,
  ): Promise<string>;
  warmUpProver(): Promise<void>;
  isProverReady(): Promise<boolean>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashShielded');
