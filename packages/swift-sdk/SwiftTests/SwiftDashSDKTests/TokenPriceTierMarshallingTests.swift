import DashSDKFFI
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for what `ManagedPlatformWallet.tokenSetPriceTiers` hands
/// to the `rs-platform-wallet-ffi` `platform_wallet_token_set_price_tiers`
/// function: one `TokenPriceTierFFI` row per tier, as given.
///
/// The rows are the ones the FFI's
/// `packages/rs-platform-wallet-ffi/src/tokens/set_price.rs` tests decode.
/// No wallet handle, no network.
final class TokenPriceTierMarshallingTests: XCTestCase {
    func testShouldMapEachTierToOneRowWithItsAmountAndPrice() {
        let rows = TokenPriceTier.ffiRows([
            TokenPriceTier(minimumAmount: 1, pricePerToken: 100),
            TokenPriceTier(minimumAmount: 10, pricePerToken: 80),
        ])

        XCTAssertEqual(rows.count, 2)
        XCTAssertEqual(rows[0].amount, 1)
        XCTAssertEqual(rows[0].price, 100)
        XCTAssertEqual(rows[1].amount, 10)
        XCTAssertEqual(rows[1].price, 80)
    }

    /// Ordering, duplicate amounts and the values themselves are for Rust
    /// and Platform to judge: the wrapper passes the list through untouched.
    func testShouldKeepTheOrderDuplicatesAndExtremesAsGiven() {
        let rows = TokenPriceTier.ffiRows([
            TokenPriceTier(minimumAmount: 100, pricePerToken: 50),
            TokenPriceTier(minimumAmount: 0, pricePerToken: 0),
            TokenPriceTier(minimumAmount: 100, pricePerToken: 40),
            TokenPriceTier(minimumAmount: .max, pricePerToken: .max),
        ])

        XCTAssertEqual(rows.map(\.amount), [100, 0, 100, .max])
        XCTAssertEqual(rows.map(\.price), [50, 0, 40, .max])
    }

    func testShouldSendNoRowsForNoTiers() {
        XCTAssertTrue(TokenPriceTier.ffiRows([]).isEmpty)
    }

    /// The Rust struct is two `u64`s (its own test pins 16 bytes); the
    /// imported C struct must agree, or the array would be read misaligned.
    func testShouldLayARowOutAsTwoUInt64s() {
        XCTAssertEqual(MemoryLayout<TokenPriceTierFFI>.size, 16)
        XCTAssertEqual(MemoryLayout<TokenPriceTierFFI>.stride, 16)
    }

    // MARK: Arguments the C call cannot carry

    private let id32 = Data(repeating: 7, count: 32)

    private func require(
        identityId: Data? = nil,
        contractId: Data? = nil,
        publicNote: String? = nil,
        groupAction: GroupActionMode = .none
    ) throws {
        try ManagedPlatformWallet.requireTokenSetPriceTiersArguments(
            identityId: identityId ?? id32,
            contractId: contractId ?? id32,
            publicNote: publicNote,
            groupAction: groupAction
        )
    }

    private func assertInvalidParameter(
        _ expression: @autoclosure () throws -> Void,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertThrowsError(try expression(), file: file, line: line) { error in
            guard case PlatformWalletError.invalidParameter = error else {
                return XCTFail("expected invalidParameter, got \(error)", file: file, line: line)
            }
        }
    }

    func testShouldAcceptArgumentsTheCallCanCarry() throws {
        try require()
        try require(publicNote: "weekly price", groupAction: .propose(position: 1))
        try require(
            groupAction: .signExisting(position: 1, actionId: id32, actionIsProposer: false)
        )
    }

    /// Lowering a wrong-length id traps, so it is refused first.
    func testShouldThrowForAnIdThatIsNot32Bytes() {
        let short = Data(repeating: 7, count: 31)
        assertInvalidParameter(try require(identityId: short))
        assertInvalidParameter(try require(contractId: Data()))
        assertInvalidParameter(
            try require(
                groupAction: .signExisting(position: 1, actionId: short, actionIsProposer: true)
            )
        )
    }

    /// The C string would end at the NUL and Platform would get the prefix.
    func testShouldThrowForAPublicNoteContainingNUL() {
        assertInvalidParameter(try require(publicNote: "visible\u{0}hidden"))
    }
}
