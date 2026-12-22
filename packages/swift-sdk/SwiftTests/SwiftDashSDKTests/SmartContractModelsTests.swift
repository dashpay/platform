import Foundation
import XCTest
@testable import SwiftDashSDK

/// The smart contract types against `golden.json`, which rs-dpp's own types
/// wrote (`packages/rs-dpp/src/smart_contract/golden.rs`). No SDK handle, no
/// network.
final class SmartContractModelsTests: XCTestCase {

    /// The samples of one section.
    private func golden(_ section: String) throws -> [BatchJSONValue] {
        // SwiftDashSDKTests -> SwiftTests -> swift-sdk -> packages
        let packages = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let file = packages.appendingPathComponent("rs-dpp/src/smart_contract/golden.json")
        let sections = try BatchJSONValue.object(
            json: String(contentsOf: file, encoding: .utf8)
        )
        guard case .array(let samples)? = sections[section], !samples.isEmpty else {
            throw BatchJSONShapeError(description: "no sample in \(section)")
        }
        return samples
    }

    private func decodeAll<T: Decodable>(_ type: T.Type, _ section: String) throws -> [T] {
        try golden(section).map {
            try DecisionProposalJSON.decode(type, from: $0.jsonString())
        }
    }

    /// Numbers by their digits: Rust writes those beyond 2^53 - 1 as strings
    /// and reads both.
    private func comparable(_ value: BatchJSONValue) -> BatchJSONValue {
        switch value {
        case .int(let number): return .string(String(number))
        case .uint(let number): return .string(String(number))
        case .array(let values): return .array(values.map(comparable))
        case .object(let fields): return .object(fields.mapValues(comparable))
        case .null, .bool, .double, .string: return value
        }
    }

    private func assertWrites<T: Encodable>(
        _ value: T, _ sample: BatchJSONValue, line: UInt = #line
    ) throws {
        let written = try BatchJSONValue(json: SmartContractJSON.encode(value))
        XCTAssertEqual(comparable(written), comparable(sample), line: line)
    }

    func testShouldDecodeEveryOutcome() throws {
        let outcomes = try decodeAll(SmartContractActionOutcome.self, "outcomes")
        XCTAssertTrue(outcomes.contains { if case .called = $0 { true } else { false } })
        XCTAssertTrue(outcomes.contains { if case .codeStored = $0 { true } else { false } })
        XCTAssertTrue(outcomes.contains { if case .stateChanged = $0 { true } else { false } })
        XCTAssertTrue(outcomes.contains { if case .versionChanged = $0 { true } else { false } })
        XCTAssertTrue(outcomes.contains { if case .jobCancelled = $0 { true } else { false } })
        XCTAssertTrue(outcomes.contains { if case .deposited = $0 { true } else { false } })
        XCTAssertTrue(outcomes.contains { if case .actionProposed = $0 { true } else { false } })
    }

    func testShouldDecodeEveryStoredShape() throws {
        XCTAssertFalse(try decodeAll(ContractExecutionState.self, "states").isEmpty)
        XCTAssertFalse(try decodeAll(ContractReceipt.self, "receipts").isEmpty)
        XCTAssertFalse(try decodeAll(ContractJob.self, "jobs").isEmpty)
        XCTAssertFalse(try decodeAll(StoredContractVote.self, "votes").isEmpty)
    }

    func testShouldRoundTripAManifest() throws {
        for sample in try golden("versions") {
            guard case .object(let fields) = sample, let manifest = fields["manifest"] else {
                return XCTFail("a version without a manifest")
            }
            let version = try DecisionProposalJSON.decode(
                ContractVersion.self, from: sample.jsonString()
            )
            try assertWrites(version.manifest, manifest)
        }
    }

    func testShouldRoundTripTheSubjectOfAPoll() throws {
        for sample in try golden("polls") {
            guard case .object(let fields) = sample, let subject = fields["subject"] else {
                return XCTFail("a poll without a subject")
            }
            let poll = try DecisionProposalJSON.decode(ContractPoll.self, from: sample.jsonString())
            try assertWrites(poll.subject, subject)
        }
    }

    /// Every action but a call, built from the fields of its sample.
    func testShouldWriteEveryActionAsRustReadsIt() throws {
        var written = Set<String>()
        for sample in try golden("actions") {
            let fields = try BatchJSONObject(sample, path: "action")
            func decode<T: Decodable>(_ key: String, as type: T.Type = T.self) throws -> T {
                try DecisionProposalJSON.decode(type, from: fields.value(key).jsonString())
            }
            let type = try fields.string("$type")
            let action: SmartContractAction
            switch type {
            case "call": continue
            case "storeCode":
                action = .storeCode(modules: try decode("modules"))
            case "deploy":
                action = .deploy(manifest: try decode("manifest"), modules: try decode("modules"))
            case "cancelPendingVersion":
                action = .cancelPendingVersion(version: try fields.uint32("version"))
            case "setVersionStatus":
                action = .setVersionStatus(
                    version: try fields.uint32("version"),
                    status: try XCTUnwrap(ContractVersionStatus(rawValue: fields.string("status")))
                )
            case "cancelJob":
                action = .cancelJob(jobId: try fields.string("jobId"))
            case "deposit":
                action = .deposit(
                    bucket: try fields.string("bucket"), amounts: try decode("amounts")
                )
            case "proposeNetworkAction":
                action = .proposeNetworkAction(try decode("networkAction"))
            default: return XCTFail("no action of this SDK writes \(type)")
            }
            try assertWrites(action, sample)
            written.insert(type)
        }
        XCTAssertEqual(written.count, 7)
    }

    func testShouldWriteACallWithOnlyWhatItWasGiven() throws {
        let call = ContractCall(
            method: "game.play",
            arguments: [
                3,
                .contractIdentifier("11111111111111111111111111111111"),
                .contractBytes(Data([1, 2])),
                .contractInteger(digits: "1267650600228229401496703205376"),
                .contractFloat(2),
            ],
            maxFee: 5,
            rights: [.pull(ContractAmount(asset: .credits, amount: 9))]
        )
        try assertWrites(call, [
            "method": "game.play",
            "arguments": [
                3,
                ["$identifier": "11111111111111111111111111111111"],
                ["$bytes": "AQI="],
                ["$integer": "1267650600228229401496703205376"],
                ["$float": 2],
            ],
            "maxFee": 5,
            "deposits": [],
            "rights": [
                ["$type": "pull", "amount": ["asset": ["$type": "credits"], "amount": 9]]
            ],
        ])
    }

    func testShouldKeepAmountsOfMoreThan63Bits() throws {
        let amount = try DecisionProposalJSON.decode(
            ContractAmount.self,
            from: #"{"asset":{"$type":"credits"},"amount":"18446744073709551615"}"#
        )
        XCTAssertEqual(amount.amount, .max)
    }

    func testShouldDecodeTheResultOfACallWithoutAReceipt() throws {
        let result = try DecisionProposalJSON.decode(
            ContractCallResult.self,
            from: #"{"returned":null,"receiptId":"abc","receipt":null}"#
        )
        XCTAssertEqual(result.receiptId, "abc")
        XCTAssertNil(result.returned)
        XCTAssertNil(result.receipt)
    }

    func testShouldRefuseAVariantItDoesNotKnow() {
        for json in [#""some""#, #"{"listed":[],"any":null}"#, #"{"none":null}"#] {
            XCTAssertThrowsError(
                try DecisionProposalJSON.decode(ContractTokenDeposits.self, from: json), json
            )
        }
    }
}
