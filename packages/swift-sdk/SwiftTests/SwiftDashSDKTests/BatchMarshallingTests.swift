import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// The Swift side of an atomic batch: the items go to Rust as one tagged
/// JSON list, and the outcome comes back in two parts or as a typed error
/// with the signed batch beside it. Everything is decoded from the JSON the
/// two native calls write; nothing here signs or sends.
final class BatchMarshallingTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }
    private static func b58(_ byte: UInt8) -> String { id(byte).toBase58() }
    private static func hex(_ byte: UInt8) -> String { id(byte).toHexString() }

    private static let owner = b58(1)
    private static let contract = b58(3)
    private static let token = b58(5)

    // MARK: Fixtures in the shape the native calls write

    private static let metadataJSON = """
    {"height": 42, "core_chain_locked_height": 1000, "epoch": 7, "time_ms": 1700000000000,
     "protocol_version": 16, "chain_id": "dash-test-1"}
    """

    private static let notInResponse = #"{"type": "not_in_response", "tag": 0}"#

    private static func outcomeJSON(receipt: String, stateBeforeBlock: String = notInResponse) -> String {
        """
        {
          "items": [
            {"item_index": 0, "kind": {"type": "token_mint", "tag": 9},
             "entries": [{"key": {"type": "token_balance", "tag": 2, "token_id": "\(token)", "identity_id": "\(owner)"},
                        "state": {"type": "value", "tag": 0,
                                  "value": {"type": "token_amount", "tag": 2, "amount": 100}}}]},
            {"item_index": 1, "kind": {"type": "document_create", "tag": 0},
             "entries": [
               {"key": {"type": "index_only", "tag": 1, "contract_id": "\(contract)", "document_type": "note",
                        "path": ["0102"], "key": "ff"},
                "state": {"type": "commitment", "tag": 2, "stored": "\(hex(6))", "matches_item": false}},
               {"key": {"type": "document", "tag": 0, "contract_id": "\(contract)", "document_type": "note",
                        "document_id": "\(b58(9))", "contested": false},
                "state": {"type": "absent", "tag": 1}}]},
            {"item_index": 2, "kind": {"type": "token_set_price_for_direct_purchase", "tag": 18},
             "entries": [{"key": {"type": "token_direct_purchase_price", "tag": 5, "token_id": "\(token)"},
                        "state": {"type": "value", "tag": 0,
                                  "value": {"type": "token_pricing_schedule", "tag": 4,
                                            "pricing": {"type": "set_prices", "tag": 1,
                                                        "prices": [{"amount": 10, "price": 1000}]}}}}]}
          ],
          "batch_entries": [
            {"key": {"type": "identity_credit_balance", "tag": 10, "identity_id": "\(owner)"},
             "state": {"type": "value", "tag": 0, "value": {"type": "credits", "tag": 1, "credits": 18446744073709551615}}}
          ],
          "guarantee": {"type": "affected_state", "tag": 1},
          "owner_balance": 18446744073709551615,
          "metadata": \(metadataJSON),
          "receipt": \(receipt),
          "state_before_block": \(stateBeforeBlock)
        }
        """
    }

    private static let receiptJSON = #"{"block_height": 42, "code": 0, "gas_used": 123}"#

    private static func intentJSON(
        state: String, wallet: Bool = false, attempts: Int = 2, mayStillExecute: Bool = true, neverSent: Bool = false
    ) -> String {
        let walletFields = wallet ? """
        , "identity_id": "\(owner)",
          "first_contract": "\(contract)",
          "nonces": [{"contract_id": "\(contract)", "first": 4, "last": 6}],
          "held_nonces": [{"contract_id": "\(contract)", "first": 4, "last": 6}],
          "consumed_nonces": [],
          "notes_spent_elsewhere": ["\(hex(8))"]
        """ : ""
        let signed = [#"{"id": "\#(hex(2))", "form": "split"}"#, #"{"id": "\#(hex(4))", "form": "legacy"}"#]
        return """
        {"intent_id": "\(hex(2))",
         "attempts": [\(signed.prefix(attempts).joined(separator: ", "))],
         "state": \(state), "may_still_execute": \(mayStillExecute), "never_sent": \(neverSent)\(walletFields)}
        """
    }

    private static let unresolved = #"{"type": "unresolved", "tag": 0}"#

    private static func envelope(error: String, intent: String) -> String {
        #"{"error": \#(error), "intent": \#(intent)}"#
    }

    /// What `BatchExecution.run` returns for a native call that succeeded and
    /// wrote `json`.
    private static func succeeded(
        _ shape: BatchExecution.ResultShape, writing json: String?
    ) throws -> Result<BatchResult, WaitEvidenceError> {
        try BatchExecution.run([], shape: shape) { _ in
            BatchNativeOutput(succeeded: true, resultJSON: json, errorMessage: "", errorJSON: nil)
        }
    }

    /// Asserts that `outcome` is `.unreadable` with a reason naming `part`.
    private func assertUnreadable(
        _ outcome: Result<BatchResult, WaitEvidenceError>, naming part: String, _ message: String = "",
        file: StaticString = #filePath, line: UInt = #line
    ) {
        guard case .failure(.unreadable(let reason)) = outcome else {
            return XCTFail("expected an unreadable outcome, got \(outcome). \(message)", file: file, line: line)
        }
        XCTAssertTrue(reason.contains(part), "\(reason) does not name \(part). \(message)", file: file, line: line)
    }

    // MARK: Results

    func testShouldRoundTripOpaquePairsAndTheNativeId() throws {
        let tx = Data([255, 0, 128])
        let bytes = Data([0, 255, 1])
        let pair = try TransitionPair(transaction: tx, witness: bytes)
        XCTAssertEqual(pair.transaction, tx)
        XCTAssertEqual(pair.witness, bytes)
        XCTAssertEqual(pair.id.toHexString(), "ef192b7af54e943f206ab27075ec1805384c972c9959fc5820f1fa7d5268fcef")
        for witness in [nil, Data()] {
            let pruned = try TransitionPair(transaction: tx, witness: witness)
            XCTAssertNil(pruned.witness)
            XCTAssertEqual(pruned.id, pair.id)
        }
    }

    func testShouldReadStoredPairsAndOlderAttempts() throws {
        let json = Self.intentJSON(state: Self.unresolved, wallet: true)
            .replacingOccurrences(of: #""form": "split""#, with: #""form": "split", "transaction": "ff00", "witness": "0080""#)
        let record = try BatchIntent.decode(walletRecordJSON: json)
        XCTAssertEqual(record.attempts.first?.transaction, Data([255, 0]))
        XCTAssertEqual(record.attempts.first?.witness, Data([0, 128]))
        XCTAssertEqual(record.attempts.first?.id, Self.id(2))
        XCTAssertNil(record.attempts.last?.transaction)
        XCTAssertNil(record.attempts.last?.witness)

        let outcome = Self.outcomeJSON(receipt: Self.receiptJSON)
        let success = try BatchResult.decode(sdkJSON: #"\#(outcome.dropLast()), "intent": \#(json)}"#)
        XCTAssertEqual(success.intent?.attempts, record.attempts)
    }

    func testShouldDeliverAKindTheSdkDoesNotModelAsOther() throws {
        let json = """
        {
          "items": [
            {"item_index": 0, "kind": {"type": "other", "tag": 255, "wire_tag": 42},
             "entries": [{"key": {"type": "other", "tag": 255, "path": ["aa"], "key": "bb"},
                        "state": {"type": "value", "tag": 0,
                                  "value": {"type": "other", "tag": 255, "wire_tag": 7, "bytes": "cc"}}}]},
            {"item_index": 1, "kind": {"type": "future_kind", "tag": 99, "detail": {"a": [1, 2]}},
             "entries": [{"key": {"type": "future_key", "tag": 42, "blob": "01"},
                        "state": {"type": "future_state", "tag": 3}},
                       {"key": {"type": "token_info", "tag": 3, "token_id": "\(Self.token)", "identity_id": "\(Self.owner)"},
                        "state": {"type": "value", "tag": 0, "value": {"type": "future_value", "tag": 12, "n": 5}}}]},
            {"item_index": 2, "kind": {"type": "token_mint", "tag": 77},
             "entries": [{"key": {"type": "group_action_signer", "tag": 8, "contract_id": "\(Self.contract)",
                                "group_position": 0, "action_id": "\(Self.b58(7))",
                                "status": {"type": "paused", "tag": 9}, "signer_id": "\(Self.owner)"},
                        "state": {"type": "other", "tag": 255, "bytes": "dd"}}]}
          ],
          "batch_entries": [],
          "guarantee": {"type": "future_guarantee", "tag": 5},
          "owner_balance": null,
          "metadata": \(Self.metadataJSON),
          "receipt": null,
          "state_before_block": {"type": "future_before", "tag": 3, "n": 1}
        }
        """
        let result = try BatchResult.decode(sdkJSON: json)

        // Rust's own `other` (tag 255) keeps its tag and its fields.
        XCTAssertEqual(result.items[0].kind, .other(BatchOtherValue(type: "other", tag: 255, fields: ["wire_tag": 42])))
        XCTAssertEqual(result.items[0].entries[0].key,
                       .other(BatchOtherValue(type: "other", tag: 255, fields: ["path": ["aa"], "key": "bb"])))
        XCTAssertEqual(result.items[0].entries[0].state,
                       .value(.other(BatchOtherValue(type: "other", tag: 255, fields: ["wire_tag": 7, "bytes": "cc"]))))
        XCTAssertEqual(result.items[2].entries[0].state, .other(BatchOtherValue(type: "other", tag: 255, fields: ["bytes": "dd"])))

        // A type a newer Rust side adds arrives as `other` too, with its name,
        // tag and data, and nothing fails to decode.
        XCTAssertEqual(result.items[1].kind,
                       .other(BatchOtherValue(type: "future_kind", tag: 99, fields: ["detail": ["a": [1, 2]]])))
        XCTAssertEqual(result.items[1].entries[0].key, .other(BatchOtherValue(type: "future_key", tag: 42, fields: ["blob": "01"])))
        XCTAssertEqual(result.items[1].entries[0].state, .other(BatchOtherValue(type: "future_state", tag: 3, fields: [:])))
        XCTAssertEqual(result.items[1].entries[1].state,
                       .value(.other(BatchOtherValue(type: "future_value", tag: 12, fields: ["n": 5]))))
        XCTAssertEqual(result.guarantee, .other(BatchOtherValue(type: "future_guarantee", tag: 5, fields: [:])))
        XCTAssertEqual(result.stateBeforeBlock, .other(BatchOtherValue(type: "future_before", tag: 3, fields: ["n": 1])))

        // A known name under a tag it never had is not that kind.
        XCTAssertEqual(result.items[2].kind, .other(BatchOtherValue(type: "token_mint", tag: 77, fields: [:])))
        guard case .groupActionSigner(_, _, _, let status, _) = result.items[2].entries[0].key else {
            return XCTFail("expected a group action signer key, got \(result.items[2].entries[0].key)")
        }
        XCTAssertEqual(status, .other(BatchOtherValue(type: "paused", tag: 9, fields: [:])))
        XCTAssertNil(result.ownerBalance)
    }

    func testShouldReturnTheOutcomeInTwoParts() throws {
        let proved = try BatchResult.decode(sdkJSON: Self.outcomeJSON(receipt: Self.receiptJSON))

        // The final state: one result per item, in wire order, each with its
        // kind and entries; nothing split into documents and tokens.
        XCTAssertEqual(proved.items.map(\.itemIndex), [0, 1, 2])
        XCTAssertEqual(proved.items.map(\.kind), [.tokenMint, .documentCreate, .tokenSetPriceForDirectPurchase])
        XCTAssertEqual(proved.items[0].entries, [StateEntry(
            key: .tokenBalance(tokenId: Self.id(5), identityId: Self.id(1)),
            state: .value(.tokenAmount(100)))])
        XCTAssertEqual(proved.items[1].entries, [
            StateEntry(
                key: .indexOnly(contractId: Self.id(3), documentType: "note", path: [Data([1, 2])], key: Data([0xff])),
                state: .commitment(stored: Self.id(6), matchesItem: false)),
            StateEntry(
                key: .document(contractId: Self.id(3), documentType: "note", documentId: Self.id(9), contested: false),
                state: .absent),
        ])
        XCTAssertEqual(proved.items[2].entries[0].state, .value(.tokenPricingSchedule(.setPrices([
            TokenPriceTier(minimumAmount: 10, pricePerToken: 1000),
        ]))))
        XCTAssertEqual(proved.batchEntries, [StateEntry(
            key: .identityCreditBalance(identityId: Self.id(1)),
            state: .value(.credits(UInt64.max)))])
        XCTAssertEqual(proved.guarantee, .affectedState)
        XCTAssertEqual(proved.ownerBalance, UInt64.max)
        XCTAssertEqual(proved.metadata, BatchResponseMetadata(
            height: 42, coreChainLockedHeight: 1000, epoch: 7, timeMs: 1_700_000_000_000,
            protocolVersion: 16, chainId: "dash-test-1"))

        // The execution, a part of its own.
        XCTAssertEqual(proved.receipt, VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 123))
        XCTAssertNil(proved.intent, "older SDK outcomes omit the intent")

        // An answer without a receipt says so, and keeps the final state as it is.
        let unproved = try BatchResult.decode(sdkJSON: Self.outcomeJSON(receipt: "null"))
        XCTAssertNil(unproved.receipt)
        XCTAssertEqual(unproved.items, proved.items)
        XCTAssertEqual(unproved.batchEntries, proved.batchEntries)
        XCTAssertEqual(unproved.guarantee, .affectedState)
        XCTAssertEqual(unproved.ownerBalance, proved.ownerBalance)
        XCTAssertEqual(unproved.metadata, proved.metadata)

        // The wallet's call returns its record beside the outcome.
        let included = """
        {"type": "included", "tag": 1, "attempt_id": "\(Self.hex(2))", "receipt": \(Self.receiptJSON)}
        """
        let wallet = try BatchResult.decode(walletJSON: """
        {"result": \(Self.outcomeJSON(receipt: Self.receiptJSON)),
         "intent": \(Self.intentJSON(state: included, wallet: true, mayStillExecute: false))}
        """)
        XCTAssertEqual(wallet.items, proved.items)
        XCTAssertEqual(wallet.receipt, proved.receipt)
        let intent = try XCTUnwrap(wallet.intent)
        XCTAssertEqual(intent.state, .included(attemptId: Self.id(2), receipt: VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 123)))
        XCTAssertFalse(intent.mayStillExecute)
        XCTAssertEqual(intent.wallet?.identityId, Self.id(1))
        XCTAssertEqual(intent.wallet?.firstContract, Self.id(3))
        XCTAssertEqual(intent.wallet?.heldNonces, [BatchIntent.NonceRange(contractId: Self.id(3), first: 4, last: 6)])
        XCTAssertEqual(intent.wallet?.notesSpentElsewhere, [Self.id(8)])
    }

    func testShouldReadTheStateBeforeTheBlockBesideTheOutcome() throws {
        let verified = """
        {"type": "verified", "tag": 2,
         "items": [{"item_index": 0, "kind": {"type": "token_mint", "tag": 9},
                    "entries": [{"key": {"type": "token_balance", "tag": 2, "token_id": "\(Self.token)", "identity_id": "\(Self.owner)"},
                                 "state": {"type": "absent", "tag": 1}}]}],
         "batch_entries": [{"key": {"type": "identity_credit_balance", "tag": 10, "identity_id": "\(Self.owner)"},
                            "state": {"type": "value", "tag": 0, "value": {"type": "credits", "tag": 1, "credits": 7}}}],
         "owner_balance": 7,
         "metadata": {"height": 41, "core_chain_locked_height": 1000, "epoch": 7, "time_ms": 1699999999000,
                      "protocol_version": 16, "chain_id": "dash-test-1"}}
        """
        let result = try BatchResult.decode(sdkJSON: Self.outcomeJSON(receipt: Self.receiptJSON, stateBeforeBlock: verified))
        XCTAssertEqual(result.stateBeforeBlock, .verified(BatchStateBeforeBlock(
            items: [BatchItemResult(itemIndex: 0, kind: .tokenMint, entries: [StateEntry(
                key: .tokenBalance(tokenId: Self.id(5), identityId: Self.id(1)), state: .absent)])],
            batchEntries: [StateEntry(key: .identityCreditBalance(identityId: Self.id(1)), state: .value(.credits(7)))],
            ownerBalance: 7,
            metadata: BatchResponseMetadata(
                height: 41, coreChainLockedHeight: 1000, epoch: 7, timeMs: 1_699_999_999_000,
                protocolVersion: 16, chainId: "dash-test-1"))))
        // The outcome's own final state is unchanged beside it.
        XCTAssertEqual(result.metadata.height, 42)
        XCTAssertEqual(result.ownerBalance, UInt64.max)

        // Missing or unread: ordinary results, said as such.
        XCTAssertEqual(try BatchResult.decode(sdkJSON: Self.outcomeJSON(receipt: "null")).stateBeforeBlock, .notInResponse)
        let unread = Self.outcomeJSON(receipt: "null", stateBeforeBlock: #"{"type": "not_readable", "tag": 1}"#)
        XCTAssertEqual(try BatchResult.decode(sdkJSON: unread).stateBeforeBlock, .notReadable)

        // Rust's own `other` keeps its debug form; a known name under another tag is not that case.
        let other = Self.outcomeJSON(receipt: "null", stateBeforeBlock: #"{"type": "other", "tag": 255, "debug": "x"}"#)
        XCTAssertEqual(try BatchResult.decode(sdkJSON: other).stateBeforeBlock,
                       .other(BatchOtherValue(type: "other", tag: 255, fields: ["debug": "x"])))
        let renamed = Self.outcomeJSON(receipt: "null", stateBeforeBlock: #"{"type": "verified", "tag": 7}"#)
        XCTAssertEqual(try BatchResult.decode(sdkJSON: renamed).stateBeforeBlock,
                       .other(BatchOtherValue(type: "verified", tag: 7, fields: [:])))

        // The wallet's envelope carries it the same way.
        let wallet = try BatchResult.decode(walletJSON: """
        {"result": \(Self.outcomeJSON(receipt: Self.receiptJSON, stateBeforeBlock: verified)),
         "intent": \(Self.intentJSON(state: Self.unresolved, wallet: true))}
        """)
        XCTAssertEqual(wallet.stateBeforeBlock, result.stateBeforeBlock)
    }

    func testShouldSayThatAnOutcomeWithoutItsStateBeforeTheBlockDoesNotRead() throws {
        let missing = Self.outcomeJSON(receipt: "null")
            .replacingOccurrences(of: #","# + "\n" + #"  "state_before_block": \#(Self.notInResponse)"#, with: "")
        XCTAssertFalse(missing.contains("state_before_block"))
        assertUnreadable(try Self.succeeded(.outcome, writing: missing), naming: "state_before_block")
    }

    func testShouldSayThatAWalletSuccessWithoutItsRecordDoesNotRead() throws {
        let outcome = Self.outcomeJSON(receipt: Self.receiptJSON)
        let withoutIdentity = Self.intentJSON(state: Self.unresolved, wallet: true)
            .replacingOccurrences(of: #""identity_id": "\#(Self.owner)","#, with: "")
        let withoutFirstContract = Self.intentJSON(state: Self.unresolved, wallet: true)
            .replacingOccurrences(of: #""first_contract": "\#(Self.contract)","#, with: "")
        // The wallet's success carries its record of the batch; without it, or
        // with a record missing the wallet's fields, the batch's attempts and
        // nonces cannot be reconciled, so the outcome does not read. The reason
        // names what is missing.
        let records: [(String?, String)] = [
            (nil, "intent"),
            ("null", "intent"),
            (Self.intentJSON(state: Self.unresolved), "identity_id"),
            (withoutIdentity, "identity_id"),
            (withoutFirstContract, "first_contract"),
        ]
        for (intent, part) in records {
            let json = intent.map { #"{"result": \#(outcome), "intent": \#($0)}"# } ?? #"{"result": \#(outcome)}"#
            assertUnreadable(
                try Self.succeeded(.walletEnvelope, writing: json), naming: part, intent ?? "no intent")
        }
    }

    func testShouldReadANegativeGasUsedAndAGroupSignerPowerWithoutATotal() throws {
        let receipt = try VerifiedTransactionReceipt(BatchJSONObject(
            BatchJSONValue(json: #"{"block_height": 1, "code": 10431, "gas_used": -5}"#), path: "r"))
        XCTAssertEqual(receipt.gasUsed, -5)
        let power = try StateValue(json: BatchJSONValue(json: #"""
        {"type": "group_signer_power", "tag": 5, "member_power": 3, "total_power": null}
        """#), path: "v")
        XCTAssertEqual(power, .groupSignerPower(memberPower: 3, totalPower: nil))
    }

    func testShouldReadIdentityRevisionAddressAndCreditPoolKeysAndTheirValues() throws {
        func key(_ json: String) throws -> StateKey { try StateKey(json: BatchJSONValue(json: json), path: "k") }
        func value(_ json: String) throws -> StateValue { try StateValue(json: BatchJSONValue(json: json), path: "v") }
        let address = Data([0]) + Data(repeating: 9, count: 20)

        XCTAssertEqual(try key(#"{"type": "identity_revision", "tag": 11, "identity_id": "\#(Self.owner)"}"#),
                       .identityRevision(identityId: Self.id(1)))
        XCTAssertEqual(try key(#"{"type": "address_balance", "tag": 12, "address": "\#(address.toHexString())"}"#),
                       .addressBalance(address: address))
        XCTAssertEqual(try key(#"{"type": "credit_pool_nullifier", "tag": 13, "nullifier": "\#(Self.hex(7))"}"#),
                       .creditPoolNullifier(nullifier: Self.id(7)))
        XCTAssertEqual(try value(#"{"type": "revision", "tag": 8, "revision": 2}"#), .revision(2))
        XCTAssertEqual(try value(#"{"type": "address_funds", "tag": 9, "nonce": 4, "balance": 18446744073709551615}"#),
                       .addressFunds(nonce: 4, balance: UInt64.max))

        // Each in a batch outcome's own entries, read the same way.
        let outcome = Self.outcomeJSON(receipt: "null").replacingOccurrences(
            of: #"{"key": {"type": "identity_credit_balance", "tag": 10, "identity_id": "\#(Self.owner)"}"#,
            with: #"{"key": {"type": "identity_revision", "tag": 11, "identity_id": "\#(Self.owner)"}"#)
            .replacingOccurrences(
                of: #"{"type": "credits", "tag": 1, "credits": 18446744073709551615}"#,
                with: #"{"type": "revision", "tag": 8, "revision": 5}"#)
        XCTAssertEqual(try BatchResult.decode(sdkJSON: outcome).batchEntries, [StateEntry(
            key: .identityRevision(identityId: Self.id(1)), state: .value(.revision(5)))])

        // Missing parts are refused; a nonce past 32 bits is not an address nonce.
        XCTAssertThrowsError(try key(#"{"type": "address_balance", "tag": 12}"#))
        XCTAssertThrowsError(try value(#"{"type": "revision", "tag": 8}"#))
        XCTAssertThrowsError(try value(#"{"type": "address_funds", "tag": 9, "nonce": 4294967296, "balance": 1}"#))
        // A known name under another tag is not that key or value.
        XCTAssertEqual(try key(#"{"type": "identity_revision", "tag": 12}"#),
                       .other(BatchOtherValue(type: "identity_revision", tag: 12, fields: [:])))
        XCTAssertEqual(try value(#"{"type": "revision", "tag": 9}"#),
                       .other(BatchOtherValue(type: "revision", tag: 9, fields: [:])))
    }

    func testShouldSayThatADocumentValueWithoutItsDocumentDoesNotRead() throws {
        func outcome(_ value: String) -> String {
            """
            {"items": [{"item_index": 0, "kind": {"type": "document_create", "tag": 0},
                        "entries": [{"key": {"type": "document", "tag": 0, "contract_id": "\(Self.contract)",
                                           "document_type": "note", "document_id": "\(Self.b58(9))", "contested": false},
                                   "state": {"type": "value", "tag": 0, "value": \(value)}}]}],
             "batch_entries": [], "guarantee": {"type": "affected_state", "tag": 1}, "owner_balance": null,
             "metadata": \(Self.metadataJSON), "receipt": null, "state_before_block": \(Self.notInResponse)}
            """
        }
        // A known document value whose document is missing, null or not an
        // object is an answer this SDK cannot read, not a null document.
        for value in [
            #"{"type": "document", "tag": 0}"#,
            #"{"type": "document", "tag": 0, "document": null}"#,
            #"{"type": "document", "tag": 0, "document": "note"}"#,
        ] {
            assertUnreadable(try Self.succeeded(.outcome, writing: outcome(value)), naming: "document", value)
        }

        let stored = try BatchResult.decode(sdkJSON: outcome(#"{"type": "document", "tag": 0, "document": {"title": "a"}}"#))
        XCTAssertEqual(stored.items[0].entries[0].state, .value(.document(["title": "a"])))
    }

    // MARK: Errors and the signed batch

    func testShouldFailLocallyBelowTheFloorAndNeverSplitABatch() throws {
        let items: [BatchItem] = [
            .tokenTransfer(contractId: Self.id(3), tokenPosition: 0, amount: 1, recipientId: Self.id(4)),
            .tokenMint(contractId: Self.id(3), tokenPosition: 0, amount: 100, recipientId: Self.id(1)),
            .documentDelete(contractId: Self.id(3), documentType: "note", documentId: Self.id(9)),
        ]
        var calls: [String] = []
        let belowFloor = Self.envelope(
            error: #"{"type": "insufficient_balance", "tag": 0, "required": 24000000, "found": 1}"#,
            intent: "null")
        XCTAssertThrowsError(try BatchExecution.run(items, shape: .outcome) { itemsJSON in
            calls.append(itemsJSON)
            return BatchNativeOutput(succeeded: false, resultJSON: nil,
                                     errorMessage: "insufficient balance: required 24000000, found 1",
                                     errorJSON: belowFloor)
        }) { error in
            XCTAssertEqual(error as? BatchError, .insufficientBalance(required: 24_000_000, found: 1, intent: nil))
            XCTAssertFalse((error as? BatchError)?.mayStillExecute ?? true, "nothing was sent below the floor")
        }

        // One native call, holding every item in order, and no item sent alone.
        XCTAssertEqual(calls.count, 1)
        let sent = try BatchJSONValue(json: calls[0])
        guard case .array(let list) = sent else { return XCTFail("expected one JSON list, got \(sent)") }
        XCTAssertEqual(list, try BatchJSONValue(json: BatchItem.wireJSON(items)).arrayElements)
        XCTAssertEqual(list.map { $0.objectFields?["kind"] }, ["token_transfer", "token_mint", "document_delete"])

        // CheckTx reports the first item whose running reserve exceeds the balance.
        calls.removeAll()
        let byNode = Self.envelope(
            error: """
            {"type": "refused", "tag": 1, "consensus_code": 40210, "consensus_kind": "state",
             "consensus_detail": null, "message": "insufficient balance", "item_index": 1,
             "required": 24000000, "found": 23000000, "receipt": null, "proved_included_paid": false}
            """,
            intent: Self.intentJSON(state: Self.unresolved))
        XCTAssertThrowsError(try BatchExecution.run(items, shape: .outcome) { itemsJSON in
            calls.append(itemsJSON)
            return BatchNativeOutput(succeeded: false, resultJSON: nil, errorMessage: "refused", errorJSON: byNode)
        }) { error in
            guard case .refused(let refusal, let intent?) = error as? BatchError else {
                return XCTFail("expected an indexed refusal with its intent, got \(error)")
            }
            XCTAssertNil(refusal.receipt)
            XCTAssertFalse(refusal.provedIncludedPaid)
            XCTAssertEqual(refusal.hint.consensusCode, 40210)
            XCTAssertEqual(refusal.hint.itemIndex, 1)
            XCTAssertEqual(refusal.hint.required, 24_000_000)
            XCTAssertEqual(refusal.hint.found, 23_000_000)
            XCTAssertEqual(intent.state, .unresolved)
            XCTAssertTrue((error as? BatchError)?.mayStillExecute ?? false)
        }
        XCTAssertEqual(calls.count, 1)
    }

    func testShouldKeepAProvedPaidRefusalApartFromTheNodesHint() {
        let included = """
        {"type": "included", "tag": 1, "attempt_id": "\(Self.hex(2))",
         "receipt": {"block_height": 42, "code": 10431, "gas_used": 9}}
        """
        let json = Self.envelope(error: """
        {"type": "refused", "tag": 1, "consensus_code": 10431, "consensus_kind": "basic",
         "message": "the document type keeps no history", "item_index": 1,
         "receipt": {"block_height": 42, "code": 10431, "gas_used": 9}, "proved_included_paid": true}
        """, intent: Self.intentJSON(state: included, mayStillExecute: false))
        let error = BatchError(nativeMessage: "batch refused", envelopeJSON: json)
        guard case .refused(let refusal, let intent?) = error else { return XCTFail("expected a refusal, got \(error)") }

        // Proved: included in block 42 and paid, with its code.
        XCTAssertEqual(refusal.receipt, VerifiedTransactionReceipt(blockHeight: 42, code: 10431, gasUsed: 9))
        XCTAssertTrue(refusal.provedIncludedPaid)
        // The node's word: which item, and why.
        XCTAssertEqual(refusal.hint, BatchRefusal.NodeHint(
            consensusCode: 10431, consensusKind: "basic",
            message: "the document type keeps no history", itemIndex: 1))
        XCTAssertEqual(intent.state, .included(
            attemptId: Self.id(2), receipt: VerifiedTransactionReceipt(blockHeight: 42, code: 10431, gasUsed: 9)))
        XCTAssertFalse(error.mayStillExecute)
    }

    func testShouldKeepAnUnpaidRefusalUnresolved() {
        let json = Self.envelope(error: """
        {"type": "refused", "tag": 1, "consensus_code": 40100, "consensus_kind": "state",
         "message": "nonce already present", "item_index": null, "receipt": null, "proved_included_paid": false}
        """, intent: Self.intentJSON(state: Self.unresolved))
        let error = BatchError(nativeMessage: "batch refused", envelopeJSON: json)
        guard case .refused(let refusal, let intent?) = error else { return XCTFail("expected a refusal, got \(error)") }
        XCTAssertNil(refusal.receipt)
        XCTAssertFalse(refusal.provedIncludedPaid)
        XCTAssertNil(refusal.hint.itemIndex, "a refusal of the batch as a whole has no item")
        XCTAssertEqual(intent.state, .unresolved)
        // An unpaid refusal is a node's word and resolves nothing.
        XCTAssertTrue(error.mayStillExecute)
        XCTAssertTrue(error.localizedDescription.contains("do not sign its items again"))
    }

    func testShouldReportAFailureAfterSigningAsUnresolved() {
        let json = Self.envelope(error: "null", intent: Self.intentJSON(state: Self.unresolved))
        let error = BatchError(nativeMessage: "wait timed out", envelopeJSON: json)
        guard case .unresolvedAfterSigning(let message, let intent) = error else {
            return XCTFail("expected an unresolved batch, got \(error)")
        }
        XCTAssertEqual(message, "wait timed out")
        XCTAssertEqual(intent.intentId, Self.id(2))
        XCTAssertEqual(intent.attempts, [
            BatchIntent.Attempt(id: Self.id(2), form: .split),
            BatchIntent.Attempt(id: Self.id(4), form: .legacy),
        ])
        XCTAssertNil(intent.wallet)
        XCTAssertTrue(error.mayStillExecute)
        XCTAssertEqual(error.intent, intent)
        XCTAssertFalse(intent.neverSent, "nothing establishes that the batch stayed unsent")
        XCTAssertTrue(intent.mayStillExecute, "the intent agrees with its error")

        // A typed refusal this SDK does not know yet keeps the signed batch.
        let future = Self.envelope(error: #"{"type": "future_refusal", "tag": 9}"#,
                                   intent: Self.intentJSON(state: Self.unresolved))
        guard case .unresolvedAfterSigning(_, let kept) = BatchError(nativeMessage: "new", envelopeJSON: future) else {
            return XCTFail("expected an unresolved batch for an unknown refusal")
        }
        XCTAssertEqual(kept, intent)

        let consumed = Self.envelope(error: "null", intent: Self.intentJSON(
            state: #"{"type": "first_nonce_consumed", "tag": 2}"#, mayStillExecute: false))
        let resolved = BatchError(nativeMessage: "x", envelopeJSON: consumed)
        XCTAssertEqual(resolved.intent?.state, .firstNonceConsumed)
        XCTAssertFalse(resolved.mayStillExecute)
    }

    /// Whether a batch may still execute is Rust's to say: the record's
    /// answer is passed on beside every state and every class, also where
    /// they seem to say otherwise, and a record without it is unreadable.
    func testShouldPassOnRustsAnswerWhateverTheStateAndTheClass() {
        let refused = """
        {"type": "refused", "tag": 1, "consensus_code": 40100, "consensus_kind": "state",
         "message": "hint", "item_index": null, "receipt": null, "proved_included_paid": false}
        """
        let states = [
            Self.unresolved, Self.includedState, Self.firstNonceConsumedState, #"{"type": "future_state", "tag": 7}"#,
        ]
        let payments = [nil, PlatformPaymentClass(delivery: .maybeSent, isRetryable: false),
                        PlatformPaymentClass(delivery: .notSent, isRetryable: true)]
        for state in states {
            for (error, payment) in ["null", refused].flatMap({ e in payments.map { (e, $0) } }) {
                for answer in [true, false] {
                    let intent = Self.intentJSON(state: state, mayStillExecute: answer)
                    let failure = BatchError(
                        nativeMessage: "x", envelopeJSON: Self.envelope(error: error, intent: intent), payment: payment)
                    XCTAssertEqual(failure.intent?.mayStillExecute, answer, state)
                    XCTAssertEqual(failure.mayStillExecute, answer, state)
                }
            }
            for field in [#", "may_still_execute": true"#, #", "never_sent": false"#] {
                let without = Self.intentJSON(state: state).replacingOccurrences(of: field, with: "")
                let failure = BatchError(nativeMessage: "x", envelopeJSON: Self.envelope(error: "null", intent: without))
                guard case .unreadableOutcome = failure else {
                    XCTFail("expected an unreadable outcome without\(field), got \(failure)")
                    continue
                }
                XCTAssertTrue(failure.mayStillExecute)
            }
        }
    }

    /// Rust could not hand an outcome back: it says so by its class alone,
    /// so no envelope does not mean that nothing was sent.
    func testShouldReadAnOutcomeThatWasNotHandedBackAsPossiblySent() {
        let lost = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false)
        for envelope in [nil, Self.envelope(error: "null", intent: "null")] {
            let error = BatchError(nativeMessage: "lost", envelopeJSON: envelope, payment: lost)
            guard case .unreadableOutcome = error else {
                XCTFail("expected an unreadable outcome, got \(error)")
                continue
            }
            XCTAssertTrue(error.mayStillExecute)
            XCTAssertEqual(
                BatchError(
                    nativeMessage: "offline", envelopeJSON: envelope,
                    payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false)),
                .sdkError("offline"))
        }
    }

    func testShouldReadABatchSignedButNeverSentAsUnableToExecute() throws {
        let items: [BatchItem] = [
            .tokenMint(contractId: Self.id(3), tokenPosition: 0, amount: 100, recipientId: Self.id(1)),
            .documentDelete(contractId: Self.id(3), documentType: "note", documentId: Self.id(9)),
        ]
        // The wallet signed the batch but could not keep its record, so it
        // sent nothing: the envelope holds the record and no typed refusal,
        // and the record says that nothing of it left the wallet.
        func envelope(neverSent: Bool) -> String {
            Self.envelope(error: "null", intent: Self.intentJSON(
                state: Self.unresolved, wallet: true, attempts: 1, mayStillExecute: !neverSent, neverSent: neverSent))
        }
        func failure(
            _ delivery: PlatformWalletFFIPaymentDelivery, retryable: Bool, neverSent: Bool
        ) throws -> BatchError {
            var ffi = PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION, message: nil)
            ffi.payment_delivery = delivery
            ffi.retryable = retryable
            let output = BatchNativeOutput(wallet: PlatformWalletResult(ffi), resultJSON: nil, errorJSON: envelope(neverSent: neverSent))
            var thrown: Error?
            XCTAssertThrowsError(try BatchExecution.run(items, shape: .walletEnvelope) { _ in output }) { thrown = $0 }
            return try XCTUnwrap(thrown as? BatchError)
        }

        let notSent = try failure(
            PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT, retryable: true, neverSent: true)
        guard case .signedNotSent(_, _, isRetryable: true) = notSent else {
            return XCTFail("expected a batch signed but never sent, got \(notSent)")
        }
        XCTAssertFalse(notSent.mayStillExecute, "a batch that never left the wallet cannot execute")
        let intent = try XCTUnwrap(notSent.intent, "the signed batch stays beside the error")
        XCTAssertEqual(intent.state, .unresolved)
        XCTAssertEqual(intent.wallet?.identityId, Self.id(1))
        // A caller that keeps only the intent still learns it was never sent.
        XCTAssertTrue(intent.neverSent)
        XCTAssertFalse(intent.mayStillExecute, "the intent agrees with its error")
        XCTAssertFalse(notSent.localizedDescription.contains("do not sign its items again"))

        // Possibly sent: it may still execute.
        let possiblySent = BatchIntent(
            intentId: intent.intentId, attempts: intent.attempts, state: intent.state, wallet: intent.wallet)
        for delivery in [PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN] {
            let error = try failure(delivery, retryable: false, neverSent: false)
            guard case .unresolvedAfterSigning(_, let kept) = error else {
                return XCTFail("expected an unresolved batch for \(delivery), got \(error)")
            }
            XCTAssertEqual(kept, possiblySent)
            XCTAssertTrue(error.mayStillExecute)
            XCTAssertTrue(kept.mayStillExecute, "the intent agrees with its error")
        }
        // The SDK's call gives no class, and is read the same way.
        let unclassified = BatchError(nativeMessage: "x", envelopeJSON: envelope(neverSent: false))
        XCTAssertTrue(unclassified.mayStillExecute)
        XCTAssertEqual(unclassified.intent?.mayStillExecute, true)
    }

    func testShouldDecodeMissingDetailAndExecutionNotProved() {
        let missing = Self.envelope(error: """
        {"type": "missing_detail", "tag": 2, "code": 10431, "message": "node hint", "item_index": 0,
         "receipt": {"block_height": 42, "code": 10431, "gas_used": 9}, "proved_included_paid": true}
        """, intent: "null")
        XCTAssertEqual(BatchError(nativeMessage: "refused", envelopeJSON: missing), .missingDetail(
            code: 10431, message: "node hint", itemIndex: 0,
            receipt: VerifiedTransactionReceipt(blockHeight: 42, code: 10431, gasUsed: 9),
            provedIncludedPaid: true, intent: nil))

        let strict = Self.envelope(
            error: #"{"type": "execution_not_proved", "tag": 3, "message": "a batch proves affected state only"}"#,
            intent: "null")
        XCTAssertEqual(BatchError(nativeMessage: "x", envelopeJSON: strict),
                       .executionNotProved(message: "a batch proves affected state only", intent: nil))
    }

    /// A refused batch's typed error carries the state around its receipt's
    /// block as rs-sdk-ffi wrote it, in both refusal forms, each side read as
    /// the state before a block is. A pair that does not decode, or none,
    /// leaves the refusal and its receipt as they are.
    func testShouldDecodeTheStateAroundARefusedBatchsBlockBesideItsReceipt() throws {
        func side(_ height: UInt64, _ balance: UInt64) -> String {
            #"{"type": "verified", "tag": 2, "items": [], "batch_entries": [], "owner_balance": "#
                + "\(balance)"
                + #", "metadata": {"height": "#
                + "\(height)"
                + #", "core_chain_locked_height": 7, "epoch": 3, "time_ms": 1, "protocol_version": 16, "#
                + #""chain_id": "c"}}"#
        }
        func verified(_ height: UInt64, _ balance: UInt64) -> StateBeforeBlockVerification {
            .verified(BatchStateBeforeBlock(
                items: [], batchEntries: [], ownerBalance: balance,
                metadata: BatchResponseMetadata(
                    height: height, coreChainLockedHeight: 7, epoch: 3, timeMs: 1,
                    protocolVersion: 16, chainId: "c")))
        }
        let receipt = VerifiedTransactionReceipt(blockHeight: 42, code: 10431, gasUsed: 9)
        let receiptJSON = #"{"block_height": 42, "code": 10431, "gas_used": 9}"#
        func refused(_ state: String) -> String {
            Self.envelope(
                error: #"{"type": "refused", "tag": 1, "consensus_code": 10431, "consensus_kind": "basic", "#
                    + #""consensus_detail": null, "message": "node hint", "item_index": 1, "receipt": "#
                    + receiptJSON + #", "state_around_block": "# + state
                    + #", "proved_included_paid": true}"#,
                intent: "null")
        }
        func missingDetail(_ state: String) -> String {
            Self.envelope(
                error: #"{"type": "missing_detail", "tag": 2, "code": 10431, "message": "node hint", "#
                    + #""item_index": null, "receipt": "# + receiptJSON + #", "state_around_block": "# + state
                    + #", "proved_included_paid": true}"#,
                intent: "null")
        }
        let valid = #"{"before": "# + side(41, 10_000) + #", "after": "# + side(42, 9_991) + "}"
        let pair = RefusalStateAroundBlock(before: verified(41, 10_000), after: verified(42, 9_991))

        guard case .refused(let refusal, _) = BatchError(nativeMessage: "refused", envelopeJSON: refused(valid)) else {
            return XCTFail("expected a refusal")
        }
        XCTAssertEqual(refusal.stateAroundBlock, pair)
        XCTAssertEqual(refusal.receipt, receipt)
        XCTAssertEqual(
            BatchError(nativeMessage: "refused", envelopeJSON: missingDetail(valid)),
            .missingDetail(
                code: 10431, message: "node hint", itemIndex: nil, receipt: receipt,
                provedIncludedPaid: true, intent: nil, stateAroundBlock: pair))

        let oneSide = #"{"before": "# + side(41, 1) + "}"
        for unreadable in ["null", "{}", "[]", oneSide] {
            guard case .refused(let refusal, _) = BatchError(
                nativeMessage: "refused", envelopeJSON: refused(unreadable)) else {
                return XCTFail("expected a refusal for \(unreadable)")
            }
            XCTAssertNil(refusal.stateAroundBlock, unreadable)
            XCTAssertEqual(refusal.receipt, receipt, unreadable)
            XCTAssertEqual(
                BatchError(nativeMessage: "refused", envelopeJSON: missingDetail(unreadable)),
                .missingDetail(
                    code: 10431, message: "node hint", itemIndex: nil, receipt: receipt,
                    provedIncludedPaid: true, intent: nil),
                unreadable)
        }
    }

    func testShouldReportAFailureBeforeSendingAsNotSent() {
        // No envelope: nothing was sent.
        let error = BatchError(nativeMessage: "fetch contract failed", envelopeJSON: nil)
        XCTAssertEqual(error, .sdkError("fetch contract failed"))
        XCTAssertNil(error.intent)
        XCTAssertFalse(error.mayStillExecute)
        // An unknown typed refusal without a signed batch was not sent either.
        let future = Self.envelope(error: #"{"type": "future_refusal", "tag": 9}"#, intent: "null")
        XCTAssertEqual(BatchError(nativeMessage: "new", envelopeJSON: future), .sdkError("new"))
    }

    func testShouldNeverReadAnIncompleteErrorEnvelopeAsNotSent() {
        // Rust writes both keys, each possibly null. An envelope missing one
        // is not that report, so it proves nothing about what was sent, even
        // with Rust's class saying nothing was.
        let belowFloor = #"{"type": "insufficient_balance", "tag": 0, "required": 24000000, "found": 1}"#
        let incomplete = [
            "{}",
            #"{"error": null}"#,
            #"{"intent": null}"#,
            #"{"error": \#(belowFloor)}"#,
            #"{"error": null, "intents": \#(Self.intentJSON(state: Self.unresolved))}"#,
        ]
        for json in incomplete {
            for payment in [nil, PlatformPaymentClass(delivery: .notSent, isRetryable: true)] {
                let error = BatchError(nativeMessage: "x", envelopeJSON: json, payment: payment)
                guard case .unreadableOutcome = error else {
                    XCTFail("expected an unreadable outcome for \(json), got \(error)")
                    continue
                }
                XCTAssertTrue(error.mayStillExecute, "\(json) may hide a sent batch")
                XCTAssertNil(error.intent)
            }
        }

        // Both keys present, with an explicit null, still read as before.
        XCTAssertEqual(
            BatchError(nativeMessage: "x", envelopeJSON: Self.envelope(error: belowFloor, intent: "null")),
            .insufficientBalance(required: 24_000_000, found: 1, intent: nil))
        let signed = BatchError(
            nativeMessage: "x", envelopeJSON: Self.envelope(error: "null", intent: Self.intentJSON(state: Self.unresolved)))
        guard case .unresolvedAfterSigning = signed else { return XCTFail("expected an unresolved batch, got \(signed)") }
    }

    func testShouldNeverReadAnUnreadableErrorReportAsNothingHappened() {
        // An envelope that does not read may hide a signed batch.
        let broken = BatchError(nativeMessage: "x", envelopeJSON: #"{"error": null, "intent": {"intent_id": 5}}"#)
        guard case .unreadableOutcome = broken else { return XCTFail("expected an unreadable outcome, got \(broken)") }
        XCTAssertTrue(broken.mayStillExecute)
    }

    /// A batch whose native call succeeded went out and was not refused, so it
    /// is never reported as failed: both calls return the outcome, or the
    /// reason there is none.
    func testShouldReturnTheOutcomeOfACallThatSucceededOrSayWhyThereIsNone() throws {
        let outcome = Self.outcomeJSON(receipt: Self.receiptJSON)
        let envelope = """
        {"result": \(outcome), "intent": \(Self.intentJSON(state: Self.unresolved, wallet: true))}
        """
        XCTAssertEqual(
            try Self.succeeded(.outcome, writing: outcome), .success(try BatchResult.decode(sdkJSON: outcome)))
        XCTAssertEqual(
            try Self.succeeded(.walletEnvelope, writing: envelope),
            .success(try BatchResult.decode(walletJSON: envelope)))

        for shape in [BatchExecution.ResultShape.outcome, .walletEnvelope] {
            XCTAssertEqual(try Self.succeeded(shape, writing: nil), .failure(.notWritten), "\(shape)")
            guard case .failure(.unreadable(let reason)) = try Self.succeeded(shape, writing: "{") else {
                return XCTFail("text that is not JSON read as an outcome for \(shape)")
            }
            XCTAssertFalse(reason.isEmpty, "the reason says what did not read")
        }
        assertUnreadable(try Self.succeeded(.outcome, writing: #"{"items": []}"#), naming: "batch_entries")
        // Each call's JSON is read in its own shape only.
        assertUnreadable(try Self.succeeded(.walletEnvelope, writing: outcome), naming: "intent")
        assertUnreadable(try Self.succeeded(.outcome, writing: envelope), naming: "items")
    }

    func testShouldThrowTheErrorOfACallThatFailed() {
        let signed = Self.intentJSON(state: Self.unresolved, wallet: true)
        let maybeSent = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false)
        let unreadable: [(String?, PlatformPaymentClass?)] = [
            (#"{"error": null, "intent": {"intent_id": 5}}"#, nil),
            ("{", nil),
            ("{}", maybeSent),
            (nil, maybeSent),
        ]
        let others: [(String?, PlatformPaymentClass?)] = [
            (nil, nil),
            (Self.envelope(error: "null", intent: signed), maybeSent),
            (Self.envelope(
                error: #"{"type": "insufficient_balance", "tag": 0, "required": 2, "found": 1}"#, intent: "null"), nil),
        ]
        for shape in [BatchExecution.ResultShape.outcome, .walletEnvelope] {
            func thrown(_ envelope: String?, _ payment: PlatformPaymentClass?) -> BatchError? {
                var thrown: Error?
                XCTAssertThrowsError(try BatchExecution.run([], shape: shape) { _ in
                    BatchNativeOutput(
                        succeeded: false, resultJSON: nil, errorMessage: "x", errorJSON: envelope, payment: payment)
                }, envelope ?? "no envelope") { thrown = $0 }
                return thrown as? BatchError
            }
            for (envelope, payment) in unreadable + others {
                XCTAssertEqual(
                    thrown(envelope, payment),
                    BatchError(nativeMessage: "x", envelopeJSON: envelope, payment: payment), envelope ?? "no envelope")
            }
            for (envelope, payment) in unreadable {
                guard case .unreadableOutcome? = thrown(envelope, payment) else {
                    return XCTFail("a failed call's report that does not read stays an error: \(envelope ?? "none")")
                }
            }
        }
    }

    // MARK: Stored batches

    private static let includedState = """
    {"type": "included", "tag": 1, "attempt_id": "\(hex(2))", "receipt": \(receiptJSON)}
    """
    private static let firstNonceConsumedState = #"{"type": "first_nonce_consumed", "tag": 2}"#

    /// A result of the wallet's recovery calls with Rust's class, its message
    /// left null.
    private static func walletResult(
        _ code: PlatformWalletFFIResultCode,
        _ delivery: PlatformWalletFFIPaymentDelivery = PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN
    ) -> PlatformWalletResult {
        var ffi = PlatformWalletFFIResult(code: code, message: nil)
        ffi.payment_delivery = delivery
        return PlatformWalletResult(ffi)
    }

    private static var success: PlatformWalletResult {
        walletResult(PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NONE)
    }

    func testShouldReadEveryStoredBatchOfTheList() throws {
        let second = Self.intentJSON(state: Self.unresolved, wallet: true, attempts: 1)
            .replacingOccurrences(of: #""intent_id": "\#(Self.hex(2))""#, with: #""intent_id": "\#(Self.hex(7))""#)
        let records = try BatchIntent.decode(
            pendingJSON: "[\(Self.intentJSON(state: Self.unresolved, wallet: true)), \(second)]")

        XCTAssertEqual(records.map(\.intentId), [Self.id(2), Self.id(7)], "in the order Rust lists them")
        let first = records[0]
        XCTAssertEqual(first.intentId.count, 32, "the hex intent id reads as the 32 bytes resolution takes")
        XCTAssertEqual(first.state, .unresolved)
        XCTAssertTrue(first.mayStillExecute)
        XCTAssertFalse(first.neverSent)
        XCTAssertEqual(first.attempts, [
            BatchIntent.Attempt(id: Self.id(2), form: .split),
            BatchIntent.Attempt(id: Self.id(4), form: .legacy),
        ])
        let range = BatchIntent.NonceRange(contractId: Self.id(3), first: 4, last: 6)
        XCTAssertEqual(first.wallet, BatchIntent.WalletRecord(
            identityId: Self.id(1),
            firstContract: Self.id(3),
            nonces: [range],
            heldNonces: [range],
            consumedNonces: [],
            notesSpentElsewhere: [Self.id(8)]))
        XCTAssertEqual(records[1].attempts, [BatchIntent.Attempt(id: Self.id(2), form: .split)])
        XCTAssertEqual(try BatchIntent.decode(pendingJSON: "[]"), [])

        // Every entry is a whole wallet record, and the list is an array.
        let withoutFirstContract = Self.intentJSON(state: Self.unresolved, wallet: true)
            .replacingOccurrences(of: #""first_contract": "\#(Self.contract)","#, with: "")
        for json in ["{}", "null", "[1]", "[\(Self.intentJSON(state: Self.unresolved))]", "[\(withoutFirstContract)]"] {
            XCTAssertThrowsError(try BatchIntent.decode(pendingJSON: json), json)
        }
    }

    func testShouldReadEachResolutionOutcome() throws {
        func resolve(_ state: String, mayStillExecute: Bool) throws -> BatchIntent {
            try BatchIntent.resolved(
                Self.success,
                recordJSON: Self.intentJSON(state: state, wallet: true, mayStillExecute: mayStillExecute),
                errorJSON: nil)
        }

        let included = try resolve(Self.includedState, mayStillExecute: false)
        XCTAssertEqual(included.state, .included(
            attemptId: Self.id(2), receipt: VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 123)))
        XCTAssertFalse(included.mayStillExecute)
        XCTAssertEqual(included.wallet?.firstContract, Self.id(3))

        let consumed = try resolve(Self.firstNonceConsumedState, mayStillExecute: false)
        XCTAssertEqual(consumed.state, .firstNonceConsumed)
        XCTAssertFalse(consumed.mayStillExecute)

        let unresolved = try resolve(Self.unresolved, mayStillExecute: true)
        XCTAssertEqual(unresolved.state, .unresolved)
        XCTAssertTrue(unresolved.mayStillExecute, "nothing proved yet: the nonces stay held")

        // A success without its record, or with one the wallet cannot
        // reconcile, may hide an execution.
        for record in [nil, "{", Self.intentJSON(state: Self.includedState)] {
            XCTAssertThrowsError(try BatchIntent.resolved(Self.success, recordJSON: record, errorJSON: nil)) { error in
                guard case .unreadableOutcome = error as? BatchError else {
                    return XCTFail("expected an unreadable outcome for \(record ?? "no record"), got \(error)")
                }
                XCTAssertTrue((error as? BatchError)?.mayStillExecute ?? false)
            }
        }
    }

    func testShouldKeepTheStoredRecordBesideAFailedResolution() throws {
        func failure(_ state: String, _ delivery: PlatformWalletFFIPaymentDelivery) throws -> BatchError {
            let envelope = Self.envelope(error: "null", intent: Self.intentJSON(state: state, wallet: true))
            var thrown: Error?
            XCTAssertThrowsError(try BatchIntent.resolved(
                Self.walletResult(PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_RESOLUTION, delivery),
                recordJSON: nil,
                errorJSON: envelope)) { thrown = $0 }
            return try XCTUnwrap(thrown as? BatchError)
        }

        // Rust classes every failed resolution as possibly sent; the stored
        // record stays beside the wallet's typed error.
        let error = try failure(Self.unresolved, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT)
        guard case .resolutionFailed(.pendingBatchResolution(_, let payment), let intent?) = error else {
            return XCTFail("expected a failed resolution with its record, got \(error)")
        }
        XCTAssertEqual(payment, PlatformPaymentClass(delivery: .maybeSent, isRetryable: false))
        XCTAssertEqual(intent.intentId, Self.id(2))
        XCTAssertEqual(intent.state, .unresolved)
        XCTAssertEqual(intent.wallet?.firstContract, Self.id(3))
        XCTAssertFalse(intent.neverSent)
        XCTAssertEqual(error.intent, intent)
        XCTAssertTrue(error.mayStillExecute)
        XCTAssertTrue(error.localizedDescription.contains("do not sign its items again"))

        // Rust's answer on the failure holds over a record whose state looks
        // settled, in the record as in the error.
        let settled = try failure(Self.firstNonceConsumedState, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT)
        XCTAssertEqual(settled.intent?.state, .firstNonceConsumed)
        XCTAssertEqual(settled.intent?.mayStillExecute, true)
        XCTAssertTrue(settled.mayStillExecute, "a failed resolution settles nothing")

        // An unclassified failure is read as possibly sent too.
        XCTAssertTrue(try failure(Self.unresolved, PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN).mayStillExecute)
    }

    func testShouldReadAFailedResolutionByRustsClass() {
        func storeUnavailable(_ e: PlatformWalletError) -> Bool { if case .pendingBatchStoreUnavailable = e { return true }; return false }
        func notFound(_ e: PlatformWalletError) -> Bool { if case .pendingBatchNotFound = e { return true }; return false }
        func lookup(_ e: PlatformWalletError) -> Bool { if case .pendingBatchLookup = e { return true }; return false }
        func resolution(_ e: PlatformWalletError) -> Bool { if case .pendingBatchResolution = e { return true }; return false }
        func walletMissing(_ e: PlatformWalletError) -> Bool { if case .notFound = e { return true }; return false }
        let failures: [(PlatformWalletFFIResultCode, (PlatformWalletError) -> Bool)] = [
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_STORE_UNAVAILABLE, storeUnavailable),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_NOT_FOUND, notFound),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_LOOKUP, lookup),
            (PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_RESOLUTION, resolution),
            (PLATFORM_WALLET_FFI_RESULT_CODE_NOT_FOUND, walletMissing),
        ]
        // Only Rust's own not-sent class rules execution out; it gives every
        // failed resolution maybe-sent, and no class reads the same way.
        let deliveries: [(PlatformWalletFFIPaymentDelivery, Bool)] = [
            (PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_MAYBE_SENT, true),
            (PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN, true),
            (PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NOT_SENT, false),
        ]
        let belowFloor = #"{"type": "insufficient_balance", "tag": 0, "required": 24000000, "found": 1}"#
        let envelopes: [String?] = [
            nil,
            Self.envelope(error: "null", intent: "null"),
            Self.envelope(error: belowFloor, intent: "null"),
        ]
        for (code, matches) in failures {
            for (envelope, (delivery, mayStillExecute)) in envelopes.flatMap({ e in deliveries.map { (e, $0) } }) {
                let error = BatchError(resolution: Self.walletResult(code, delivery), envelopeJSON: envelope)
                guard case .resolutionFailed(let underlying, intent: nil) = error, matches(underlying) else {
                    XCTFail("code \(code.rawValue) under \(delivery) with \(envelope ?? "no envelope") read as \(error)")
                    continue
                }
                XCTAssertNil(error.intent)
                XCTAssertEqual(error.mayStillExecute, mayStillExecute, "code \(code.rawValue) under \(delivery)")
                XCTAssertEqual(
                    error.localizedDescription.contains("do not sign its items again"), mayStillExecute,
                    "code \(code.rawValue) under \(delivery)")
            }
        }

        // An incomplete or unreadable envelope stays unreadable, as for a
        // batch call, whatever Rust's class.
        for json in ["{}", #"{"error": null}"#, "{"] {
            for (delivery, _) in deliveries {
                let error = BatchError(
                    resolution: Self.walletResult(PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_BATCH_RESOLUTION, delivery),
                    envelopeJSON: json)
                guard case .unreadableOutcome = error else {
                    XCTFail("expected an unreadable outcome for \(json) under \(delivery), got \(error)")
                    continue
                }
                XCTAssertTrue(error.mayStillExecute)
            }
        }
    }

    /// The recovery calls reach Rust only with 32-byte ids, and an id
    /// refused in Swift has no class and reads as possibly sent. A wallet
    /// that is not loaded answers "not found" with Rust's maybe-sent class.
    func testShouldRejectIdsThatAreNot32BytesBeforeCallingRust() async throws {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
        let invalid: [(Data, Data)] = [
            (Self.id(1), Data()),
            (Self.id(1), Data(count: 31)),
            (Self.id(1), Data(count: 33)),
            (Data(count: 31), Self.id(2)),
        ]
        for (identityId, intentId) in invalid {
            do {
                _ = try await wallet.resolvePendingBatch(identityId: identityId, intentId: intentId)
                XCTFail("resolved with ids of \(identityId.count) and \(intentId.count) bytes")
            } catch let error as BatchError {
                guard case .resolutionFailed(.invalidParameter(let message, payment: .none), intent: .none) = error else {
                    XCTFail("ids of \(identityId.count) and \(intentId.count) bytes read as \(error)")
                    continue
                }
                XCTAssertTrue(message.contains("exactly 32 bytes"), message)
                XCTAssertTrue(error.mayStillExecute)
            }
        }

        do {
            _ = try await wallet.resolvePendingBatch(identityId: Self.id(1), intentId: Self.id(2))
            XCTFail("resolved on a wallet that is not loaded")
        } catch let error as BatchError {
            guard case .resolutionFailed(.notFound(_, let payment), intent: .none) = error else {
                return XCTFail("expected a resolution without a record, got \(error)")
            }
            XCTAssertEqual(payment, PlatformPaymentClass(delivery: .maybeSent, isRetryable: false))
            XCTAssertTrue(error.mayStillExecute)
        }

        do {
            _ = try await wallet.listPendingBatches(identityId: Data(count: 31))
            XCTFail("listed with a 31-byte identity id")
        } catch PlatformWalletError.invalidParameter(let message, payment: .none) {
            XCTAssertTrue(message.contains("exactly 32 bytes"), message)
        }
        do {
            _ = try await wallet.listPendingBatches(identityId: Self.id(1))
            XCTFail("listed a wallet that is not loaded")
        } catch PlatformWalletError.notFound {
            // Rust found no such wallet.
        }
    }

    // MARK: Items on the wire

    func testShouldWriteEveryItemKindInTheNativeWireShape() throws {
        let c = Self.id(3), d = Self.id(9), r = Self.id(4), p = Self.id(6)
        let payment = BatchItem.TokenPaymentInfo(
            tokenContractPosition: 1, paymentTokenContractId: p, minimumTokenCost: 2, maximumTokenCost: 5,
            gasFeesPaidBy: .preferContractOwner)
        let items: [BatchItem] = [
            .documentCreate(contractId: c, documentType: "note", properties: ["message": "hi", "n": 3, "tags": ["a"]],
                            entropy: Self.id(7), payment: payment, contestFund: 9),
            .documentReplace(contractId: c, documentType: "note", documentId: d, properties: ["message": "edited"]),
            .documentDelete(contractId: c, documentType: "note", documentId: d,
                            payment: BatchItem.TokenPaymentInfo(tokenContractPosition: 0)),
            .documentTransfer(contractId: c, documentType: "card", documentId: d, recipientId: r),
            .documentUpdatePrice(contractId: c, documentType: "card", documentId: d, price: 10),
            .documentPurchase(contractId: c, documentType: "card", documentId: d, price: 10),
            .tokenMint(contractId: c, tokenPosition: 0, amount: UInt64.max, recipientId: r, publicNote: "n",
                       group: .propose(position: 1)),
            .tokenBurn(contractId: c, tokenPosition: 2, amount: 1, group: .confirm(position: 1, actionId: Self.id(8))),
            .tokenTransfer(contractId: c, tokenPosition: 0, amount: 1, recipientId: r, publicNote: "rent"),
            .tokenFreeze(contractId: c, tokenPosition: 0, identityId: r),
            .tokenUnfreeze(contractId: c, tokenPosition: 0, identityId: r),
            .tokenDestroyFrozenFunds(contractId: c, tokenPosition: 0, identityId: r),
            .tokenClaim(contractId: c, tokenPosition: 0, distribution: .oncePerIdentity),
            .tokenEmergencyAction(contractId: c, tokenPosition: 0, action: .pause),
            .tokenSetPrice(contractId: c, tokenPosition: 0, pricing: .singlePrice(7)),
            .tokenSetPrice(contractId: c, tokenPosition: 0,
                           pricing: .setPrices([TokenPriceTier(minimumAmount: 10, pricePerToken: 1000)])),
            .tokenSetPrice(contractId: c, tokenPosition: 0, pricing: nil),
            .tokenDirectPurchase(contractId: c, tokenPosition: 0, amount: 3, totalAgreedPrice: 300),
        ]
        let cs = BatchJSONValue.string(c.toBase58())
        let ds = BatchJSONValue.string(d.toBase58())
        let rs = BatchJSONValue.string(r.toBase58())
        let expected: BatchJSONValue = [
            ["kind": "document_create", "contract_id": cs, "document_type": "note",
             "properties": ["message": "hi", "n": 3, "tags": ["a"]], "entropy": .string(Self.hex(7)),
             "payment": ["payment_token_contract_id": .string(p.toBase58()), "token_contract_position": 1,
                         "minimum_token_cost": 2, "maximum_token_cost": 5, "gas_fees_paid_by": "prefer_contract_owner"],
             "contest_fund": 9],
            ["kind": "document_replace", "contract_id": cs, "document_type": "note", "document_id": ds,
             "properties": ["message": "edited"]],
            ["kind": "document_delete", "contract_id": cs, "document_type": "note", "document_id": ds,
             "payment": ["token_contract_position": 0, "gas_fees_paid_by": "document_owner"]],
            ["kind": "document_transfer", "contract_id": cs, "document_type": "card", "document_id": ds, "recipient_id": rs],
            ["kind": "document_update_price", "contract_id": cs, "document_type": "card", "document_id": ds, "price": 10],
            ["kind": "document_purchase", "contract_id": cs, "document_type": "card", "document_id": ds, "price": 10],
            ["kind": "token_mint", "contract_id": cs, "token_position": 0, "amount": .uint(UInt64.max),
             "recipient_id": rs, "public_note": "n", "group": ["position": 1, "proposer": true]],
            ["kind": "token_burn", "contract_id": cs, "token_position": 2, "amount": 1,
             "group": ["position": 1, "proposer": false, "action_id": .string(Self.b58(8))]],
            ["kind": "token_transfer", "contract_id": cs, "token_position": 0, "amount": 1, "recipient_id": rs,
             "public_note": "rent"],
            ["kind": "token_freeze", "contract_id": cs, "token_position": 0, "identity_id": rs],
            ["kind": "token_unfreeze", "contract_id": cs, "token_position": 0, "identity_id": rs],
            ["kind": "token_destroy_frozen_funds", "contract_id": cs, "token_position": 0, "identity_id": rs],
            ["kind": "token_claim", "contract_id": cs, "token_position": 0, "distribution": "once_per_identity"],
            ["kind": "token_emergency_action", "contract_id": cs, "token_position": 0, "action": "pause"],
            ["kind": "token_set_price", "contract_id": cs, "token_position": 0,
             "pricing": ["type": "single_price", "price": 7]],
            ["kind": "token_set_price", "contract_id": cs, "token_position": 0,
             "pricing": ["type": "set_prices", "prices": [["amount": 10, "price": 1000]]]],
            ["kind": "token_set_price", "contract_id": cs, "token_position": 0],
            ["kind": "token_direct_purchase", "contract_id": cs, "token_position": 0, "amount": 3,
             "total_agreed_price": 300],
        ]
        XCTAssertEqual(try BatchJSONValue(json: BatchItem.wireJSON(items)), expected)
        XCTAssertEqual(Set(items.map(\.wireKind)).count, 16, "every kind the native list takes")

        // The remaining choices of each nested input.
        let distributions = try TokenDistributionType.allCases.map { distribution in
            try BatchJSONValue(json: BatchItem.wireJSON([
                .tokenClaim(contractId: c, tokenPosition: 0, distribution: distribution),
            ])).arrayElements?.first?.objectFields?["distribution"]
        }
        XCTAssertEqual(distributions, ["pre_programmed", "perpetual", "once_per_identity"])
        let resume = try BatchJSONValue(json: BatchItem.wireJSON([
            .tokenEmergencyAction(contractId: c, tokenPosition: 0, action: .resume),
            .documentDelete(contractId: c, documentType: "note", documentId: d,
                            payment: BatchItem.TokenPaymentInfo(tokenContractPosition: 0, gasFeesPaidBy: .contractOwner)),
        ])).arrayElements
        XCTAssertEqual(resume?[0].objectFields?["action"], "resume")
        XCTAssertEqual(resume?[1].objectFields?["payment"]?.objectFields?["gas_fees_paid_by"], "contract_owner")
    }

    func testShouldWriteTheActionFeeAgreementOfEveryDocumentItem() throws {
        let c = Self.id(3), d = Self.id(9), r = Self.id(4)
        func items(_ agreement: DocumentActionFeeAgreement?) -> [BatchItem] {
            [
                .documentCreate(contractId: c, documentType: "note", properties: [:], actionFeeAgreement: agreement),
                .documentReplace(contractId: c, documentType: "note", documentId: d, properties: [:],
                                 actionFeeAgreement: agreement),
                .documentDelete(contractId: c, documentType: "note", documentId: d, actionFeeAgreement: agreement),
                .documentTransfer(contractId: c, documentType: "note", documentId: d, recipientId: r,
                                  actionFeeAgreement: agreement),
                .documentUpdatePrice(contractId: c, documentType: "note", documentId: d, price: 1,
                                     actionFeeAgreement: agreement),
                .documentPurchase(contractId: c, documentType: "note", documentId: d, price: 1,
                                  actionFeeAgreement: agreement),
            ]
        }
        func written(_ agreement: DocumentActionFeeAgreement?) throws -> [BatchJSONValue?] {
            let wire = try BatchJSONValue(json: BatchItem.wireJSON(items(agreement)))
            return try XCTUnwrap(wire.arrayElements).map { $0.objectFields?["action_fee_agreement"] }
        }

        let multiplier = AgreedFeeMultiplier(knownPermille: 1500, increaseTolerancePercent: 25)
        let byMultiplier: BatchJSONValue = [
            "owner": 10, "moderators": 20,
            "fee_multiplier": ["known_permille": 1500, "increase_tolerance_percent": 25],
        ]
        XCTAssertEqual(
            try written(DocumentActionFeeAgreement(owner: 10, moderators: 20, feeMultiplier: multiplier)),
            Array(repeating: byMultiplier, count: 6))
        let fixed: BatchJSONValue = ["owner": 10, "moderators": 0]
        XCTAssertEqual(
            try written(DocumentActionFeeAgreement(owner: 10, moderators: 0, feeMultiplier: nil)),
            Array(repeating: fixed, count: 6))
        XCTAssertEqual(try written(nil), Array(repeating: nil, count: 6))
    }

    /// Rust's own parser reads every kind Swift writes: the wallet call reads
    /// the list before it looks up the wallet, so a wallet handle that does
    /// not exist answers "not found" for a list Rust accepts and "invalid
    /// batch items" for one it refuses.
    func testShouldWriteItemsRustsParserAccepts() async throws {
        let c = Self.id(3), d = Self.id(9), r = Self.id(4)
        let fixedFee = DocumentActionFeeAgreement(owner: 10, moderators: 0, feeMultiplier: nil)
        let scaledFee = DocumentActionFeeAgreement(
            owner: 10, moderators: 20,
            feeMultiplier: AgreedFeeMultiplier(knownPermille: 1500, increaseTolerancePercent: 25))
        let every: [BatchItem] = [
            .documentCreate(contractId: c, documentType: "note", properties: ["message": "hi"], entropy: Self.id(7),
                            payment: BatchItem.TokenPaymentInfo(tokenContractPosition: 1, maximumTokenCost: 5),
                            contestFund: 1, actionFeeAgreement: scaledFee),
            .documentReplace(contractId: c, documentType: "note", documentId: d, properties: ["message": "x"],
                             actionFeeAgreement: fixedFee),
            .documentDelete(contractId: c, documentType: "note", documentId: d, actionFeeAgreement: scaledFee),
            .documentTransfer(contractId: c, documentType: "note", documentId: d, recipientId: r,
                              actionFeeAgreement: fixedFee),
            .documentUpdatePrice(contractId: c, documentType: "note", documentId: d, price: 1,
                                 actionFeeAgreement: scaledFee),
            .documentPurchase(contractId: c, documentType: "note", documentId: d, price: 1,
                              actionFeeAgreement: fixedFee),
            .tokenMint(contractId: c, tokenPosition: 0, amount: 1, recipientId: r, group: .propose(position: 0)),
            .tokenBurn(contractId: c, tokenPosition: 0, amount: 1, group: .confirm(position: 0, actionId: Self.id(8))),
            .tokenTransfer(contractId: c, tokenPosition: 0, amount: 1, recipientId: r, publicNote: "n"),
            .tokenFreeze(contractId: c, tokenPosition: 0, identityId: r),
            .tokenUnfreeze(contractId: c, tokenPosition: 0, identityId: r),
            .tokenDestroyFrozenFunds(contractId: c, tokenPosition: 0, identityId: r),
            .tokenClaim(contractId: c, tokenPosition: 0, distribution: .perpetual),
            .tokenEmergencyAction(contractId: c, tokenPosition: 0, action: .resume),
            .tokenSetPrice(contractId: c, tokenPosition: 0,
                           pricing: .setPrices([TokenPriceTier(minimumAmount: 1, pricePerToken: 2)])),
            .tokenSetPrice(contractId: c, tokenPosition: 0, pricing: nil),
            .tokenDirectPurchase(contractId: c, tokenPosition: 0, amount: 1, totalAgreedPrice: 1),
        ]
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
        let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)

        func refusal(_ items: [BatchItem]) async -> String {
            do {
                _ = try await wallet.executeBatch(items, identityId: Self.id(1), signer: signer)
                return "succeeded"
            } catch BatchError.sdkError(let message) {
                return message
            } catch {
                return "unexpected \(error)"
            }
        }

        let accepted = await refusal(every)
        XCTAssertTrue(accepted.contains("not found"), "Rust refused the list Swift wrote: \(accepted)")
        XCTAssertFalse(accepted.contains("invalid batch items"), accepted)
        for item in every {
            let message = await refusal([item, item])
            XCTAssertTrue(message.contains("not found"), "\(item.wireKind): \(message)")
        }
        // One item goes to Rust as it is, and Rust, not Swift, refuses it.
        let single = await refusal([every[0]])
        XCTAssertTrue(single.contains("at least"), single)
        withExtendedLifetime(signer) {}
    }

    // MARK: Building blocks

    func testShouldCollectItemsInOrder() {
        let first = BatchItem.tokenBurn(contractId: Self.id(3), tokenPosition: 0, amount: 1)
        let second = BatchItem.documentDelete(contractId: Self.id(3), documentType: "note", documentId: Self.id(9))
        var builder = BatchBuilder().adding(first).adding(second)
        XCTAssertEqual(builder.items, [first, second])
        builder.add(first)
        builder.remove(at: 0)
        XCTAssertEqual(builder.items, [second, first])
        XCTAssertEqual(BatchBuilder([second]).items, [second])
    }

    func testShouldKeepIntegersExact() throws {
        let value = try BatchJSONValue(json: #"[18446744073709551615, -9223372036854775808, 1, 1.5, true, null, "s"]"#)
        XCTAssertEqual(value, [.uint(UInt64.max), .int(Int64.min), 1, 1.5, true, nil, "s"])
        // Foundation reads an integral number as an integer however it is
        // written; only a number with no integral value is a double.
        XCTAssertEqual(try BatchJSONValue(json: "[1.0, 1e0, -2.0, 1.5, 1e20]"), [1, 1, -2, 1.5, 1e20])
        XCTAssertEqual(try BatchJSONValue(json: value.jsonString()), value)
        XCTAssertEqual(try BatchJSONValue.object(json: #"{"a": {"b": [1]}}"#), ["a": ["b": [1]]])
        XCTAssertThrowsError(try BatchJSONValue.object(json: "[1]"))
    }
}

private extension BatchJSONValue {
    var arrayElements: [BatchJSONValue]? {
        if case .array(let elements) = self { return elements }
        return nil
    }

    var objectFields: [String: BatchJSONValue]? {
        if case .object(let fields) = self { return fields }
        return nil
    }
}
