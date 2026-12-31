/**
 * The public types. Names follow EdgeApp/dash-shielded-native (MIT), which
 * this package started from, so a host written against that module keeps its
 * types.
 */

/** `devnet:<name>` opens a devnet through the node given as `defaultHost`. */
export type Network = 'mainnet' | 'testnet' | `devnet:${string}`;

export interface ViewingKeySet {
  /** The full viewing key of the first shielded account, as hex. */
  fullViewingKey: string;
}

export interface InitializerConfig {
  network: Network;
  /** The wallet's mnemonic phrase. */
  mnemonicSeed?: string;
  /** The wallet's 64-byte seed as 128 hex digits, in place of `mnemonicSeed`. */
  seedHex?: string;
  account: number;
  /** Names the open wallet in every later call, and its folder on disk. */
  alias: string;
  /** The one node of a devnet. Mainnet and testnet use the SDK's own node list. */
  defaultHost: string;
  defaultPort: number;
}

export interface ProposeTransferOpts {
  toAddress: string;
  /** Whole credits, as a decimal string. */
  amountCredits: string;
  /** Up to 32 bytes of UTF-8 text. */
  memo?: string;
}

export interface CreateTransferOpts {
  proposalId: string;
  mnemonicSeed: string;
}

export interface ProposalSuccess {
  proposalId: string;
  /** The fee the transfer pays for the notes the wallet would spend now. */
  feeCredits: string;
}

export interface SpendSuccess {
  /** The id the history lists the transfer under. */
  txid: string;
  amountCredits: string;
  feeCredits: string;
  toAddress: string;
}

/** A shielded transfer whose outcome is not known. A field the wallet cannot read is absent. */
export interface UnresolvedTransfer {
  account: number;
  /** The id the history lists the transfer under. */
  txid: string;
  toAddress?: string;
  amountCredits?: string;
  feeCredits?: string;
  startedAtSeconds?: number;
}

/**
 * What holds the wallet's transfers. While `transfers` is not empty or `unreadable` is true,
 * `createTransfer` rejects with `NOT_SENT`.
 */
export interface TransferHold {
  transfers: UnresolvedTransfer[];
  /** A saved transfer does not read back, so what it pays is not known. */
  unreadable: boolean;
}

export interface BalanceEvent {
  availableCredits: string;
  totalCredits: string;
}

export type SyncStatus = 'STOPPED' | 'SYNCING' | 'SYNCED';

export interface StatusEvent {
  alias: string;
  name: SyncStatus;
}

export interface ShieldedTransaction {
  /** The id of the history entry, as hex. */
  txid: string;
  /** Absent when unknown: an entry restored by a scan carries no date. */
  blockTimeInSeconds?: number;
  /** Absent until the entry is seen in a block. */
  minedHeight?: number;
  /** `SELF` is a move within the wallet. */
  direction: 'IN' | 'OUT' | 'SELF';
  value: string;
  fee?: string;
  /** The destination of an outgoing entry: a shielded, Platform or Core chain address. */
  toAddress?: string;
  memos: string[];
  /**
   * Only `CONFIRMED` is a payment that happened. `UNKNOWN`: the wallet gave up finding out, so
   * it may have.
   */
  status: 'PENDING' | 'CONFIRMED' | 'FAILED' | 'UNKNOWN';
}

export interface TransactionEvent {
  transactions: ShieldedTransaction[];
}

export interface UpdateEvent {
  alias: string;
  /** 0 to 100: the share of the sync pass's commitments already in the wallet's tree. */
  scanProgress: number;
  networkBlockHeight: number;
}

export interface ErrorEvent {
  alias: string;
  level: 'critical' | 'error';
  message: string;
}

export interface SynchronizerCallbacks {
  onBalanceChanged: (balance: BalanceEvent) => void;
  onStatusChanged: (status: StatusEvent) => void;
  onTransactionsChanged: (transactions: TransactionEvent) => void;
  onUpdate: (event: UpdateEvent) => void;
  onError: (error: ErrorEvent) => void;
}

export interface Addresses {
  shieldedAddress: string;
}
