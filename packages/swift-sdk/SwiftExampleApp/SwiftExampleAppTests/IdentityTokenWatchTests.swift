import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Which identities and tokens `IdentityTokenWatch.refresh` registers with the
/// token sync. Rust starts every launch with an empty registry, so a balance
/// follows a transfer only for what is registered here.
@MainActor
final class IdentityTokenWatchTests: XCTestCase {
    private var context: ModelContext!
    private var registered: [Identifier: Set<Identifier>] = [:]

    override func setUp() async throws {
        context = ModelContext(try DashModelContainer.createInMemory())
        registered = [:]
    }

    override func tearDown() async throws {
        context = nil
    }

    private func id(_ byte: UInt8) -> Data {
        Data(repeating: byte, count: 32)
    }

    /// An identity owned by a wallet, or with `owned` false one that was only
    /// loaded or observed.
    private func insertIdentity(_ byte: UInt8, owned: Bool = true, network: Network = .testnet) {
        let identity = PersistentIdentity(identityId: id(byte), network: network)
        context.insert(identity)
        guard owned else { return }
        let wallet = PersistentWallet(walletId: id(100 + byte), network: network)
        context.insert(wallet)
        identity.wallet = wallet
    }

    private func insertContract(_ byte: UInt8, positions: [Int], network: Network = .testnet) {
        let contract = PersistentDataContract(
            id: id(byte), name: "Contract \(byte)", serializedContract: Data(), network: network)
        context.insert(contract)
        for position in positions {
            let token = PersistentToken(
                contractId: id(byte), position: position, name: "Token", baseSupply: "1")
            context.insert(token)
            token.dataContract = contract
        }
    }

    /// A stand-in for Rust's token id: the contract id with byte 0 replaced.
    private func tokenId(_ contract: UInt8, _ position: UInt8) -> Data {
        var bytes = id(contract)
        bytes[0] = 100 + position
        return bytes
    }

    @discardableResult
    private func refresh(
        including identityId: Data? = nil,
        watched: [Identifier: Set<Identifier>] = [:]
    ) throws -> Bool {
        try context.save()
        return try IdentityTokenWatch.refresh(
            in: context,
            network: .testnet,
            including: identityId,
            watched: watched,
            calculateTokenId: { contractId, position in
                var bytes = try XCTUnwrap(Data.identifier(fromBase58: contractId))
                bytes[0] = 100 + UInt8(position)
                return bytes.toBase58String()
            },
            register: { self.registered[$0] = Set($1) }
        )
    }

    func testRegistersEveryWalletIdentityWithEverySavedToken() throws {
        insertIdentity(1)
        insertIdentity(2)
        insertContract(10, positions: [0, 1])
        insertContract(11, positions: [0])

        try refresh()

        let tokens: Set<Data> = [tokenId(10, 0), tokenId(10, 1), tokenId(11, 0)]
        XCTAssertEqual(registered, [id(1): tokens, id(2): tokens])
    }

    func testLeavesOutOtherNetworksAndIdentitiesNoWalletOwns() throws {
        insertIdentity(1)
        insertIdentity(2, network: .devnet)
        insertIdentity(3, owned: false)
        insertContract(10, positions: [0])
        insertContract(11, positions: [0], network: .devnet)

        try refresh()

        XCTAssertEqual(registered, [id(1): [tokenId(10, 0)]])
    }

    func testFollowsAnIdentityNoWalletOwnsWhenAScreenShowsIt() throws {
        insertIdentity(1, owned: false)
        insertContract(10, positions: [0])

        try refresh(including: id(1))

        XCTAssertEqual(registered, [id(1): [tokenId(10, 0)]])
    }

    func testDoesNotRegisterAnIdentityThatIsNotStored() throws {
        insertContract(10, positions: [0])

        try refresh(including: id(1), watched: [id(1): []])

        XCTAssertTrue(registered.isEmpty)
    }

    func testLeavesAnUnchangedWatchAlone() throws {
        insertIdentity(1)
        insertIdentity(2)
        insertContract(10, positions: [0])

        XCTAssertTrue(try refresh(watched: [id(1): [tokenId(10, 0)]]))
        XCTAssertEqual(registered, [id(2): [tokenId(10, 0)]])

        registered = [:]
        XCTAssertFalse(
            try refresh(watched: [id(1): [tokenId(10, 0)], id(2): [tokenId(10, 0)]]))
        XCTAssertTrue(registered.isEmpty)
    }

    func testStopsWatchingTheTokensOfADeletedContract() throws {
        insertIdentity(1)
        insertIdentity(2, owned: false)

        try refresh(watched: [id(1): [tokenId(10, 0)], id(2): [tokenId(10, 0)]])

        XCTAssertEqual(registered, [id(1): [], id(2): []])
    }

    func testSkipsATokenWithAMalformedPosition() throws {
        insertIdentity(1)
        insertContract(10, positions: [0, -1, 65_536])

        try refresh()

        XCTAssertEqual(registered, [id(1): [tokenId(10, 0)]])
    }
}
