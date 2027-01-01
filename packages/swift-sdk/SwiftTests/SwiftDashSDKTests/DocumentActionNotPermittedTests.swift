import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

final class DocumentActionNotPermittedTests: XCTestCase {
    private let document = String(repeating: "1", count: 32)
    private let actor = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"

    private var fields: [String: Any] {
        ["type": "documentActionNotPermitted", "documentId": document, "documentTypeName": "page",
         "action": "replace", "actorId": actor, "reason": "FieldsNotGranted"]
    }

    private func json(_ values: [String: Any]) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: values), as: UTF8.self)
    }

    private func check(_ value: DocumentActionNotPermitted?, reason: DocumentActionNotPermitted.Reason) {
        XCTAssertEqual(value?.documentId, document)
        XCTAssertEqual(value?.documentTypeName, "page")
        XCTAssertEqual(value?.action, "replace")
        XCTAssertEqual(value?.actorId, actor)
        XCTAssertEqual(value?.reason, reason)
    }

    private func errors(_ text: String?, code: UInt32 = 40156) -> [PlatformConsensusError?] {
        let detail = text.flatMap { strdup($0) }
        defer { free(detail) }
        let sdk = DashSDKError(
            code: DashSDKErrorCode(rawValue: 5), message: nil, consensus_code: code,
            consensus_kind: ConsensusErrorKindState, consensus_detail: detail, refusal_receipt: nil,
            refusal_state_around_block: nil)
        let wallet = PlatformWalletFFIResult(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN, message: nil,
            consensus_code: code, consensus_kind: PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_STATE,
            payment_delivery: PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_UNKNOWN,
            held_asset_lock: OutPointFFI(), retryable: false, platform_refusal: false, consensus_detail: detail)
        let verdict = PlatformConsensusError(ffi: wallet)
        return [
            PlatformConsensusError(ffi: sdk), verdict, SDKError.fromDashSDKError(sdk).consensusError,
            PlatformWalletError(code: .errorUnknown, message: "refused", consensus: verdict, payment: nil).consensusError,
        ]
    }

    func testShouldReadBothReasonsThroughBothFFIs() throws {
        for reason in [DocumentActionNotPermitted.Reason.fieldsNotGranted, .notPermitted] {
            var values = fields
            values["reason"] = reason.rawValue
            for verdict in errors(try json(values)) {
                XCTAssertEqual(verdict?.code, 40156)
                XCTAssertEqual(verdict?.kind, .state)
                check(verdict?.documentActionNotPermitted, reason: reason)
            }
        }
    }

    func testShouldDiscardOnlyAnUnreadableOrUnrelatedDetail() throws {
        var invalid: [String?] = [nil, "{", "[]", "1", "null"]
        for key in fields.keys {
            var values = fields
            values[key] = nil
            invalid.append(try json(values))
            values[key] = 7
            invalid.append(try json(values))
        }
        for key in ["reason", "type"] {
            var values = fields
            values[key] = "future"
            invalid.append(try json(values))
        }
        for text in invalid {
            for verdict in errors(text) {
                XCTAssertEqual(verdict, PlatformConsensusError(code: 40156, kind: .state))
            }
        }
        let valid = try json(fields)
        for verdict in errors(valid, code: 0) { XCTAssertNil(verdict) }
        for verdict in errors(valid, code: 40722) {
            XCTAssertEqual(verdict, PlatformConsensusError(code: 40722, kind: .state))
        }
    }

    func testShouldKeepTheTypedRefusalAfterTheErrorIsReleased() throws {
        let text = try json(fields)
        for transition in [true, false] {
            let message = try XCTUnwrap(strdup("refused"))
            let detail = try XCTUnwrap(strdup(text))
            let error = DashSDKError(
                code: DashSDKErrorCode(rawValue: 5), message: message, consensus_code: 40156,
                consensus_kind: ConsensusErrorKindState, consensus_detail: detail, refusal_receipt: nil,
                refusal_state_around_block: nil)
            let saved = transition
                ? SDKError.stateTransitionFailure(String(cString: message), ffiError: error, otherwise: SDKError.protocolError)
                : SDKError.fromDashSDKError(error)
            memset(message, 0, strlen(message))
            memset(detail, 0, strlen(detail))
            free(message)
            free(detail)
            guard case .consensusRejection(let verdict, let rendered) = saved else {
                return XCTFail("Expected a consensus rejection")
            }
            XCTAssertEqual(rendered, "refused")
            check(verdict.documentActionNotPermitted, reason: .fieldsNotGranted)
        }
    }

    func testShouldKeepABatchRefusalEvenWithAnUnreadableDetail() throws {
        var incomplete = fields
        incomplete["actorId"] = nil
        for (detail, code, present) in [
            (try json(fields), 40156, true), ("null", 40156, false), ("", 40156, false),
            ("1", 40156, false), (try json(incomplete), 40156, false), (try json(fields), 40722, false),
        ] {
            let extra = detail.isEmpty ? "" : ",\"consensus_detail\":\(detail)"
            let envelope = """
            {"intent":null,"error":{"type":"refused","tag":1,"consensus_code":\(code),"consensus_kind":"state",
             "message":"refused","item_index":1,"receipt":null,"proved_included_paid":false\(extra)}}
            """
            let error = BatchError(nativeMessage: "batch refused", envelopeJSON: envelope)
            guard case .refused(let refusal, nil) = error else { return XCTFail("Expected refusal, got \(error)") }
            XCTAssertNil(refusal.receipt)
            XCTAssertFalse(refusal.provedIncludedPaid)
            XCTAssertEqual(refusal.hint.consensusCode, UInt32(code))
            XCTAssertEqual(refusal.hint.consensusKind, "state")
            XCTAssertEqual(refusal.hint.message, "refused")
            XCTAssertEqual(refusal.hint.itemIndex, 1)
            if present {
                check(refusal.hint.documentActionNotPermitted, reason: .fieldsNotGranted)
            } else {
                XCTAssertNil(refusal.hint.documentActionNotPermitted)
            }
        }
    }
}
