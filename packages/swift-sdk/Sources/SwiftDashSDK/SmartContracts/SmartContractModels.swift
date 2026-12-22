import Foundation

// MARK: - Contracts with code (protocol version 17)
//
// The types read from and written to the JSON the types of
// `dpp::smart_contract` define. Rust decides every value; these types only
// carry it. Identifiers are base58 strings, bytes base64 strings and times
// milliseconds since the Unix epoch.
// `packages/rs-dpp/src/smart_contract/golden.json` holds a sample of every
// shape, which the Kotlin SDK's types (`contracts/SmartContractModels.kt`)
// are tested against too.

/// Something of value a contract can hold.
public enum ContractAsset: Sendable, Equatable, Hashable {
    case credits
    case token(tokenId: String)
}

/// An amount of an asset.
public struct ContractAmount: Codable, Sendable, Equatable, Hashable {
    public let asset: ContractAsset
    @ContractJSONInteger public private(set) var amount: UInt64

    public init(asset: ContractAsset, amount: UInt64) {
        self.asset = asset
        self.amount = amount
    }
}

/// A right the signer of a call gives the contract.
public enum ContractRight: Sendable, Equatable, Hashable {
    /// To move up to this much of an asset from the signer to itself.
    case pull(ContractAmount)
}

/// A call of a contract's method.
public struct ContractCall: Encodable, Sendable, Equatable {
    public var method: String
    /// In the order the method takes them.
    /// ``BatchJSONValue/contractIdentifier(_:)`` and its siblings write what
    /// JSON has no value for.
    public var arguments: [BatchJSONValue]
    /// The most the call may cost in credits, beside its ``deposits``. The
    /// identity must hold it.
    public var maxFee: UInt64
    /// The most computation units it may use; `nil` allows as many as the
    /// network does.
    public var maxUnits: UInt64?
    /// The version to call, while it is supported; `nil` calls the active one.
    public var version: UInt32?
    /// What is given to the contract with the call.
    public var deposits: [ContractAmount]
    /// What the contract may take from the identity.
    public var rights: [ContractRight]

    public init(
        method: String,
        arguments: [BatchJSONValue] = [],
        maxFee: UInt64,
        maxUnits: UInt64? = nil,
        version: UInt32? = nil,
        deposits: [ContractAmount] = [],
        rights: [ContractRight] = []
    ) {
        self.method = method
        self.arguments = arguments
        self.maxFee = maxFee
        self.maxUnits = maxUnits
        self.version = version
        self.deposits = deposits
        self.rights = rights
    }
}

extension BatchJSONValue {
    /// The identifier `base58` as an argument of a contract call.
    public static func contractIdentifier(_ base58: String) -> BatchJSONValue {
        .object(["$identifier": .string(base58)])
    }

    /// Bytes as an argument of a contract call.
    public static func contractBytes(_ bytes: Data) -> BatchJSONValue {
        .object(["$bytes": .string(bytes.base64EncodedString())])
    }

    /// An integer of up to 128 bits, by its decimal digits, as an argument of
    /// a contract call.
    public static func contractInteger(digits: String) -> BatchJSONValue {
        .object(["$integer": .string(digits)])
    }

    /// A float as an argument of a contract call: a whole number would
    /// otherwise be an integer.
    public static func contractFloat(_ value: Double) -> BatchJSONValue {
        .object(["$float": .double(value)])
    }
}

/// What a call that succeeded left.
public struct ContractCallResult: Decodable, Sendable, Equatable {
    /// What the method returned; `nil` when no receipt tells, as the contract
    /// keeps none or the value is too long for one. Identifiers are base58
    /// strings, bytes base64, and an integer beyond 2^53 - 1 a string of
    /// digits.
    public let returned: BatchJSONValue?
    public let receiptId: String
    /// The call's receipt, for a contract that keeps them.
    public let receipt: ContractReceipt?
}

// MARK: - Manifest

/// What the code of a contract may ask the network for.
public enum ContractCapability: String, Codable, Sendable {
    case readDocuments, writeDocuments, credits, tokens, issueTokens
    case callContracts, jobs, readPermissions, randomness, freeze
}

/// What a contract takes with a call, or without one, and the bucket it goes
/// to.
public struct ContractDepositPolicy: Codable, Sendable, Equatable {
    public let credits: Bool
    public let tokens: ContractTokenDeposits
    public let bucket: String

    public init(credits: Bool, tokens: ContractTokenDeposits, bucket: String) {
        self.credits = credits
        self.tokens = tokens
        self.bucket = bucket
    }
}

/// The tokens a contract takes.
public enum ContractTokenDeposits: Sendable, Equatable {
    case none
    case any
    case listed(tokenIds: [String])
}

/// What makes one version of a contract: its modules, methods and predicates,
/// and its policy. `cargo dash-contract build` writes one as JSON, which this
/// type reads.
public struct ContractManifest: Codable, Sendable, Equatable {
    public let formatVersion: String
    public let abiVersion: UInt16
    public let modules: [Module]
    public let methods: [Method]
    public let predicates: [Predicate]
    public let capabilities: [ContractCapability]
    public let policy: Policy

    private enum CodingKeys: String, CodingKey {
        case formatVersion = "$formatVersion"
        case abiVersion, modules, methods, predicates, capabilities, policy
    }

    /// One WebAssembly module, by the SHA-256 of its bytes.
    public struct Module: Codable, Sendable, Equatable {
        public let name: String
        public let codeHash: String
        public let exports: [String]
        public let dependencies: [String]
    }

    /// A method, who may call it, and whether it runs while the contract
    /// froze itself.
    public struct Method: Codable, Sendable, Equatable {
        public let name: String
        public let module: String
        public let export: String
        public let callers: Callers
        public let deposits: ContractDepositPolicy
        public let whileFrozen: Bool
    }

    public struct Callers: Codable, Sendable, Equatable {
        public let identities: Bool
        public let contracts: Bool
        public let jobs: Bool
    }

    /// A function that decides whether documents of a type may be written.
    public struct Predicate: Codable, Sendable, Equatable {
        public let documentType: String
        public let action: DocumentAction
        public let module: String
        public let export: String
        @ContractJSONInteger public private(set) var maxUnits: UInt64
    }

    public enum DocumentAction: String, Codable, Sendable {
        case create, replace, delete, transfer, updatePrice, purchase
    }

    /// The rules a version runs under.
    public struct Policy: Codable, Sendable, Equatable {
        public let update: UpdatePolicy
        /// How long before a version changes the contract promises to
        /// announce it.
        @ContractJSONInteger public private(set) var noticeMs: UInt64
        public let receipts: ReceiptPolicy
        public let deposits: ContractDepositPolicy
    }

    /// Who may replace a version.
    public enum UpdatePolicy: String, Codable, Sendable {
        case owner, ownerWithContractApproval, never
    }

    /// Which receipts are kept, and for how long.
    public enum ReceiptPolicy: Sendable, Equatable {
        case keep
        case discard
        case keepFor(milliseconds: UInt64)
    }
}

// MARK: - Actions

/// What the evonodes can do to a contract, when more than two thirds of them
/// back it.
public enum ContractNetworkAction: Sendable, Equatable {
    /// Its code stops running until it is unfrozen.
    case freeze
    case unfreeze
    /// Its code never runs again, and what it held and its documents are
    /// removed.
    case wipe
    /// Moves tokens of another issuer out of a wiped contract.
    case recoverTokens(Recovery)

    public struct Recovery: Codable, Sendable, Equatable {
        public let bucket: String
        public let tokenId: String
        @ContractJSONInteger public private(set) var amount: UInt64
        public let recipientId: String

        public init(bucket: String, tokenId: String, amount: UInt64, recipientId: String) {
            self.bucket = bucket
            self.tokenId = tokenId
            self.amount = amount
            self.recipientId = recipientId
        }
    }
}

/// What the owner of a contract says about one of its versions.
public enum ContractVersionStatus: String, Codable, Sendable {
    /// It still runs, and its owner warns against using it.
    case deprecated
    /// It can no longer be called, once the notice the contract promised has
    /// passed.
    case unsupported
}

/// What an identity can do with a contract that has code, beside calling it
/// (``ContractCall``).
public enum SmartContractAction: Sendable, Equatable {
    /// Stores modules for a later ``deploy(manifest:modules:)``, when one
    /// transition cannot carry them all.
    case storeCode(modules: [Data])
    /// Deploys a version, which activates once the evonodes are ready to run
    /// it. `modules` are those of the manifest the contract has not stored
    /// yet.
    case deploy(manifest: ContractManifest, modules: [Data] = [])
    case cancelPendingVersion(version: UInt32)
    case setVersionStatus(version: UInt32, status: ContractVersionStatus)
    /// Cancels a scheduled call, as the identity it names as its cancel
    /// authority.
    case cancelJob(jobId: String)
    /// Gives the contract something without calling it.
    case deposit(bucket: String, amounts: [ContractAmount])
    /// Opens a poll of the evonodes about an action against the contract.
    /// Anybody may.
    case proposeNetworkAction(ContractNetworkAction)
}

// MARK: - State

/// Which versions of a contract run and wait, and whether its code may run at
/// all.
public struct ContractExecutionState: Decodable, Sendable, Equatable {
    public let formatVersion: String
    /// The version new calls run; `nil` until the first one activates.
    public let activeVersion: UInt32?
    public let lastVersion: UInt32
    public let pending: PendingContractVersion?
    /// The longest notice the contract promised.
    @ContractJSONInteger public private(set) var noticeMs: UInt64
    public let frozenByContract: Bool
    public let frozenByNetwork: Bool
    public let wiped: Bool
    /// The hash of the manifest the contract's code approved as its next
    /// version.
    public let approvedManifest: String?

    private enum CodingKeys: String, CodingKey {
        case formatVersion = "$formatVersion"
        case activeVersion, lastVersion, pending, noticeMs
        case frozenByContract, frozenByNetwork, wiped, approvedManifest
    }
}

/// The version that waits for the evonodes, and then for its time to come.
public struct PendingContractVersion: Decodable, Sendable, Equatable {
    public let version: UInt32
    public let manifestHash: String
    @ContractJSONInteger public private(set) var deployedAtMs: UInt64
    /// `nil` until enough evonodes are ready.
    @ContractJSONInteger public private(set) var activatesAtMs: UInt64?
}

/// One version of a contract.
public struct ContractVersion: Decodable, Sendable, Equatable {
    public let formatVersion: String
    public let manifest: ContractManifest
    @ContractJSONInteger public private(set) var deployedAtMs: UInt64
    @ContractJSONInteger public private(set) var activatedAtMs: UInt64?
    /// Its owner warns against using it.
    public let deprecated: Bool
    /// The block time from which it can no longer be called.
    @ContractJSONInteger public private(set) var unsupportedFromMs: UInt64?

    private enum CodingKeys: String, CodingKey {
        case formatVersion = "$formatVersion"
        case manifest, deployedAtMs, activatedAtMs, deprecated, unsupportedFromMs
    }
}

/// What one call or run of a job did.
public struct ContractReceipt: Decodable, Sendable, Equatable {
    public let formatVersion: String
    public let invocation: ContractInvocation
    /// The version that ran.
    public let version: UInt32
    public let method: String
    public let outcome: ContractCallOutcome
    /// The computation units it used.
    @ContractJSONInteger public private(set) var units: UInt64
    /// What it cost in credits, before the receipt itself was stored.
    @ContractJSONInteger public private(set) var fee: UInt64
    @ContractJSONInteger public private(set) var blockHeight: UInt64
    @ContractJSONInteger public private(set) var blockTimeMs: UInt64
    public let coreBlockHeight: UInt32
    /// The block time it is deleted at; `nil` keeps it until the contract
    /// deletes it.
    @ContractJSONInteger public private(set) var expiresAtMs: UInt64?

    private enum CodingKeys: String, CodingKey {
        case formatVersion = "$formatVersion"
        case invocation, version, method, outcome, units, fee
        case blockHeight, blockTimeMs, coreBlockHeight, expiresAtMs
    }
}

/// What started an invocation.
public enum ContractInvocation: Sendable, Equatable {
    case transaction(identityId: String, nonce: UInt64)
    /// Attempt `attempt` (from 1) at run `run` (from 0) of a scheduled call.
    case job(jobId: String, run: UInt64, attempt: UInt16)
}

/// How an invocation ended.
public enum ContractCallOutcome: Sendable, Equatable {
    case succeeded(ContractReturnedValue)
    /// Nothing it did was kept, and it was paid for.
    case failed(ContractCallFailure)
}

/// What a method returned, encoded (base64), or its hash when a receipt
/// cannot hold it.
public enum ContractReturnedValue: Sendable, Equatable {
    case bytes(String)
    case hash(length: UInt32, sha256: String)
}

/// Why a call failed.
public enum ContractCallFailure: Sendable, Equatable {
    case outOfUnits
    case outOfFee
    case stackOverflow
    case outOfMemory
    /// It panicked, or did something WebAssembly refuses.
    case trapped
    /// The network refused something it asked for.
    case request(ContractRefusal)
    /// The contract, or one it called, rejected the call with an error of its
    /// own.
    case rejected(contractId: String, code: UInt32, message: String)
    /// A rule every transaction goes by refused it, with this consensus
    /// error.
    case refused(code: UInt32)
    /// Every rule allowed what a scheduled call asked for, and Platform could
    /// not do it all the same.
    case `internal`
}

/// Why the network refused something: a name, and the consensus error where
/// one is the reason.
public struct ContractRefusal: Decodable, Sendable, Equatable {
    public let name: String
    public let code: UInt32?

    private enum CodingKeys: String, CodingKey {
        case name = "$type"
        case code
    }
}

/// A call a contract scheduled.
public struct ContractJob: Decodable, Sendable, Equatable {
    public let formatVersion: String
    public let targetContractId: String
    public let method: String
    /// The encoded arguments (base64).
    public let arguments: String
    /// The block time the current run is planned for.
    @ContractJSONInteger public private(set) var plannedForMs: UInt64
    /// The block time of the current run, or of its next attempt.
    @ContractJSONInteger public private(set) var dueAtMs: UInt64
    /// `nil` runs it once.
    @ContractJSONInteger public private(set) var periodMs: UInt64?
    /// The bucket of the contract that pays for each run.
    public let payerBucket: String
    @ContractJSONInteger public private(set) var maxFee: UInt64
    public let onFailure: ContractJobOnFailure
    /// The identity that may cancel it, beside the contract that scheduled it.
    public let cancelAuthority: String?
    /// How many runs came before the current one.
    @ContractJSONInteger public private(set) var run: UInt64
    /// How many attempts the current run has had.
    public let attempts: UInt16

    private enum CodingKeys: String, CodingKey {
        case formatVersion = "$formatVersion"
        case targetContractId, method, arguments, plannedForMs, dueAtMs, periodMs
        case payerBucket, maxFee, onFailure, cancelAuthority, run, attempts
    }
}

/// What becomes of a job whose run failed.
public enum ContractJobOnFailure: Sendable, Equatable {
    /// The job is removed.
    case drop
    /// The run is given up.
    case skip
    /// The run is tried again, `attempts` times at most with the first.
    case retry(attempts: UInt16, intervalMs: UInt64, then: AfterRetries)

    public enum AfterRetries: String, Decodable, Sendable {
        case drop, skip
    }
}

// MARK: - Polls

/// What the evonodes vote on about a contract.
public enum ContractPollSubject: Sendable, Equatable {
    /// Whether the voter's node is ready to run this version.
    case versionReady(version: UInt32, manifestHash: String)
    /// Whether the network should act against the contract.
    case networkAction(proposerId: String, nonce: UInt64, action: ContractNetworkAction)
}

/// Which polls a listing of the open ones holds.
public enum ContractPollKind: String, Codable, Sendable {
    case versionReady, networkAction
}

/// A poll of the evonodes about a contract.
public struct ContractPoll: Decodable, Sendable, Equatable {
    public let formatVersion: String
    public let contractId: String
    public let subject: ContractPollSubject
    @ContractJSONInteger public private(set) var openedAtMs: UInt64
    /// The block time it closes at without a decision; `nil` for one that
    /// stays open.
    @ContractJSONInteger public private(set) var closesAtMs: UInt64?
    public let inFavour: UInt32
    public let outcome: ContractPollOutcome

    private enum CodingKeys: String, CodingKey {
        case formatVersion = "$formatVersion"
        case contractId, subject, openedAtMs, closesAtMs, inFavour, outcome
    }
}

/// How a poll ended.
public enum ContractPollOutcome: Sendable, Equatable {
    case open
    case applied
    /// What was decided was no longer possible.
    case notApplicable(obstacle: ContractRefusal)
    case expired
}

/// An open poll, as the listing of the open ones has it: also where its next
/// page starts.
public struct OpenContractPoll: Codable, Sendable, Equatable {
    public let inFavour: UInt32
    public let pollId: String

    public init(inFavour: UInt32, pollId: String) {
        self.inFavour = inFavour
        self.pollId = pollId
    }
}

/// One evonode's vote in a poll about a contract.
public struct StoredContractVote: Decodable, Sendable, Equatable {
    public let formatVersion: String
    public let inFavour: Bool
    /// How many times the evonode has voted in this poll.
    public let changes: UInt16

    private enum CodingKeys: String, CodingKey {
        case formatVersion = "$formatVersion"
        case inFavour, changes
    }
}

// MARK: - Outcomes

/// What an action on a contract left, as its proof shows it.
public enum SmartContractActionOutcome: Sendable, Equatable {
    case called(receiptId: String, receipt: ContractReceipt?)
    case codeStored(hashes: [String])
    case stateChanged(ContractExecutionState)
    case versionChanged(version: UInt32, info: ContractVersion)
    case jobCancelled(jobId: String)
    case deposited(bucket: String, balances: [Balance])
    case actionProposed(pollId: String, poll: ContractPoll)

    /// How much of an asset a bucket holds.
    public struct Balance: Decodable, Sendable, Equatable {
        public let asset: ContractAsset
        @ContractJSONInteger public private(set) var balance: UInt64
    }
}
