use wasm_bindgen::prelude::wasm_bindgen;

/// The types behind `dpp::smart_contract` and its queries, written once for every form they
/// are read and written in.
#[wasm_bindgen(typescript_custom_section)]
const SMART_CONTRACT_TS: &str = r#"
/**
 * How a form writes identifiers, bytes, integers of 64 bits and a missing value.
 */
export interface ContractForm {
    id: unknown;
    bytes: unknown;
    long: unknown;
    none: unknown;
}

/** What the SDK takes: every form it understands. */
export interface ContractInput extends ContractForm {
    id: IdentifierLike;
    bytes: Uint8Array | string;
    long: bigint | number | string;
    none: undefined | null;
}

/** What the SDK returns: identifiers in base58. */
export interface ContractOutput extends ContractForm {
    id: string;
    bytes: Uint8Array;
    long: bigint;
    none: undefined;
}

/** What `toObject()` returns. */
export interface ContractObject extends ContractForm {
    id: Uint8Array;
    bytes: Uint8Array;
    long: bigint;
    none: undefined;
}

/** What `toJSON()` returns: identifiers in base58, bytes in base64. */
export interface ContractJSON extends ContractForm {
    id: string;
    bytes: string;
    long: number | string;
    none: null;
}

/** Something of value a contract can hold. */
export type ContractAsset<F extends ContractForm = ContractOutput> =
    | { $type: "credits" }
    | { $type: "token"; tokenId: F["id"] };

/** An amount of an asset. */
export interface ContractAmount<F extends ContractForm = ContractOutput> {
    asset: ContractAsset<F>;
    amount: F["long"];
}

/** A right the signer of a call gives the contract: to move up to this much to itself. */
export type ContractRight<F extends ContractForm = ContractOutput> = {
    $type: "pull";
    amount: ContractAmount<F>;
};

/** What the code of a contract may ask the network for. */
export type ContractCapability =
    | "readDocuments"
    | "writeDocuments"
    | "credits"
    | "tokens"
    | "issueTokens"
    | "callContracts"
    | "jobs"
    | "readPermissions"
    | "randomness"
    | "freeze";

/** What a contract takes with a call, or without one. */
export interface ContractDepositPolicy<F extends ContractForm = ContractOutput> {
    credits: boolean;
    tokens: "none" | "any" | { listed: Array<F["id"]> };
    bucket: string;
}

/** What makes one version of a contract: its modules, methods and predicates, and its policy. */
export interface ContractManifest<F extends ContractForm = ContractOutput> {
    $formatVersion: "0";
    abiVersion: number;
    modules: Array<{
        name: string;
        /** The SHA-256 of the module. */
        codeHash: F["bytes"];
        exports: string[];
        dependencies: string[];
    }>;
    methods: Array<{
        name: string;
        module: string;
        export: string;
        callers: { identities: boolean; contracts: boolean; jobs: boolean };
        deposits: ContractDepositPolicy<F>;
        whileFrozen: boolean;
    }>;
    predicates: Array<{
        documentType: string;
        action: "create" | "replace" | "delete" | "transfer" | "updatePrice" | "purchase";
        module: string;
        export: string;
        maxUnits: F["long"];
    }>;
    capabilities: ContractCapability[];
    policy: {
        update: "owner" | "ownerWithContractApproval" | "never";
        noticeMs: F["long"];
        receipts: "keep" | "discard" | { keepFor: F["long"] };
        deposits: ContractDepositPolicy<F>;
    };
}

/** What the evonodes can do to a contract, when more than two thirds of them back it. */
export type ContractNetworkAction<F extends ContractForm = ContractOutput> =
    | { $type: "freeze" }
    | { $type: "unfreeze" }
    | { $type: "wipe" }
    | {
          $type: "recoverTokens";
          recovery: {
              bucket: string;
              tokenId: F["id"];
              amount: F["long"];
              recipientId: F["id"];
          };
      };

/** What an identity can do with a contract that has code. */
export type SmartContractAction<F extends ContractForm = ContractInput> =
    | {
          $type: "call";
          method: string;
          version?: number | F["none"];
          /** The encoded arguments. */
          arguments: F["bytes"];
          deposits?: ContractAmount<F>[];
          rights?: ContractRight<F>[];
          maxUnits: F["long"];
          maxFee: F["long"];
      }
    | { $type: "storeCode"; modules: Array<F["bytes"]> }
    | { $type: "deploy"; manifest: ContractManifest<F>; modules?: Array<F["bytes"]> }
    | { $type: "cancelPendingVersion"; version: number }
    | { $type: "setVersionStatus"; version: number; status: "deprecated" | "unsupported" }
    | { $type: "cancelJob"; jobId: F["id"] }
    | { $type: "deposit"; bucket: string; amounts: ContractAmount<F>[] }
    | { $type: "proposeNetworkAction"; networkAction: ContractNetworkAction<F> };

/** Which versions of a contract run and wait, and whether its code may run at all. */
export interface ContractExecutionState<F extends ContractForm = ContractOutput> {
    $formatVersion: "0";
    /** The version new calls run. */
    activeVersion: number | F["none"];
    lastVersion: number;
    /** The version that waits for the evonodes, and then for its time to come. */
    pending:
        | {
              version: number;
              manifestHash: F["bytes"];
              deployedAtMs: F["long"];
              activatesAtMs: F["long"] | F["none"];
          }
        | F["none"];
    /** The longest notice the contract promised before it ends the support of a version. */
    noticeMs: F["long"];
    frozenByContract: boolean;
    frozenByNetwork: boolean;
    wiped: boolean;
    approvedManifest: F["bytes"] | F["none"];
}

/** One version of a contract. */
export interface ContractVersion<F extends ContractForm = ContractOutput> {
    $formatVersion: "0";
    manifest: ContractManifest<F>;
    deployedAtMs: F["long"];
    activatedAtMs: F["long"] | F["none"];
    /** Its owner warns against using it. */
    deprecated: boolean;
    /** The block time from which it can no longer be called. */
    unsupportedFromMs: F["long"] | F["none"];
}

/** What a method returned, or its hash when a receipt cannot hold it. */
export type ContractReturnedValue<F extends ContractForm = ContractOutput> =
    | { $type: "bytes"; bytes: F["bytes"] }
    | { $type: "hash"; length: number; sha256: F["bytes"] };

/** Why a call failed. */
export type ContractCallFailure<F extends ContractForm = ContractOutput> =
    | { $type: "outOfUnits" }
    | { $type: "outOfFee" }
    | { $type: "stackOverflow" }
    | { $type: "outOfMemory" }
    | { $type: "trapped" }
    /** The network refused something it asked for, which `$type` names. */
    | { $type: "request"; refusal: { $type: string } }
    /** The contract, or one it called, rejected the call. */
    | { $type: "rejected"; contractId: F["id"]; code: number; message: string }
    /** A rule every transaction goes by refused it, with this consensus error. */
    | { $type: "refused"; code: number }
    /** Every rule allowed what a scheduled call asked for, and Platform could not do it all the
     * same. */
    | { $type: "internal" };

/** What one call or run of a job did. */
export interface ContractReceipt<F extends ContractForm = ContractOutput> {
    $formatVersion: "0";
    invocation:
        | { $type: "transaction"; identityId: F["id"]; nonce: F["long"] }
        | { $type: "job"; jobId: F["id"]; run: F["long"]; attempt: number };
    version: number;
    method: string;
    outcome:
        | { $type: "succeeded"; returned: ContractReturnedValue<F> }
        | { $type: "failed"; failure: ContractCallFailure<F> };
    units: F["long"];
    fee: F["long"];
    blockHeight: F["long"];
    blockTimeMs: F["long"];
    coreBlockHeight: number;
    /** The block time it is deleted at. */
    expiresAtMs: F["long"] | F["none"];
}

/** A call a contract scheduled. */
export interface ContractJob<F extends ContractForm = ContractOutput> {
    $formatVersion: "0";
    targetContractId: F["id"];
    method: string;
    arguments: F["bytes"];
    plannedForMs: F["long"];
    dueAtMs: F["long"];
    periodMs: F["long"] | F["none"];
    payerBucket: string;
    maxFee: F["long"];
    onFailure:
        | "drop"
        | "skip"
        | { retry: { attempts: number; intervalMs: F["long"]; then: "drop" | "skip" } };
    cancelAuthority: F["id"] | F["none"];
    run: F["long"];
    attempts: number;
}

/** What the evonodes vote on about a contract. */
export type ContractPollSubject<F extends ContractForm = ContractOutput> =
    /** Whether the voter's node is ready to run this version. */
    | { $type: "versionReady"; version: number; manifestHash: F["bytes"] }
    /** Whether the network should act against the contract. */
    | {
          $type: "networkAction";
          proposerId: F["id"];
          nonce: F["long"];
          action: ContractNetworkAction<F>;
      };

/** A poll of the evonodes about a contract. */
export interface ContractPoll<F extends ContractForm = ContractOutput> {
    $formatVersion: "0";
    contractId: F["id"];
    subject: ContractPollSubject<F>;
    openedAtMs: F["long"];
    closesAtMs: F["long"] | F["none"];
    inFavour: number;
    outcome:
        | { $type: "open" }
        | { $type: "applied" }
        /** What was decided was no longer possible, for the reason `$type` names. */
        | { $type: "notApplicable"; obstacle: { $type: string; code?: number } }
        | { $type: "expired" };
}

/** One evonode's vote in a poll about a contract. */
export interface StoredContractVote {
    $formatVersion: "0";
    inFavour: boolean;
    /** How many times the evonode has voted in this poll. */
    changes: number;
}

/** What an action on a contract left. */
export type SmartContractActionOutcome<F extends ContractForm = ContractOutput> =
    | { $type: "called"; receiptId: F["id"]; receipt: ContractReceipt<F> | F["none"] }
    | { $type: "codeStored"; hashes: Array<F["bytes"]> }
    | { $type: "stateChanged"; state: ContractExecutionState<F> }
    | { $type: "versionChanged"; version: number; info: ContractVersion<F> }
    | { $type: "jobCancelled"; jobId: F["id"] }
    | {
          $type: "deposited";
          bucket: string;
          balances: { asset: ContractAsset<F>; balance: F["long"] }[];
      }
    | { $type: "actionProposed"; pollId: F["id"]; poll: ContractPoll<F> };
"#;
