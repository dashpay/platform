import Foundation

/// The evidence of a typed write's wait: what Rust established beside the
/// value the write returns, as a `dash_sdk_*_with_wait_result` call writes it
/// to `wait_result_json_out`. Rust verifies the proofs and the receipt; the
/// metadata's `epoch` is reported by the node and is not covered by the quorum
/// signature. This type only carries it.
public struct WaitEvidence: Sendable, Equatable {
    /// What the proof of the write's value establishes.
    public let guarantee: ProofGuarantee
    /// Whether the write's execution is proved: the proof binds it, or a
    /// verified receipt reports code 0.
    public let executionProved: Bool
    /// The owner's credit balance at `metadata`'s block, when the proof
    /// carries it.
    public let ownerBalance: UInt64?
    /// The block the proof of the write's value authenticates.
    public let metadata: BatchResponseMetadata
    /// The receipt that proves the block holding the transition and its
    /// result code, or `nil` when the node sent none.
    public let receipt: VerifiedTransactionReceipt?
    /// What the transition's keys held at the block before `metadata`'s,
    /// when the node proved it.
    public let stateBeforeBlock: StateBeforeBlockVerification

    public init(
        guarantee: ProofGuarantee,
        executionProved: Bool,
        ownerBalance: UInt64?,
        metadata: BatchResponseMetadata,
        receipt: VerifiedTransactionReceipt?,
        stateBeforeBlock: StateBeforeBlockVerification
    ) {
        self.guarantee = guarantee
        self.executionProved = executionProved
        self.ownerBalance = ownerBalance
        self.metadata = metadata
        self.receipt = receipt
        self.stateBeforeBlock = stateBeforeBlock
    }

    init(_ o: BatchJSONObject) throws {
        self.init(
            guarantee: try ProofGuarantee(json: o.value("guarantee"), path: "\(o.path).guarantee"),
            executionProved: try o.bool("execution_proved"),
            ownerBalance: try o.optionalUInt64("owner_balance"),
            metadata: try BatchResponseMetadata(o.object("metadata")),
            receipt: try o.optionalObject("receipt").map(VerifiedTransactionReceipt.init),
            stateBeforeBlock: try StateBeforeBlockVerification(
                json: o.value("state_before_block"), path: "\(o.path).state_before_block"))
    }

    /// The evidence in the JSON a `dash_sdk_*_with_wait_result` call writes.
    public static func decode(json: String) throws -> WaitEvidence {
        try WaitEvidence(BatchJSONObject(BatchJSONValue(json: json), path: "wait_result"))
    }

    /// The evidence a successful `dash_sdk_*_with_wait_result` call wrote to
    /// its output, or why there is none to read
    /// (``WaitEvidenceError/read(_:decode:)``). Never throws: the call's result
    /// alone says that the write succeeded. The caller still owns `pointer`
    /// and frees it with `dash_sdk_string_free`.
    static func read(_ pointer: UnsafeMutablePointer<CChar>?) -> Result<WaitEvidence, WaitEvidenceError> {
        WaitEvidenceError.read(pointer, decode: decode(json:))
    }
}

/// Why a write that succeeded hands out no evidence of its wait: an SDK write
/// (``TypedWaitResult``) or a wallet write (`WalletWriteResult`, whose name for
/// this type is `WalletWriteEvidenceError`). The write's value stands either
/// way: the call's result reported success, and that is never taken back for
/// its evidence. Both cases are a fault of this SDK or of Rust, not of the
/// write.
///
/// It also says why a successful atomic batch (`SDK.executeBatch`,
/// `ManagedPlatformWallet.executeBatch`) hands out no outcome. That batch was
/// sent and nothing refused it, so its items must never be signed again; only
/// its outcome could not be read here.
public enum WaitEvidenceError: Error, Sendable, Equatable {
    /// The call succeeded and wrote no evidence, or a batch no outcome. Rust
    /// writes one for every successful call, so this is a bug on the Rust
    /// side, which logs a write's missing evidence.
    case notWritten
    /// The call succeeded and wrote evidence, or a batch an outcome, this SDK
    /// version cannot read: not the object the contract describes. What did
    /// not read, and where.
    case unreadable(String)

    /// The evidence a successful `*_with_wait_result` call wrote to `pointer`,
    /// for SDK and wallet writes alike: ``read(text:decode:)`` of its text, or
    /// of none for a null `pointer`. `pointer` is not freed.
    static func read<Evidence>(
        _ pointer: UnsafeMutablePointer<CChar>?,
        decode: (String) throws -> Evidence
    ) -> Result<Evidence, WaitEvidenceError> {
        read(text: pointer.map { String(cString: $0) }, decode: decode)
    }

    /// The one reader of what a successful call wrote, a write's evidence and
    /// a batch's outcome alike: `decode` of `text`, `.notWritten` for no
    /// `text`, `.unreadable` with `decode`'s error for text `decode` refuses.
    /// Never throws, so reading cannot fail the call.
    static func read<Evidence>(
        text: String?,
        decode: (String) throws -> Evidence
    ) -> Result<Evidence, WaitEvidenceError> {
        guard let text else { return .failure(.notWritten) }
        do {
            return .success(try decode(text))
        } catch {
            return .failure(.unreadable(String(describing: error)))
        }
    }
}

/// A typed write's value with the evidence of its wait (Rust's
/// `TypedWaitResult`). Each SDK `...WithWaitResult` write whose plain form
/// returns a value returns one; one whose plain form returns nothing returns
/// its `evidence` alone.
///
/// A returned result means the write succeeded, and `value` is what the plain
/// form returns. The evidence is read apart from it: `.success` holds what
/// Rust verified, and `.failure` says why there is none to read
/// (``WaitEvidenceError``: not written, or unreadable with what did not read).
/// The value stands either way, so a failure here is no reason to send the
/// write again. A thrown error is the plain form's.
public struct TypedWaitResult<Value> {
    /// What the write's plain form returns.
    public let value: Value
    /// What Rust verified beside it, or why the call handed out none.
    public let evidence: Result<WaitEvidence, WaitEvidenceError>

    public init(value: Value, evidence: Result<WaitEvidence, WaitEvidenceError>) {
        self.value = value
        self.evidence = evidence
    }
}

extension TypedWaitResult: Sendable where Value: Sendable {}
extension TypedWaitResult: Equatable where Value: Equatable {}
