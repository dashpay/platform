import DashSDKFFI
import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// The contracts saved on an earlier run are known to the SDK after every
/// start: before the SDK has learned the network's protocol version, and with
/// no network at all. One was saved in the form protocol version 16 stores
/// contracts in, which the version an SDK starts with cannot read; it once
/// kept every saved contract from loading (#7843).
///
/// The SDK is on a local network that nothing serves, so it never learns
/// another version than the one it starts with.
@MainActor
final class StoredContractsTests: XCTestCase {

    /// A contract with one document type, `note`, whose `message` is a text.
    private struct Saved {
        let id: String
        let serialization: String
    }

    /// As protocol version 14 stores a contract.
    private static let earlier = Saved(
        id: "9ifH6q5M7GtANtt3jXY48mMnLqzMJbY1uyjztHAcdsHA",
        serialization: """
            01818996d5a27d4fdf339ec6a6f8d55ff9a491cec041cfab93cc1cc48c7a57e6a1020000000001010000010001676767\
            67676767676767676767676767676767676767676767676767676767670001046e6f7465160412047479706512066f62\
            6a656374120a70726f70657274696573160112076d65737361676516031204747970651206737472696e6712096d6178\
            4c656e677468057e1208706f736974696f6e050012087265717569726564150112076d65737361676512146164646974\
            696f6e616c50726f70657274696573130000000000000000000000
            """
    )

    /// As protocol version 16 stores a contract.
    private static let later = Saved(
        id: "2mXMyS27BMfTWiJXmHxHXg8D2ziqQekAaMSpJSZNguNJ",
        serialization: """
            031a43928f4f4961037ec54db1efb40c0634fc7684c5157a40b5345a8a7875624b020000000001010000010001676767\
            67676767676767676767676767676767676767676767676767676767670001046e6f74650001076d6573736167650700\
            00003f0101076d65737361676500000000000000000000
            """
    )

    private var restoreEndpoints: (() -> Void)?
    private var savedNetwork: Any?
    /// Held for the whole test, as the app holds its own: a context does not
    /// keep its store alive.
    private var container: ModelContainer!

    override func setUp() async throws {
        container = try DashModelContainer.createInMemory()
        restoreEndpoints = AppStateSdkRebuildTests.pinLoopbackEndpoints()
        savedNetwork = UserDefaults.standard.object(forKey: "currentNetwork")
        UserDefaults.standard.set(Int(Network.regtest.rawValue), forKey: "currentNetwork")
    }

    override func tearDown() async throws {
        UserDefaults.standard.set(savedNetwork, forKey: "currentNetwork")
        restoreEndpoints?()
    }

    func testShouldKnowEverySavedContractAfterAStartWithoutANetwork() async throws {
        let sdk = try await startApp(with: [Self.earlier, Self.later])

        XCTAssertNoThrow(try writeNote(of: Self.earlier.id, with: sdk))
        XCTAssertNoThrow(try writeNote(of: Self.later.id, with: sdk))
    }

    /// A saved contract nothing can read costs only itself.
    func testShouldKnowTheOtherSavedContractsWhenOneCannotBeRead() async throws {
        let damaged = Saved(
            id: Data(repeating: 0x68, count: 32).toBase58String(),
            serialization: String(repeating: "ff", count: 64)
        )

        let sdk = try await startApp(with: [damaged, Self.earlier, Self.later])

        XCTAssertNoThrow(try writeNote(of: Self.earlier.id, with: sdk))
        XCTAssertNoThrow(try writeNote(of: Self.later.id, with: sdk))
        XCTAssertThrowsError(try writeNote(of: damaged.id, with: sdk))
    }

    /// The saved contracts are loaded again once the SDK has asked for the
    /// network's version, so they are read as that version reads them. Shown
    /// by a contract saved after the first load, in the turn that publishes
    /// the SDK.
    func testShouldLoadTheSavedContractsAgainAfterTheVersionIsAsked() async throws {
        let appState = AppState()
        let context = container.mainContext
        var saving: Result<Void, Error>?
        let published = appState.$sdk.compactMap { $0 }.first().sink { _ in
            saving = Result { try self.save([Self.later], in: context) }
        }
        defer { published.cancel() }

        appState.initializeSDK(modelContext: context)
        for _ in 0..<300 where appState.platformProtocolVersion == nil {
            try await Task.sleep(for: .milliseconds(100))
        }

        try XCTUnwrap(saving).get()
        XCTAssertNotNil(appState.platformProtocolVersion)
        let sdk = try XCTUnwrap(appState.sdk)
        XCTAssertNoThrow(try writeNote(of: Self.later.id, with: sdk))
    }

    // MARK: - Helpers

    private func save(_ contracts: [Saved], in context: ModelContext) throws {
        for saved in contracts {
            let row = PersistentDataContract(
                id: try XCTUnwrap(Data.identifier(fromBase58: saved.id)),
                name: "Notes",
                serializedContract: Data("{}".utf8),
                network: .regtest
            )
            row.binarySerialization = try XCTUnwrap(Data(hexString: saved.serialization))
            context.insert(row)
        }
        try context.save()
    }

    /// Start the app's state as `SwiftExampleAppApp.bootstrap` does, on a
    /// store that holds `contracts`, and return the SDK it publishes.
    private func startApp(with contracts: [Saved]) async throws -> SDK {
        let context = container.mainContext
        try save(contracts, in: context)

        let appState = AppState()
        appState.initializeSDK(modelContext: context)
        for _ in 0..<100 where appState.sdk == nil { try await Task.sleep(for: .milliseconds(100)) }
        return try XCTUnwrap(appState.sdk, appState.errorMessage)
    }

    /// Build a `note` as the document screens do. Rust takes its contract
    /// from the SDK's context and asks no network for it.
    private func writeNote(of contractId: String, with sdk: SDK) throws {
        let handle = try XCTUnwrap(sdk.handle)
        let owner = Data(repeating: 0x11, count: 32).toBase58String()
        let result = contractId.withCString { contractId in
            "note".withCString { type in
                owner.withCString { owner in
                    #"{"message":"hello"}"#.withCString { properties in
                        var params = DashSDKDocumentCreateParams(
                            data_contract_id: contractId,
                            document_type: type,
                            owner_identity_id: owner,
                            properties_json: properties
                        )
                        return dash_sdk_document_create(handle, &params)
                    }
                }
            }
        }
        if let error = result.error {
            defer { dash_sdk_error_free(error) }
            throw SDKError.internalError(String(cString: error.pointee.message))
        }
        let created = try XCTUnwrap(result.data).assumingMemoryBound(to: DashSDKDocumentCreateResult.self)
        dash_sdk_document_free(created.pointee.document_handle)
        dash_sdk_document_create_result_free(created)
    }
}
