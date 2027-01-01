import SwiftData
import SwiftUI
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// A contract opened from a search result is in a throwaway store, and the
/// screens below it still find the wallet's identities (TEST_PLAN DC-02).
/// Shown by a group whose member is one of them: only then does its row open
/// the identity.
@MainActor
final class ContractPreviewScreensTests: XCTestCase {
    private var previousNetwork: Any?
    private var store: WalletManagerStore!
    private var container: ModelContainer!
    private var screens: HostedScreens!

    override func setUp() async throws {
        previousNetwork = UserDefaults.standard.object(forKey: "currentNetwork")
        UserDefaults.standard.set(Int(Network.regtest.rawValue), forKey: "currentNetwork")
    }

    override func tearDown() async throws {
        screens?.close()
        screens = nil
        await store?.activeManager.shutdown()
        store = nil
        container = nil
        UserDefaults.standard.set(previousNetwork, forKey: "currentNetwork")
    }

    func testShouldFindTheWalletsIdentityBelowAPreview() async throws {
        let identityId = Data(repeating: 0x11, count: 32)
        container = try DashModelContainer.createInMemory()
        container.mainContext.insert(PersistentIdentity(identityId: identityId, network: .regtest))
        try container.mainContext.save()

        let sdk = try SDK(network: .regtest, contextProvider: .spv)
        store = WalletManagerStore(modelContainer: container, makeSdk: { _ in sdk })
        try await store.activate(network: .regtest, sdk: sdk)
        let appState = AppState()
        appState.sdk = sdk

        let previewed = PersistentDataContract(
            id: Data(repeating: 0xC7, count: 32),
            name: "Previewed",
            serializedContract: Data("{}".utf8),
            network: .regtest
        )
        previewed.groups = ["0": ["members": [identityId.toBase58String(): 1], "requiredPower": 1]]
        let previewContext = try ContractDownloader.previewStore(sdkGeneration: -1).mainContext
        previewContext.insert(previewed)
        try previewContext.save()

        screens = try await HostedScreens.show(
            ContractPreviewSheet(
                preview: ContractPreviewState(
                    contractIdBase58: previewed.idBase58,
                    contract: previewed,
                    sdkGeneration: appState.sdkGeneration
                ),
                onSave: {},
                isSaving: false
            )
            .environmentObject(appState)
            .environmentObject(store)
            .environmentObject(store.activeManager)
            .environmentObject(TransitionState())
            .environmentObject(ShieldedService())
            .environmentObject(PlatformBalanceSyncService())
            .environmentObject(AppUIState())
            .environment(\.modelContext, container.mainContext))
        try await screens.waitForTitle("Contract Details")
        // After the configuration and the information
        try await screens.open(section: 2, title: "Group 0")
        // After the group itself
        try await screens.open(section: 1, title: "Identity Details")
    }
}
