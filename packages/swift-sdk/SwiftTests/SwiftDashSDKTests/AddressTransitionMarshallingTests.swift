import DashSDKFFI
import XCTest
@testable import SwiftDashSDK

/// What the raw address transitions in `Addresses` hand to the
/// `dash_sdk_address_*` and address-funded identity entry points: rows whose
/// pointers stay valid for the whole call, every byte string whole, and an
/// empty one as a present row with no bytes rather than as no row.
///
/// The marshalling tests run without a network. The `Addresses` tests run
/// against the FFI mock with no vectors: a call that gets as far as DAPI
/// fails with a missing-expectation error, which proves it passed every
/// check before it.
final class AddressTransitionMarshallingTests: XCTestCase {
    override class func setUp() {
        super.setUp()
        SDK.initialize()
    }

    /// P2PKH storage form: type byte 0x00 and a 20-byte hash.
    private let p2pkh = Data([0x00] + [UInt8](repeating: 0x11, count: 20))
    /// P2PQKH storage form: type byte 0x02 and a 32-byte hash.
    private let p2pqkh = Data([0x02] + [UInt8](repeating: 0x22, count: 32))
    /// P2PQSH storage form: type byte 0x03 and a 32-byte hash.
    private let p2pqsh = Data([0x03] + [UInt8](repeating: 0x33, count: 32))
    private let privateKey = Data(repeating: 0x11, count: 32)

    private func bytes(_ pointer: UnsafePointer<UInt8>?, _ length: UInt) -> Data? {
        guard let pointer else { return nil }
        return Data(bytes: pointer, count: Int(length))
    }

    /// Every input row points at its own address and key, a short (inline)
    /// address included, and every output row at its own address, the
    /// 33-byte one whole.
    func testShouldPointEveryRowAtItsOwnBytesWhole() {
        let short = Data([0x02, 0x01])
        let inputs = [
            Addresses.AddressTransferInput(addressBytes: p2pkh, amount: 5, nonce: 1, privateKey: privateKey),
            Addresses.AddressTransferInput(addressBytes: short, amount: 6, privateKey: Data(repeating: 0x44, count: 32)),
        ]
        AddressTransitionMarshalling.withInputRows(inputs) { rows in
            XCTAssertEqual(rows.count, 2)
            XCTAssertEqual(bytes(rows[0].address, rows[0].address_len), p2pkh)
            XCTAssertEqual(bytes(rows[0].private_key, 32), privateKey)
            XCTAssertEqual(rows[0].amount, 5)
            XCTAssertEqual(rows[0].nonce, 1)
            XCTAssertEqual(bytes(rows[1].address, rows[1].address_len), short)
            XCTAssertEqual(bytes(rows[1].private_key, 32), Data(repeating: 0x44, count: 32))
        }

        let outputs = [
            Addresses.AddressTransferOutput(addressBytes: p2pqkh, amount: 700),
            Addresses.AddressTransferOutput(addressBytes: p2pkh, amount: 500),
        ]
        AddressTransitionMarshalling.withOutputRows(outputs) { rows in
            XCTAssertEqual(rows.map(\.address_len), [33, 21])
            XCTAssertEqual(bytes(rows[0].address, rows[0].address_len), p2pqkh)
            XCTAssertEqual(bytes(rows[1].address, rows[1].address_len), p2pkh)
            XCTAssertEqual(rows.map(\.amount), [700, 500])
        }
    }

    /// `nil` is no change output; an output with no address bytes is still a
    /// row, with a null address, so Rust refuses it instead of reading it as
    /// no change.
    func testShouldPassAnEmptyChangeAddressAsARowNotAsNoChange() {
        AddressTransitionMarshalling.withOptionalOutputRow(nil) { row in
            XCTAssertNil(row)
        }
        let empty = Addresses.AddressTransferOutput(addressBytes: Data(), amount: 0)
        AddressTransitionMarshalling.withOptionalOutputRow(empty) { row in
            guard let row else { return XCTFail("an empty change address must still be a row") }
            XCTAssertNil(row.pointee.address)
            XCTAssertEqual(row.pointee.address_len, 0)
        }
        let change = Addresses.AddressTransferOutput(addressBytes: p2pqkh, amount: 600_000)
        AddressTransitionMarshalling.withOptionalOutputRow(change) { row in
            guard let row else { return XCTFail("a change output must be a row") }
            XCTAssertEqual(bytes(row.pointee.address, row.pointee.address_len), p2pqkh)
            XCTAssertEqual(row.pointee.amount, 600_000)
        }
    }

    func testShouldCopyFixedBytesAndFillTheRestWithZero() {
        AddressTransitionMarshalling.withFixedBytes(
            Data([1, 2, 3]),
            as: AddressTransitionMarshalling.OutPointBytes.self
        ) { pointer in
            let copied = withUnsafeBytes(of: pointer.pointee) { Data($0) }
            XCTAssertEqual(copied, Data([1, 2, 3] + [UInt8](repeating: 0, count: 33)))
        }
        AddressTransitionMarshalling.withFixedBytes(
            privateKey,
            as: AddressTransitionMarshalling.PrivateKeyBytes.self
        ) { pointer in
            XCTAssertEqual(withUnsafeBytes(of: pointer.pointee) { Data($0) }, privateKey)
        }
    }

    // MARK: - Through the exports, on the FFI mock

    private let input = Addresses.AddressTransferInput(
        addressBytes: Data([0x00] + [UInt8](repeating: 0x11, count: 20)),
        amount: 10_000_000,
        privateKey: Data(repeating: 0x11, count: 32)
    )
    private let coreAddress = "yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt"

    private func failureMessage(of call: () throws -> PlatformAddressInfosResult) -> String {
        do {
            _ = try call()
            XCTFail("the FFI mock cannot complete a state transition")
            return ""
        } catch {
            return "\(error)"
        }
    }

    /// An empty `Data()` change address is not "no change": Rust refuses it
    /// before anything is signed, through the deprecated overload too.
    @available(*, deprecated)
    func testShouldRefuseAnEmptyChangeAddressInsteadOfWithdrawingWithoutChange() throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let message = failureMessage {
            try sdk.addresses.withdrawFunds(
                inputs: [input], coreAddress: coreAddress, changeAddress: Data()
            )
        }
        XCTAssertTrue(message.contains("null or empty address"), message)
    }

    /// A 33-byte change output with its amount passes the marshalling and
    /// Rust's decoding: the withdrawal goes on to fetch the inputs' nonces,
    /// which the mock fails.
    func testShouldTakeAPostQuantumChangeOutputWithItsAmount() throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        // A post-quantum output is refused before the nonces are fetched at
        // the protocol version an unverified mock starts at.
        XCTAssertTrue(dash_sdk_mock_verify_latest_protocol_version(sdk.handle))
        // Enough above the change for the smallest withdrawal.
        let funded = Addresses.AddressTransferInput(
            addressBytes: input.addressBytes,
            amount: 100_000_000,
            privateKey: input.privateKey
        )
        let message = failureMessage {
            try sdk.addresses.withdrawFunds(
                inputs: [funded],
                coreAddress: coreAddress,
                changeOutput: Addresses.AddressTransferOutput(addressBytes: p2pqkh, amount: 600_000)
            )
        }
        XCTAssertTrue(message.contains("GetAddressesInfosRequest"), message)
    }

    /// An asset-lock top-up has no address inputs: Rust charges the fee to
    /// the remainder output (amount 0), whatever `feeFromInputIndex` says,
    /// so the transition passes structure validation (no input index out of
    /// bounds) and reaches the broadcast, which the mock fails.
    func testShouldChargeAnAssetLockTopUpFeeToTheRemainder() throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        // A post-quantum output is refused before the broadcast at the
        // protocol version an unverified mock starts at.
        XCTAssertTrue(dash_sdk_mock_verify_latest_protocol_version(sdk.handle))
        let message = failureMessage {
            try sdk.addresses.topUpAddressFromAssetLock(
                proofType: .chain,
                instantLockData: nil,
                transactionData: nil,
                outputIndex: 0,
                coreChainLockedHeight: 1_000,
                outPoint: Data(repeating: 0x44, count: 36),
                assetLockPrivateKey: privateKey,
                outputs: [
                    Addresses.AddressTransferOutput(addressBytes: p2pqkh, amount: 0),
                    Addresses.AddressTransferOutput(addressBytes: p2pqsh, amount: 500_000),
                ],
                feeFromInputIndex: 3
            )
        }
        XCTAssertFalse(message.contains("out of bounds"), message)
        XCTAssertTrue(message.contains("BroadcastStateTransitionRequest"), message)
    }
}
