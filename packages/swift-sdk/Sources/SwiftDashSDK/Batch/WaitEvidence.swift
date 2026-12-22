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

    /// Reads the evidence a successful `dash_sdk_*_with_wait_result` call
    /// wrote to its output. The caller still owns `pointer` and frees it with
    /// `dash_sdk_string_free`. A successful call always writes it, so a null
    /// output is an answer this SDK cannot read.
    static func read(_ pointer: UnsafeMutablePointer<CChar>?) throws -> WaitEvidence {
        guard let pointer else {
            throw SDKError.serializationError("the call succeeded but wrote no wait evidence")
        }
        do {
            return try decode(json: String(cString: pointer))
        } catch {
            throw SDKError.serializationError("the wait evidence could not be read: \(error)")
        }
    }
}

/// A typed write's value with the evidence of its wait, as Rust's
/// `TypedWaitResult` returns it. Each `...WithWaitResult` write returns one.
public struct TypedWaitResult<Value> {
    /// What the write's plain form returns.
    public let value: Value
    /// What Rust verified beside it.
    public let evidence: WaitEvidence

    public init(value: Value, evidence: WaitEvidence) {
        self.value = value
        self.evidence = evidence
    }
}

extension TypedWaitResult: Sendable where Value: Sendable {}
extension TypedWaitResult: Equatable where Value: Equatable {}
