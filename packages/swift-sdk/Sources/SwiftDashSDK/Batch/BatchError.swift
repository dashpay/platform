import Foundation

// MARK: - Intent

/// A batch that was signed: its attempts and what proofs established about
/// it, as Rust reports it beside a failure (and, from the wallet, beside a
/// success).
///
/// While `state` is `.unresolved` the batch may still execute, after a
/// timeout or a lost connection as much as after a refusal: its nonces stay
/// reserved, and its items must not be signed again, together or one by one.
/// Only a proof resolves it, unless `neverSent` holds: a batch that never
/// left the wallet cannot execute. Rust decides both, and `mayStillExecute`
/// is its answer.
public struct BatchIntent: Sendable, Equatable {
    /// The id of the first attempt, which names the intent.
    public let intentId: Data
    /// Every attempt signed for this intent, in signing order.
    public let attempts: [Attempt]
    public let state: State
    /// The wallet's own record beside the signed batch; `nil` from
    /// `SDK.executeBatch`, which keeps none.
    public let wallet: WalletRecord?
    /// Whether the batch may still execute, as Rust says: while it holds, its
    /// items must not be signed again. Beside a failure it is the answer on
    /// that failure, which can be `true` over a state that looks settled. It
    /// is never worked out here from `state`. `false` does not say that
    /// nothing executed: read `state`.
    public let mayStillExecute: Bool
    /// Whether Rust established that no attempt ever left the wallet
    /// (`BatchError.signedNotSent`), so that the batch cannot execute
    /// whatever `state` says. `false` whenever that is not established,
    /// which is read as possibly sent.
    public let neverSent: Bool

    /// One signed attempt of the batch.
    public struct Attempt: Sendable, Equatable {
        /// The transition id: the SHA-256 of the transaction bytes.
        public let id: Data
        public let form: Form

        /// Older records may contain only the id and form.
        public let transaction: Data?
        public let witness: Data?

        public init(id: Data, form: Form, transaction: Data? = nil, witness: Data? = nil) {
            self.transaction = transaction
            self.witness = witness
            self.id = id
            self.form = form
        }
    }

    /// The form an attempt was signed in.
    public enum Form: Sendable, Equatable {
        case split
        case legacy
        /// A form this SDK version does not know, by the name it came with.
        case other(String)
    }

    /// What proofs established about the batch.
    public enum State: Sendable, Equatable {
        /// Nothing proves what became of the batch: it may still execute.
        case unresolved
        /// A block holds the attempt `attemptId`, with the result `receipt`
        /// proves: code 0 executed, any other code a paid refusal.
        case included(attemptId: Data, receipt: VerifiedTransactionReceipt)
        /// The batch's first nonce on at least one of its contracts is proved
        /// consumed, so no attempt can be included any more. On which
        /// contract is not said, and which transition consumed it, this batch
        /// or another one of the signer, is not proved: whether the batch
        /// executed before is unknown.
        case firstNonceConsumed
        /// A state this SDK version does not model.
        case other(BatchOtherValue)
    }

    /// The nonces the wallet reserved for a batch, and what it knows of them.
    public struct WalletRecord: Sendable, Equatable {
        /// The identity that signed the batch.
        public let identityId: Identifier
        /// The contract of the batch's first item. Any inclusion of the batch
        /// consumes this contract's first reserved nonce.
        public let firstContract: Identifier
        /// Every nonce range the batch reserved.
        public let nonces: [NonceRange]
        /// The ranges the wallet still holds for it.
        public let heldNonces: [NonceRange]
        /// The nonces proved consumed.
        public let consumedNonces: [ConsumedNonce]
        /// Notes of the batch's bundle proved spent by another transaction.
        public let notesSpentElsewhere: [Data]
    }

    /// The consecutive nonces `first...last` of one contract.
    public struct NonceRange: Sendable, Equatable {
        public let contractId: Identifier
        public let first: UInt64
        public let last: UInt64
    }

    public struct ConsumedNonce: Sendable, Equatable {
        public let contractId: Identifier
        public let nonce: UInt64
    }

    /// A record made without Rust's answer reads as one that may still
    /// execute.
    public init(
        intentId: Data, attempts: [Attempt], state: State, wallet: WalletRecord? = nil,
        mayStillExecute: Bool = true, neverSent: Bool = false
    ) {
        self.intentId = intentId
        self.attempts = attempts
        self.state = state
        self.wallet = wallet
        self.mayStillExecute = mayStillExecute
        self.neverSent = neverSent
    }
}

// MARK: - Refusal

/// Platform refused the batch. What the receipt proves and what is only the
/// node's word are kept apart.
public struct BatchRefusal: Sendable, Equatable {
    /// The proof that a block holds the refused batch, with its non-zero
    /// code; `nil` for a refusal no block holds (an unpaid refusal), which
    /// proves nothing.
    public let receipt: VerifiedTransactionReceipt?
    /// Whether the receipt proves the refusal was included and paid for.
    public let provedIncludedPaid: Bool
    /// Why the batch was refused and at which item. No proof covers it, with
    /// or without a receipt.
    public let hint: NodeHint
    /// The verified state of the batch's keys around the receipt's block, as
    /// Rust read it beside the receipt (`BatchRefusal::state_around_block`):
    /// what they held at the block before (`before`) and at that block
    /// (`after`). It shows what the block changed in those keys, the other
    /// transitions of that block included; the cost of the batch alone is
    /// `receipt.gasUsed`. `nil` without a receipt and when the node sent no
    /// pair.
    public let stateAroundBlock: RefusalStateAroundBlock?

    /// The unproved account of a refusal: the node's report, or the SDK's own
    /// check when it refused the batch before sending it.
    public struct NodeHint: Sendable, Equatable {
        /// The rs-dpp consensus error code of the refusal.
        public let consensusCode: UInt32
        /// The code's family (`"basic"`, `"signature"`, `"fee"`, `"state"`),
        /// or `nil` when the node gave none this SDK names.
        public let consensusKind: String?
        public let message: String
        /// The refused item's position in the batch as signed; `nil` for a
        /// refusal of the batch as a whole.
        public let itemIndex: UInt32?
        /// Required and available credits when the refusal reports a balance shortfall.
        public let required: UInt64?
        public let found: UInt64?

        public let documentActionNotPermitted: DocumentActionNotPermitted?

        public init(
            consensusCode: UInt32, consensusKind: String?, message: String, itemIndex: UInt32?,
            documentActionNotPermitted: DocumentActionNotPermitted? = nil,
            required: UInt64? = nil, found: UInt64? = nil
        ) {
            self.documentActionNotPermitted = consensusCode == DocumentActionNotPermitted.consensusCode
                ? documentActionNotPermitted : nil
            self.consensusCode = consensusCode
            self.consensusKind = consensusKind
            self.message = message
            self.itemIndex = itemIndex
            self.required = required
            self.found = found
        }
    }

    public init(
        receipt: VerifiedTransactionReceipt?,
        provedIncludedPaid: Bool,
        hint: NodeHint,
        stateAroundBlock: RefusalStateAroundBlock? = nil
    ) {
        self.receipt = receipt
        self.provedIncludedPaid = provedIncludedPaid
        self.hint = hint
        self.stateAroundBlock = stateAroundBlock
    }
}

// MARK: - Error

/// Why a batch call failed. `executeBatch` throws one only for a native call
/// that failed or an input refused before it: a call that succeeded without an
/// outcome this SDK can read returns the reason (``WaitEvidenceError``).
///
/// Whether the items may be signed again is `mayStillExecute`'s to say,
/// never whether there is an `intent`. While it holds, the batch may have
/// been sent and may still execute, so its items must not be signed again
/// until a proof resolves it. That includes `.unreadableOutcome`, which
/// carries no intent because its output could not be read. `intent` is the
/// signed batch whenever this SDK read one, also for `.signedNotSent`,
/// whose batch never left the wallet and cannot execute. Nothing here
/// retries, and nothing sends the items separately: that would drop the
/// batch's all-or-nothing execution.
public enum BatchError: Error, Sendable, Equatable {
    /// The local fee floor or an unindexed admission check exceeds the
    /// signer's balance. A local shortfall has no signed `intent`.
    case insufficientBalance(required: UInt64, found: UInt64, intent: BatchIntent?)
    /// The node or local preflight refused the batch. If CheckTx identifies
    /// the first item whose running reserve exceeds the balance, the hint
    /// carries the consensus error code and message, `itemIndex`, `required`
    /// and `found`. A local refusal has no signed `intent`.
    case refused(BatchRefusal, intent: BatchIntent?)
    /// Platform refused the batch with `code`, without a consensus error this
    /// SDK could read. `message` and `itemIndex` are the node's unverified
    /// hint; `receipt` and `provedIncludedPaid` are proved, and so is
    /// `stateAroundBlock`, the state around the receipt's block as
    /// `BatchRefusal.stateAroundBlock` holds it.
    case missingDetail(
        code: UInt32,
        message: String,
        itemIndex: UInt32?,
        receipt: VerifiedTransactionReceipt?,
        provedIncludedPaid: Bool,
        intent: BatchIntent?,
        stateAroundBlock: RefusalStateAroundBlock? = nil
    )
    /// The call promised proved execution, which a batch's proof does not
    /// give.
    case executionNotProved(message: String, intent: BatchIntent?)
    /// The batch was signed, then the call failed without a typed refusal (a
    /// timeout, a lost connection, an answer that could not be verified). The
    /// batch may still execute: do not sign its items again.
    case unresolvedAfterSigning(underlyingMessage: String, intent: BatchIntent)
    /// The wallet signed the batch, then could not keep its record, so it
    /// sent nothing: Rust classified the failure as not sent. The batch
    /// cannot execute. `isRetryable` is whether the wallet allows signing its
    /// items again, under new nonces.
    case signedNotSent(underlyingMessage: String, intent: BatchIntent, isRetryable: Bool)
    /// The call failed before the batch was sent (an input refused, Platform
    /// could not be read, no key could sign): no item can execute.
    case sdkError(String)
    /// A call that failed, and whose report this SDK could not read or Rust
    /// could not hand back; or a stored batch's resolution or retry
    /// (`resolvePendingBatch`, `retryPendingBatch`) that succeeded with a
    /// record this SDK could not read. The batch may have executed: do not
    /// sign its items again until its state is read. An `executeBatch` whose
    /// native call succeeded never throws it.
    case unreadableOutcome(String)
    /// Resolving a stored batch
    /// (`ManagedPlatformWallet.resolvePendingBatch`) failed. The wallet's
    /// typed error says why: no durable store
    /// (`.pendingBatchStoreUnavailable`), no batch under that intent for that
    /// identity (`.pendingBatchNotFound`), records that could not be read
    /// (`.pendingBatchLookup`), a proof lookup, reconciliation or write that
    /// failed (`.pendingBatchResolution`, with the stored record as
    /// `intent`), a wallet that is not loaded, or an id that was not 32
    /// bytes, refused before Rust was called.
    ///
    /// The error's payment class is Rust's class of the submission that
    /// signed the batch, and Rust gives every failed resolution `.maybeSent`:
    /// a missing record does not establish that the batch did not execute,
    /// and neither does a record whose state looks settled.
    case resolutionFailed(PlatformWalletError, intent: BatchIntent?)

    /// The signed batch, when this SDK read one. `nil` does not prove that
    /// nothing was sent: `.unreadableOutcome` has no intent and may still
    /// execute, and a `.resolutionFailed` without a record establishes
    /// nothing either. Read `mayStillExecute` before signing the items again.
    public var intent: BatchIntent? {
        switch self {
        case .insufficientBalance(_, _, let intent),
             .refused(_, let intent),
             .missingDetail(_, _, _, _, _, let intent, _),
             .executionNotProved(_, let intent):
            return intent
        case .unresolvedAfterSigning(_, let intent),
             .signedNotSent(_, let intent, _):
            return intent
        case .resolutionFailed(_, let intent):
            return intent
        case .sdkError, .unreadableOutcome:
            return nil
        }
    }

    /// Whether the batch may still execute, so that its items must not be
    /// signed again. Rust decides, and its answer comes with the signed
    /// batch (`BatchIntent.mayStillExecute`). What is left here is the
    /// careful reading of a failure that brought no signed batch: an output
    /// this SDK could not read may hide one, and a failed resolution is about
    /// one, unless Rust classed it `.notSent`. A refusal Swift raised before
    /// calling Rust has no class and is read as possibly sent.
    public var mayStillExecute: Bool {
        if let intent { return intent.mayStillExecute }
        switch self {
        case .unreadableOutcome: return true
        case .resolutionFailed(let error, _): return error.delivery != .notSent
        default: return false
        }
    }
}

extension BatchError: LocalizedError {
    public var errorDescription: String? {
        let detail: String
        switch self {
        case let .insufficientBalance(required, found, _):
            detail = "Insufficient balance for the batch: required \(required) credits, found \(found)."
        case let .refused(refusal, _):
            let item = refusal.hint.itemIndex.map { " at item \($0)" } ?? ""
            let proved = refusal.provedIncludedPaid
                ? " The receipt proves it was included and paid (code \(refusal.receipt?.code ?? 0))."
                : ""
            detail = "Batch refused\(item) (unproved: \(refusal.hint.message), code \(refusal.hint.consensusCode)).\(proved)"
        case let .missingDetail(code, message, itemIndex, _, provedIncludedPaid, _, _):
            let item = itemIndex.map { " at item \($0)" } ?? ""
            let proved = provedIncludedPaid ? " The receipt proves it was included and paid." : ""
            detail = "Batch refused with code \(code)\(item) (node's report, unverified: \(message)).\(proved)"
        case let .executionNotProved(message, _):
            detail = "A batch's proof shows its affected state, not its execution: \(message)"
        case let .unresolvedAfterSigning(message, _):
            detail = "The batch was signed, then the call failed: \(message)"
        case let .signedNotSent(message, _, isRetryable):
            let again = isRetryable ? " Its items may be signed again." : ""
            detail = "The batch was signed but never sent, so it cannot execute: \(message)\(again)"
        case .sdkError(let message):
            detail = "The batch was not sent: \(message)"
        case .unreadableOutcome(let message):
            detail = "The batch's outcome could not be read and it may have executed: \(message)"
        case .resolutionFailed(let error, _):
            detail = "The stored batch could not be resolved: \(error.localizedDescription)"
        }
        guard mayStillExecute else { return detail }
        return detail + " It may still execute: do not sign its items again."
    }
}

// MARK: - Reading the native JSON

extension BatchIntent {
    /// A signed batch as both native calls write it: `{"intent_id",
    /// "attempts", "state", "may_still_execute", "never_sent"}`, with the
    /// wallet's fields beside them when the wallet wrote it. A record without
    /// Rust's two answers is refused. `requiringWalletRecord` also refuses
    /// one without the wallet's fields.
    init(_ o: BatchJSONObject, requiringWalletRecord: Bool = false) throws {
        let state = try readState(o.value("state"), path: "\(o.path).state")
        let wallet: WalletRecord? = requiringWalletRecord || !o.isNull("identity_id") ? try WalletRecord(o) : nil
        self.init(
            intentId: try o.hex("intent_id"),
            attempts: try o.objects("attempts").map { attempt in
                let form: Form
                switch try attempt.string("form") {
                case "split": form = .split
                case "legacy": form = .legacy
                case let name: form = .other(name)
                }
                return Attempt(
                    id: try attempt.hex("id"), form: form,
                    transaction: attempt.isNull("transaction") ? nil : try attempt.hex("transaction"),
                    witness: attempt.isNull("witness") ? nil : try attempt.hex("witness"))
            },
            state: state,
            wallet: wallet,
            mayStillExecute: try o.bool("may_still_execute"),
            neverSent: try o.bool("never_sent"))
    }
}

private func readState(_ value: BatchJSONValue, path: String) throws -> BatchIntent.State {
    let o = try BatchJSONObject(value, path: path)
    let type = try o.string("type")
    let tag = try o.uint16("tag")
    switch (tag, type) {
    case (0, "unresolved"):
        return .unresolved
    case (1, "included"):
        return .included(
            attemptId: try o.hex("attempt_id"),
            receipt: try VerifiedTransactionReceipt(o.object("receipt")))
    case (2, "first_nonce_consumed"):
        return .firstNonceConsumed
    default:
        return .other(BatchOtherValue(o, type: type, tag: tag))
    }
}

extension BatchIntent.WalletRecord {
    init(_ o: BatchJSONObject) throws {
        func ranges(_ key: String) throws -> [BatchIntent.NonceRange] {
            try o.objects(key).map {
                BatchIntent.NonceRange(
                    contractId: try $0.identifier("contract_id"),
                    first: try $0.uint64("first"),
                    last: try $0.uint64("last"))
            }
        }
        self.init(
            identityId: try o.identifier("identity_id"),
            firstContract: try o.identifier("first_contract"),
            nonces: try ranges("nonces"),
            heldNonces: try ranges("held_nonces"),
            consumedNonces: try o.objects("consumed_nonces").map {
                BatchIntent.ConsumedNonce(contractId: try $0.identifier("contract_id"), nonce: try $0.uint64("nonce"))
            },
            notesSpentElsewhere: try o.array("notes_spent_elsewhere").enumerated().map { index, note in
                guard case .string(let text) = note, let bytes = Data(hexString: text) else {
                    throw BatchJSONShapeError(description: "\(o.path).notes_spent_elsewhere[\(index)]: expected hex bytes")
                }
                return bytes
            })
    }
}

extension BatchError {
    /// The error of a failed native call: from its envelope `{"error",
    /// "intent"}` when it wrote one, otherwise from its error message alone.
    ///
    /// Both envelope keys must be present, each possibly null; an envelope
    /// missing one is unreadable, since it cannot show that nothing was
    /// signed. A typed refusal keeps its type. An envelope with no typed
    /// refusal (or one this SDK does not know) but a signed batch is
    /// `.signedNotSent` when Rust marked the batch `never_sent`, and
    /// `.unresolvedAfterSigning` otherwise. No envelope means nothing was
    /// sent, unless `payment`, Rust's class of the failure, says otherwise:
    /// then Rust could not hand the outcome back.
    init(nativeMessage: String, envelopeJSON: String?, payment: PlatformPaymentClass? = nil) {
        guard let envelopeJSON else {
            self = payment?.delivery == .maybeSent ? .unreadableOutcome(nativeMessage) : .sdkError(nativeMessage)
            return
        }
        do {
            self = try Self.read(envelopeJSON, nativeMessage: nativeMessage, payment: payment)
        } catch {
            self = .unreadableOutcome("\(nativeMessage) (error report unreadable: \(error))")
        }
    }

    private static func read(_ json: String, nativeMessage: String, payment: PlatformPaymentClass?) throws -> BatchError {
        let envelope = try BatchJSONObject(BatchJSONValue(json: json), path: "$")
        try envelope.requirePresent("error", "intent")
        let intent = try envelope.optionalObject("intent").map { try BatchIntent($0) }
        if intent == nil, payment?.delivery == .maybeSent {
            throw BatchJSONShapeError(description: "$.intent: null for a batch that may have been sent")
        }
        let typed: BatchError? = try envelope.optionalObject("error").flatMap { e in
            try typedError(e, intent: intent)
        }
        if let typed { return typed }
        guard let intent else { return .sdkError(nativeMessage) }
        if intent.neverSent {
            return .signedNotSent(
                underlyingMessage: nativeMessage, intent: intent, isRetryable: payment?.isRetryable ?? false)
        }
        return .unresolvedAfterSigning(underlyingMessage: nativeMessage, intent: intent)
    }

    /// The typed refusal `e` names, or `nil` for a type this SDK does not
    /// know.
    private static func typedError(_ e: BatchJSONObject, intent: BatchIntent?) throws -> BatchError? {
        switch (try e.uint16("tag"), try e.string("type")) {
        case (0, "insufficient_balance"):
            return .insufficientBalance(
                required: try e.uint64("required"),
                found: try e.uint64("found"),
                intent: intent)
        case (1, "refused"):
            let code = try e.uint32("consensus_code")
            // An unreadable optional hint must not obscure the receipt or the signed intent.
            let detail: DocumentActionNotPermitted?
            if code == DocumentActionNotPermitted.consensusCode,
               let json = try? e.value("consensus_detail").jsonString() {
                detail = DocumentActionNotPermitted(json: Data(json.utf8))
            } else {
                detail = nil
            }
            let refusal = BatchRefusal(
                receipt: try e.optionalObject("receipt").map(VerifiedTransactionReceipt.init),
                provedIncludedPaid: try e.bool("proved_included_paid"),
                hint: BatchRefusal.NodeHint(
                    consensusCode: code,
                    consensusKind: try e.optionalString("consensus_kind"),
                    message: try e.string("message"),
                    itemIndex: try e.optionalUInt32("item_index"),
                    documentActionNotPermitted: detail,
                    required: try? e.uint64("required"),
                    found: try? e.uint64("found")),
                stateAroundBlock: RefusalStateAroundBlock(batchRefusal: e))
            return .refused(refusal, intent: intent)
        case (2, "missing_detail"):
            return .missingDetail(
                code: try e.uint32("code"),
                message: try e.string("message"),
                itemIndex: try e.optionalUInt32("item_index"),
                receipt: try e.optionalObject("receipt").map(VerifiedTransactionReceipt.init),
                provedIncludedPaid: try e.bool("proved_included_paid"),
                intent: intent,
                stateAroundBlock: RefusalStateAroundBlock(batchRefusal: e))
        case (3, "execution_not_proved"):
            return .executionNotProved(message: try e.string("message"), intent: intent)
        default:
            return nil
        }
    }
}

// MARK: - Reading the wallet's stored batches

extension BatchIntent {
    /// The list `platform_wallet_batch_list_pending` returns: the wallet's
    /// records of the identity's unresolved batches, oldest first, each with
    /// the wallet's fields.
    static func decode(pendingJSON json: String) throws -> [BatchIntent] {
        guard case .array(let records) = try BatchJSONValue(json: json) else {
            throw BatchJSONShapeError(description: "$: expected an array")
        }
        return try records.enumerated().map { index, record in
            try BatchIntent(BatchJSONObject(record, path: "$[\(index)]"), requiringWalletRecord: true)
        }
    }

    /// The record `platform_wallet_batch_resolve_pending` returns on success,
    /// with the wallet's fields.
    static func decode(walletRecordJSON json: String) throws -> BatchIntent {
        try BatchIntent(BatchJSONObject(BatchJSONValue(json: json), path: "$"), requiringWalletRecord: true)
    }

    /// What `platform_wallet_batch_resolve_pending` returned: the updated
    /// record on success, otherwise the `BatchError` its failure reads as.
    /// A success whose record is missing or unreadable is
    /// `.unreadableOutcome`, which may still execute.
    static func resolved(_ result: PlatformWalletResult, recordJSON: String?, errorJSON: String?) throws -> BatchIntent {
        guard result.isSuccess else {
            throw BatchError(resolution: result, envelopeJSON: errorJSON)
        }
        guard let recordJSON else {
            throw BatchError.unreadableOutcome("the batch resolution succeeded but returned no record")
        }
        do {
            return try decode(walletRecordJSON: recordJSON)
        } catch {
            throw BatchError.unreadableOutcome("the batch resolution succeeded but its record could not be read: \(error)")
        }
    }
}

extension BatchError {
    /// The error of a failed `platform_wallet_batch_resolve_pending`:
    /// `.resolutionFailed` with the wallet's typed error, which keeps Rust's
    /// class, and the stored record when the call wrote its envelope
    /// `{"error": null, "intent": <record>}`. The envelope is read only for
    /// that record; one that is incomplete or unreadable makes the failure
    /// `.unreadableOutcome`, as for a batch call.
    init(resolution result: PlatformWalletResult, envelopeJSON: String?) {
        let underlying = PlatformWalletError(result: result)
        guard let envelopeJSON else {
            self = .resolutionFailed(underlying, intent: nil)
            return
        }
        let envelope = BatchError(nativeMessage: underlying.localizedDescription, envelopeJSON: envelopeJSON, payment: nil)
        if case .unreadableOutcome = envelope {
            self = envelope
        } else {
            self = .resolutionFailed(underlying, intent: envelope.intent)
        }
    }
}
