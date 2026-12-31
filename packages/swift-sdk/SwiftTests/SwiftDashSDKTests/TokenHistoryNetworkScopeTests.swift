import SwiftData
import XCTest

@testable import SwiftDashSDK

/// A stored token history row carries no network of its own: it is reached
/// only through its token row. `PersistentTokenHistoryEvent.historyPredicate`
/// scopes it by the token row's contract's network, the network the stored
/// token list selects by.
@MainActor
final class TokenHistoryNetworkScopeTests: XCTestCase {

    private let testnetContractId = Data(repeating: 0xC1, count: 32)
    /// Shares its first 31 bytes with the testnet contract, so the two token
    /// rows' ids share a prefix and differ only inside it.
    private let mainnetContractId = Data(repeating: 0xC1, count: 31) + Data([0xC2])
    private let orphanContractId = Data(repeating: 0xC3, count: 32)
    private let performer = Data(repeating: 0x01, count: 32)

    private struct Fixture {
        let container: ModelContainer
        let testnetToken: Data
        let testnetEvents: Set<UUID>
        let mainnetToken: Data
        let mainnetEvents: Set<UUID>
        let orphanToken: Data
    }

    /// A token row on testnet with two history events, a token row on
    /// mainnet with one, and a token row whose contract is missing with one.
    private func makeFixture() throws -> Fixture {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)

        func tokenRow(contractId: Data, network: Network?, events: Int) -> (Data, Set<UUID>) {
            let token = PersistentToken(contractId: contractId, position: 0, name: "Fixture", baseSupply: "0")
            context.insert(token)
            if let network {
                let contract = PersistentDataContract(
                    id: contractId,
                    name: "Fixture",
                    serializedContract: Data(),
                    network: network
                )
                context.insert(contract)
                token.dataContract = contract
            }
            var ids = Set<UUID>()
            for _ in 0..<events {
                let event = PersistentTokenHistoryEvent(eventType: .mint, performedByIdentity: performer)
                context.insert(event)
                event.token = token
                ids.insert(event.id)
            }
            return (token.id, ids)
        }

        let (testnetToken, testnetEvents) = tokenRow(contractId: testnetContractId, network: .testnet, events: 2)
        let (mainnetToken, mainnetEvents) = tokenRow(contractId: mainnetContractId, network: .mainnet, events: 1)
        let (orphanToken, _) = tokenRow(contractId: orphanContractId, network: nil, events: 1)
        try context.save()

        XCTAssertEqual(
            testnetToken.prefix(31), mainnetToken.prefix(31),
            "the two token rows' ids share a prefix"
        )
        XCTAssertNotEqual(testnetToken, mainnetToken)

        return Fixture(
            container: container,
            testnetToken: testnetToken,
            testnetEvents: testnetEvents,
            mainnetToken: mainnetToken,
            mainnetEvents: mainnetEvents,
            orphanToken: orphanToken
        )
    }

    private func events(_ fixture: Fixture, tokenRowId: Data, network: Network) throws -> Set<UUID> {
        let rows = try ModelContext(fixture.container).fetch(
            PersistentTokenHistoryEvent.historyFetchDescriptor(tokenRowId: tokenRowId, network: network)
        )
        return Set(rows.map(\.id))
    }

    func testShouldReturnTheTestnetTokenRowsEventsOnTestnet() throws {
        let fixture = try makeFixture()

        XCTAssertEqual(
            try events(fixture, tokenRowId: fixture.testnetToken, network: .testnet),
            fixture.testnetEvents
        )
    }

    func testShouldReturnNoEventsForTheTestnetTokenRowOnMainnet() throws {
        let fixture = try makeFixture()

        XCTAssertEqual(try events(fixture, tokenRowId: fixture.testnetToken, network: .mainnet), [])
    }

    func testShouldReturnOnlyTheMainnetTokenRowsOwnEventsOnMainnet() throws {
        let fixture = try makeFixture()

        XCTAssertEqual(
            try events(fixture, tokenRowId: fixture.mainnetToken, network: .mainnet),
            fixture.mainnetEvents
        )
        XCTAssertEqual(try events(fixture, tokenRowId: fixture.mainnetToken, network: .testnet), [])
    }

    func testShouldReturnNothingForATokenRowWhoseContractIsMissing() throws {
        let fixture = try makeFixture()

        for network in Network.allCases {
            XCTAssertEqual(
                try events(fixture, tokenRowId: fixture.orphanToken, network: network), [],
                "\(network)"
            )
        }
    }

    /// The predicate itself, without the descriptor convenience.
    func testShouldMatchThePredicateAsTheDescriptorDoes() throws {
        let fixture = try makeFixture()

        let rows = try ModelContext(fixture.container).fetch(
            FetchDescriptor(
                predicate: PersistentTokenHistoryEvent.historyPredicate(
                    tokenRowId: fixture.testnetToken,
                    network: .testnet
                )
            )
        )
        XCTAssertEqual(Set(rows.map(\.id)), fixture.testnetEvents)
    }
}
