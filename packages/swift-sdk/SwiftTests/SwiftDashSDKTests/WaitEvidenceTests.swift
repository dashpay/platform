import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// The evidence of a typed write's wait, as a `dash_sdk_*_with_wait_result`
/// call writes it to `wait_result_json_out`, and how a write's shared body
/// hands that out-parameter to C. The JSON is the shape the Rust tests of
/// `rs-sdk-ffi/src/wait_result/tests.rs` pin; nothing here reaches a network.
final class WaitEvidenceTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }
    private static func b58(_ byte: UInt8) -> String { id(byte).toBase58() }

    private static let identity: UInt8 = 4
    private static let otherIdentity: UInt8 = 6

    private static func metadataJSON(_ height: UInt64) -> String {
        """
        {"height": \(height), "core_chain_locked_height": 7, "epoch": 3, "time_ms": \(1_800_000_000_000 + height),
         "protocol_version": 16, "chain_id": "dash-test-1"}
        """
    }

    private static func metadata(_ height: UInt64) -> BatchResponseMetadata {
        BatchResponseMetadata(
            height: height, coreChainLockedHeight: 7, epoch: 3, timeMs: 1_800_000_000_000 + height,
            protocolVersion: 16, chainId: "dash-test-1")
    }

    private static let receiptJSON = #"{"block_height": 42, "code": 0, "gas_used": 123}"#
    private static let notInResponse = #"{"type": "not_in_response", "tag": 0}"#

    /// The evidence of a wait that executed at block 42, with `stateBeforeBlock`
    /// as what the keys held at block 41.
    private static func evidenceJSON(
        stateBeforeBlock: String = notInResponse,
        guarantee: String = #"{"type": "affected_state", "tag": 1}"#,
        executionProved: String = "true",
        ownerBalance: String = "1000",
        receipt: String = receiptJSON
    ) -> String {
        """
        {"guarantee": \(guarantee),
         "execution_proved": \(executionProved),
         "owner_balance": \(ownerBalance),
         "metadata": \(metadataJSON(42)),
         "receipt": \(receipt),
         "state_before_block": \(stateBeforeBlock)}
        """
    }

    /// The `state_before_block` of `json`, decoded with the rest of the evidence.
    private static func stateBeforeBlock(_ json: String) throws -> StateBeforeBlockVerification {
        try WaitEvidence.decode(json: evidenceJSON(stateBeforeBlock: json)).stateBeforeBlock
    }

    private static let evidence = WaitEvidence(
        guarantee: .affectedState,
        executionProved: true,
        ownerBalance: 1_000,
        metadata: metadata(42),
        receipt: VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 123),
        stateBeforeBlock: .notInResponse)

    // MARK: The evidence

    func testShouldReadTheWholeEvidenceOfAWait() throws {
        XCTAssertEqual(try WaitEvidence.decode(json: Self.evidenceJSON()), Self.evidence)
    }

    func testShouldReadAnEvidenceWithoutAReceiptOrAnOwnerBalance() throws {
        let unproved = try WaitEvidence.decode(json: Self.evidenceJSON(
            stateBeforeBlock: #"{"type": "not_readable", "tag": 1}"#,
            guarantee: #"{"type": "execution_proved", "tag": 0}"#,
            executionProved: "false",
            ownerBalance: "null",
            receipt: "null"))
        XCTAssertEqual(unproved, WaitEvidence(
            guarantee: .executionProved,
            executionProved: false,
            ownerBalance: nil,
            metadata: Self.metadata(42),
            receipt: nil,
            stateBeforeBlock: .notReadable))
    }

    // MARK: The state before the block, one shape per kind

    func testShouldReadTheStateBeforeABatchInTheShapeOfTheBatchOutcome() throws {
        let state = try Self.stateBeforeBlock("""
        {"type": "verified", "tag": 2,
         "items": [{"item_index": 0, "kind": {"type": "document_create", "tag": 0},
                    "entries": [{"key": {"type": "identity_credit_balance", "tag": 10, "identity_id": "\(Self.b58(Self.identity))"},
                                 "state": {"type": "absent", "tag": 1}}]}],
         "batch_entries": [],
         "owner_balance": 900,
         "metadata": \(Self.metadataJSON(41))}
        """)
        XCTAssertEqual(state, .verified(BatchStateBeforeBlock(
            items: [BatchItemResult(itemIndex: 0, kind: .documentCreate, entries: [StateEntry(
                key: .identityCreditBalance(identityId: Self.id(Self.identity)), state: .absent)])],
            batchEntries: [],
            ownerBalance: 900,
            metadata: Self.metadata(41))))
    }

    func testShouldReadTheStateBeforeACreditTransferAsBothBalances() throws {
        let state = try Self.stateBeforeBlock("""
        {"type": "verified_balance_transfer", "tag": 3,
         "sender": {"identity_id": "\(Self.b58(Self.identity))", "balance": 5000, "revision": null},
         "recipient": {"identity_id": "\(Self.b58(Self.otherIdentity))", "balance": null, "revision": null},
         "owner_balance": 900,
         "metadata": \(Self.metadataJSON(41))}
        """)
        XCTAssertEqual(state, .verifiedBalanceTransfer(
            sender: IdentityStateBeforeBlock(identityId: Self.id(Self.identity), balance: 5_000, revision: nil),
            recipient: IdentityStateBeforeBlock(identityId: Self.id(Self.otherIdentity), balance: nil, revision: nil),
            ownerBalance: 900,
            metadata: Self.metadata(41)))
    }

    func testShouldReadTheStateBeforeATopUpOrAWithdrawalAsTheIdentity() throws {
        let state = try Self.stateBeforeBlock("""
        {"type": "verified_identity", "tag": 4,
         "identity": {"identity_id": "\(Self.b58(Self.identity))", "balance": 18446744073709551615, "revision": 3},
         "owner_balance": null,
         "metadata": \(Self.metadataJSON(41))}
        """)
        XCTAssertEqual(state, .verifiedIdentity(
            IdentityStateBeforeBlock(identityId: Self.id(Self.identity), balance: UInt64.max, revision: 3),
            ownerBalance: nil,
            metadata: Self.metadata(41)))
    }

    func testShouldReadTheStateBeforeEveryOtherKindAsItsEntries() throws {
        // A P2PKH address in storage form: its type byte, then its hash.
        let address = Data([0]) + Data(repeating: 9, count: 20)
        let state = try Self.stateBeforeBlock("""
        {"type": "verified_entries", "tag": 5,
         "entries": [
           {"key": {"type": "address_balance", "tag": 12, "address": "\(address.toHexString())"},
            "state": {"type": "value", "tag": 0,
                      "value": {"type": "address_funds", "tag": 9, "nonce": 4, "balance": 18446744073709551615}}},
           {"key": {"type": "identity_revision", "tag": 11, "identity_id": "\(Self.b58(Self.identity))"},
            "state": {"type": "value", "tag": 0, "value": {"type": "revision", "tag": 8, "revision": 2}}},
           {"key": {"type": "credit_pool_nullifier", "tag": 13, "nullifier": "\(Self.id(7).toHexString())"},
            "state": {"type": "absent", "tag": 1}},
           {"key": {"type": "identity_credit_balance", "tag": 10, "identity_id": "\(Self.b58(Self.identity))"},
            "state": {"type": "value", "tag": 0, "value": {"type": "credits", "tag": 1, "credits": 10}}}
         ],
         "owner_balance": 900,
         "metadata": \(Self.metadataJSON(41))}
        """)
        XCTAssertEqual(state, .verifiedEntries([
            StateEntry(key: .addressBalance(address: address),
                       state: .value(.addressFunds(nonce: 4, balance: UInt64.max))),
            StateEntry(key: .identityRevision(identityId: Self.id(Self.identity)), state: .value(.revision(2))),
            StateEntry(key: .creditPoolNullifier(nullifier: Self.id(7)), state: .absent),
            StateEntry(key: .identityCreditBalance(identityId: Self.id(Self.identity)), state: .value(.credits(10))),
        ], ownerBalance: 900, metadata: Self.metadata(41)))
    }

    func testShouldReadTheStateBeforeAnIdentityCreateAsItsKeysAbsent() throws {
        // A create names keys that did not exist before its block, so the
        // state before is those keys, each absent, not a whole identity.
        let evidence = try WaitEvidence.decode(json: Self.evidenceJSON(stateBeforeBlock: """
        {"type": "verified_entries", "tag": 5,
         "entries": [
           {"key": {"type": "identity_credit_balance", "tag": 10, "identity_id": "\(Self.b58(Self.identity))"},
            "state": {"type": "absent", "tag": 1}},
           {"key": {"type": "identity_revision", "tag": 11, "identity_id": "\(Self.b58(Self.identity))"},
            "state": {"type": "absent", "tag": 1}},
           {"key": {"type": "other", "tag": 255, "path": ["20", "\(Self.id(Self.identity).toHexString())"], "key": "01"},
            "state": {"type": "absent", "tag": 1}}
         ],
         "owner_balance": null,
         "metadata": \(Self.metadataJSON(41))}
        """))
        XCTAssertEqual(evidence.stateBeforeBlock, .verifiedEntries([
            StateEntry(key: .identityCreditBalance(identityId: Self.id(Self.identity)), state: .absent),
            StateEntry(key: .identityRevision(identityId: Self.id(Self.identity)), state: .absent),
            StateEntry(
                key: .other(BatchOtherValue(type: "other", tag: 255, fields: [
                    "path": ["20", .string(Self.id(Self.identity).toHexString())], "key": "01",
                ])),
                state: .absent),
        ], ownerBalance: nil, metadata: Self.metadata(41)))
        // The rest of the evidence reads as for any other write.
        XCTAssertEqual(evidence.metadata.height, 42)
        XCTAssertEqual(evidence.receipt, VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 123))
    }

    func testShouldReadAStateBeforeTheBlockOfAnUnknownShapeAsOther() throws {
        // Rust's own `other` (tag 255) keeps its debug form.
        XCTAssertEqual(
            try Self.stateBeforeBlock(#"{"type": "other", "tag": 255, "debug": "VerifiedTokenBalanceAbsence(..)"}"#),
            .other(BatchOtherValue(type: "other", tag: 255, fields: ["debug": "VerifiedTokenBalanceAbsence(..)"])))
        // A shape a newer Rust side adds arrives as `other` with its data.
        XCTAssertEqual(
            try Self.stateBeforeBlock(#"{"type": "verified_pool", "tag": 6, "n": 1}"#),
            .other(BatchOtherValue(type: "verified_pool", tag: 6, fields: ["n": 1])))
        // A known name under a tag it never had is not that shape.
        XCTAssertEqual(
            try Self.stateBeforeBlock(#"{"type": "verified_entries", "tag": 9}"#),
            .other(BatchOtherValue(type: "verified_entries", tag: 9, fields: [:])))
    }

    // MARK: Refusals

    func testShouldRefuseAnEvidenceMissingAField() {
        let whole = Self.evidenceJSON()
        let fields = [
            #""guarantee": {"type": "affected_state", "tag": 1},"#,
            #""execution_proved": true,"#,
            #""metadata": \#(Self.metadataJSON(42)),"#,
            #","# + "\n" + #" "state_before_block": \#(Self.notInResponse)"#,
        ]
        for field in fields {
            XCTAssertTrue(whole.contains(field), field)
            let missing = whole.replacingOccurrences(of: field, with: "")
            XCTAssertThrowsError(try WaitEvidence.decode(json: missing), "without \(field)")
        }

        // A verified shape without its own parts is refused, not read as other.
        let withoutRecipient = """
        {"type": "verified_balance_transfer", "tag": 3,
         "sender": {"identity_id": "\(Self.b58(Self.identity))", "balance": 1, "revision": null},
         "owner_balance": null, "metadata": \(Self.metadataJSON(41))}
        """
        let withoutIdentity = #"{"type": "verified_identity", "tag": 4, "owner_balance": null, "metadata": \#(Self.metadataJSON(41))}"#
        let withoutEntries = #"{"type": "verified_entries", "tag": 5, "owner_balance": null, "metadata": \#(Self.metadataJSON(41))}"#
        let withoutMetadata = #"{"type": "verified_entries", "tag": 5, "entries": [], "owner_balance": null}"#
        for state in [withoutRecipient, withoutIdentity, withoutEntries, withoutMetadata] {
            XCTAssertThrowsError(try Self.stateBeforeBlock(state), state)
        }

        // Not an object, or not JSON at all.
        for json in ["[]", "null", "{", ""] {
            XCTAssertThrowsError(try WaitEvidence.decode(json: json), json)
        }
    }

    func testShouldReadTheStringACallWroteAndRefuseNoString() throws {
        // `read` is what a write calls after its C call succeeded: it reads
        // the string and leaves freeing it to the caller.
        let text = try XCTUnwrap(strdup(Self.evidenceJSON()))
        defer { free(text) }
        XCTAssertEqual(try WaitEvidence.read(text), Self.evidence)
        XCTAssertEqual(String(cString: text), Self.evidenceJSON(), "the string is read, not changed")

        // A successful call always writes it: none, or one that does not
        // read, is an answer this SDK cannot read.
        for pointer in [nil, strdup("{")] {
            defer { free(pointer) }
            XCTAssertThrowsError(try WaitEvidence.read(pointer)) { error in
                guard case .serializationError = error as? SDKError else {
                    return XCTFail("expected a serialization error, got \(error)")
                }
            }
        }
    }

    // MARK: The typed result

    func testShouldCompareTypedWaitResultsByTheirValueAndTheirEvidence() throws {
        let unproved = try WaitEvidence.decode(json: Self.evidenceJSON(executionProved: "false", receipt: "null"))
        XCTAssertNotEqual(unproved, Self.evidence)

        let result = TypedWaitResult(value: 7, evidence: Self.evidence)
        XCTAssertEqual(result, TypedWaitResult(value: 7, evidence: Self.evidence))
        XCTAssertNotEqual(result, TypedWaitResult(value: 8, evidence: Self.evidence), "another value")
        XCTAssertNotEqual(result, TypedWaitResult(value: 7, evidence: unproved), "other evidence")
        XCTAssertEqual(result.value, 7)
        XCTAssertEqual(result.evidence.receipt?.blockHeight, 42)
    }

    // MARK: Handing the out-parameter to C

    func testShouldPassNoSlotForThePlainFormAndTheSlotForTheEvidenceForm() throws {
        var json: UnsafeMutablePointer<CChar>?

        // The plain form: the C function gets a null `wait_result_json_out`,
        // and its evidence reads as nothing, written or not.
        XCTAssertFalse(WaitEvidenceRequest.discard.wanted)
        XCTAssertTrue(WaitEvidenceRequest.discard.passing(&json) { $0 == nil })
        XCTAssertNil(json)
        XCTAssertNoThrow(try WaitEvidenceRequest.discard.read(nil))

        // The evidence form: the C function gets `json`'s address and what it
        // writes there is what is read. Here Swift owns the string.
        let text = try XCTUnwrap(strdup(Self.evidenceJSON()))
        defer { free(text) }
        XCTAssertTrue(WaitEvidenceRequest.keep.wanted)
        let wrote = WaitEvidenceRequest.keep.passing(&json) { out -> Bool in
            guard let out else { return false }
            XCTAssertNil(out.pointee, "the slot starts null")
            out.pointee = text
            return true
        }
        XCTAssertTrue(wrote)
        XCTAssertEqual(json, text)
        XCTAssertEqual(try WaitEvidenceRequest.keep.read(json), Self.evidence)
        XCTAssertThrowsError(try WaitEvidenceRequest.keep.read(nil), "a success always writes it")

        // A result carries the value beside the evidence, or the read's error.
        let paired = try WaitEvidenceRequest.keep.result("value", json).get()
        XCTAssertEqual(paired.value, "value")
        XCTAssertEqual(paired.evidence, Self.evidence)
        XCTAssertThrowsError(try WaitEvidenceRequest.keep.result("value", nil).get())
        XCTAssertEqual(try WaitEvidenceRequest.discard.result("value", nil).get().value, "value")
    }

    /// `documentTransfer` and `documentTransferWithWaitResult` share one body
    /// that calls this C twin and throws whatever error it returns, with no
    /// classification of its own: Rust settles a duplicate broadcast by waiting
    /// for the same transition. Both forms of the call refuse the same inputs
    /// with the same error, and the evidence form writes nothing.
    func testShouldFailTheDocumentTransferAlikeInBothForms() {
        func refusal(wanted: Bool) -> (code: DashSDKErrorCode?, message: String) {
            var json: UnsafeMutablePointer<CChar>?
            let result = withUnsafeMutablePointer(to: &json) { slot in
                dash_sdk_document_transfer_to_identity_and_wait_with_wait_result(
                    nil, nil, nil, nil, nil, nil, nil, nil, nil, nil, wanted ? slot : nil)
            }
            XCTAssertNil(json, "a failed call writes no evidence")
            guard let error = result.error else {
                XCTFail("a null SDK handle is refused")
                return (nil, "")
            }
            defer { dash_sdk_error_free(error) }
            return (error.pointee.code, String(cString: error.pointee.message))
        }
        let plain = refusal(wanted: false)
        let withEvidence = refusal(wanted: true)
        XCTAssertEqual(plain.code, withEvidence.code)
        XCTAssertEqual(plain.message, withEvidence.message)
    }

    /// The C contract itself, through a real twin: a failed call leaves
    /// `wait_result_json_out` null, and a null out-parameter is the plain
    /// form. A null SDK handle fails before anything reaches a network.
    func testShouldLeaveTheEvidenceNullWhenTheTwinFails() {
        let proTxHash = [UInt8](repeating: 1, count: 32)
        let key = [UInt8](repeating: 2, count: 32)
        for wanted in [true, false] {
            var json: UnsafeMutablePointer<CChar>?
            let result = withUnsafeMutablePointer(to: &json) { slot in
                "assetLockRefund".withCString { switchName in
                    dash_sdk_emergency_switch_vote_with_wait_result(
                        nil, switchName, true, proTxHash, key, Network.testnet.ffiValue, wanted ? slot : nil)
                }
            }
            XCTAssertNotNil(result.error, "a null SDK handle is refused")
            XCTAssertNil(json, "a failed call writes no evidence")
            dash_sdk_error_free(result.error)
        }
    }
}
