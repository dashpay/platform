import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the send and funding screens read off a Platform address and off
/// Rust's answers, without a network: every address type parses to the
/// storage bytes the typed SDK calls take, the wrong network and damaged
/// text name no address, and the funding recipient follows Rust's answer.
/// Which types a network credits is Rust's rule and is tested there.
@MainActor
final class PlatformRecipientAddressTests: XCTestCase {
    private let hash20 = Data(repeating: 0x11, count: 20)
    private let hash32 = Data(repeating: 0x22, count: 32)

    /// (bech32m type byte, storage type byte, hash) of each address type.
    private var addressTypes: [(name: String, bech32m: UInt8, storage: UInt8, hash: Data)] {
        [
            ("P2PKH", 0xb0, 0, hash20),
            ("P2SH", 0x80, 1, hash20),
            ("P2PQKH", 0x00, 2, hash32),
            ("P2PQSH", 0xd8, 3, hash32),
        ]
    }

    private func address(_ typeByte: UInt8, _ hash: Data, hrp: String = "tdash") -> String {
        Bech32m.encode(hrp: hrp, data: Data([typeByte]) + hash)!
    }

    func testShouldRenderOnlyRecipientsRustCanReadBack() {
        for type in addressTypes {
            for hrp in ["dash", "tdash"] {
                XCTAssertEqual(
                    PlatformRecipientInput.displayAddress(type: type.storage, hash: type.hash, network: hrp == "dash" ? .mainnet : .testnet),
                    address(type.bech32m, type.hash, hrp: hrp))
            }
            XCTAssertNil(PlatformRecipientInput.displayAddress(type: type.storage, hash: Data(), network: .mainnet))
        }
    }

    func testShouldParseEveryPlatformAddressTypeToItsStorageBytes() {
        for type in addressTypes {
            let text = address(type.bech32m, type.hash)
            let parsed = DashAddress.parse(text, network: .testnet)
            XCTAssertEqual(
                parsed.type, .platform(Data([type.storage]) + type.hash), type.name)
            XCTAssertEqual(
                PlatformRecipientInput.storageBytes(from: " \(text)\n", network: .testnet),
                Data([type.storage]) + type.hash, type.name)
        }
    }

    func testShouldSpellThePostQuantumAddressesWithTheirOwnPrefixes() {
        XCTAssertTrue(address(0x00, hash32).hasPrefix("tdash1q"))
        XCTAssertTrue(address(0xd8, hash32).hasPrefix("tdash1m"))
        XCTAssertTrue(address(0x00, hash32, hrp: "dash").hasPrefix("dash1q"))
        XCTAssertTrue(address(0xd8, hash32, hrp: "dash").hasPrefix("dash1m"))
    }

    func testShouldRefuseAPlatformAddressOfAnotherNetwork() {
        for type in addressTypes {
            let mainnet = address(type.bech32m, type.hash, hrp: "dash")
            XCTAssertEqual(DashAddress.parse(mainnet, network: .testnet).type, .unknown, type.name)
            XCTAssertNil(
                PlatformRecipientInput.storageBytes(from: mainnet, network: .testnet), type.name)
            XCTAssertEqual(
                DashAddress.parse(mainnet, network: .mainnet).type,
                .platform(Data([type.storage]) + type.hash), type.name)
        }
    }

    func testShouldRefuseADamagedOrMisshapenPlatformAddress() {
        var damaged = address(0x00, hash32)
        damaged.removeLast()
        damaged.append(damaged.hasSuffix("q") ? "p" : "q")
        let misshapen = [
            damaged,
            // A post-quantum type byte over a 20-byte hash, and the reverse.
            address(0x00, hash20),
            address(0xb0, hash32),
            // A type byte no address type has.
            address(0x42, hash20),
            "tdash1",
            "",
            // Not ASCII: no bech32m address, and never handed to the decoder.
            "tdąsh1qqqqqqqqqqqq",
            "tdash1qqqqqqqqqqqé",
        ]
        for text in misshapen {
            XCTAssertEqual(DashAddress.parse(text, network: .testnet).type, .unknown, text)
            XCTAssertNil(PlatformRecipientInput.storageBytes(from: text, network: .testnet), text)
        }
    }

    func testShouldKeepAnOrchardAddressApartFromPlatformAddresses() {
        let orchard = DashAddress.encodeOrchard(
            rawBytes: Data(repeating: 0x01, count: 43), network: .testnet)!
        XCTAssertEqual(DashAddress.parse(orchard, network: .testnet).type.kind, .orchard)
        XCTAssertNil(PlatformRecipientInput.storageBytes(from: orchard, network: .testnet))
    }

    func testShouldReadTheStorageBytesOfEveryAddressTypeInHex() {
        for type in addressTypes {
            let bytes = Data([type.storage]) + type.hash
            XCTAssertEqual(
                PlatformRecipientInput.storageBytesOfFullAddress(from: " \(bytes.toHexString()) ", network: .testnet),
                bytes, type.name)
            XCTAssertEqual(
                PlatformRecipientInput.storageBytesOfFullAddress(
                    from: address(type.bech32m, type.hash), network: .testnet),
                bytes, type.name)
            // Cut to the 40 characters of a bare hash, it is no address here.
            XCTAssertNil(
                PlatformRecipientInput.storageBytesOfFullAddress(
                    from: String(bytes.toHexString().prefix(40)), network: .testnet), type.name)
        }
        // A type byte no address type has, and a post-quantum one over a short hash.
        for bytes in [Data([4]) + hash20, Data([2]) + hash20] {
            XCTAssertNil(
                PlatformRecipientInput.storageBytesOfFullAddress(from: bytes.toHexString(), network: .testnet))
        }
    }

    func testShouldReadABareHashAsAP2pkhAddress() {
        let hex = String(repeating: "ab", count: 20)
        XCTAssertEqual(
            PlatformRecipientInput.storageBytes(from: hex, network: .testnet),
            Data([0]) + Data(repeating: 0xab, count: 20))
        XCTAssertNil(PlatformRecipientInput.storageBytes(from: hex + "ab", network: .testnet))
        for signedByte in ["+1", "-0"] {
            let signedHash = signedByte + String(repeating: "0", count: 38)
            XCTAssertNil(PlatformRecipientInput.storageBytes(from: signedHash, network: .testnet))
        }
        XCTAssertNil(
            PlatformRecipientInput.storageBytes(
                from: String(repeating: "zz", count: 20), network: .testnet))
    }

    func testShouldNameOnlyAP2pkhDestinationAsAPossibleSourceInput() {
        XCTAssertEqual(
            PlatformRecipientInput.p2pkhHash(ofStorageBytes: Data([0]) + hash20), hash20)
        XCTAssertNil(PlatformRecipientInput.p2pkhHash(ofStorageBytes: Data([1]) + hash20))
        XCTAssertNil(PlatformRecipientInput.p2pkhHash(ofStorageBytes: Data([2]) + hash32))
    }

    // MARK: - Send screen

    func testShouldOfferThePlatformRouteForEveryPlatformAddressType() {
        for type in addressTypes {
            let vm = SendViewModel(network: .testnet)
            vm.amountString = "0.001"
            vm.recipientAddress = address(type.bech32m, type.hash)
            XCTAssertEqual(
                vm.detectedAddressType, .platform(Data([type.storage]) + type.hash), type.name)
            vm.reconcileSource(available: [.platform])
            XCTAssertEqual(vm.detectedFlow, .platformToPlatform, type.name)
        }
    }

    // MARK: - Funding recipient

    /// The SDK alone builds a `P2pqkhAddress`, so its text stands in for it.
    private typealias Recipient = OwnFundingRecipient<String>

    func testShouldFundThePostQuantumAddressRustOffers() {
        let offered = address(0x00, hash32)
        XCTAssertEqual(
            Recipient.resolved(offer: .success(offered), addressesToDerive: 3),
            .postQuantum(offered))
    }

    func testShouldOnlyOfferClassicalFundingWhenTheNetworkIsBelowActivation() {
        let inactive = PlatformWalletError.protocolVersionNotActive("network at 15")
        XCTAssertEqual(
            Recipient.resolved(offer: .failure(inactive), addressesToDerive: 5),
            .classical)
        let pinned = PlatformWalletError.sdkPinnedBelowProtocolVersion("sdk pinned at 15")
        XCTAssertEqual(
            Recipient.resolved(offer: .failure(pinned), addressesToDerive: 5),
            .unavailable(message: pinned.localizedDescription, canDerive: false))
    }

    func testShouldNotFallBackToAClassicalAddressOnAnyOtherRefusal() {
        let noAddress = PlatformWalletError.walletOperation("no unused P2PQKH address")
        XCTAssertEqual(
            Recipient.resolved(offer: .failure(noAddress), addressesToDerive: 4),
            .unavailable(message: noAddress.localizedDescription, canDerive: true))
        XCTAssertEqual(
            Recipient.resolved(offer: .failure(noAddress), addressesToDerive: 0),
            .unavailable(message: noAddress.localizedDescription, canDerive: false))
        let offline = URLError(.notConnectedToInternet)
        XCTAssertEqual(
            Recipient.resolved(offer: .failure(offline), addressesToDerive: nil),
            .unavailable(message: offline.localizedDescription, canDerive: false))
    }

    // MARK: - Refusal text

    /// Rust classes a transfer to an address type the network does not have
    /// as not sent; the screens then say so and stay free to send again.
    func testShouldSayNothingWasSentWhenTheNetworkDoesNotHaveTheAddressType() throws {
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let refusal = PlatformWalletError.protocolVersionNotActive(
            "requires protocol version 16", payment: notSent)
        let failure = try XCTUnwrap(PaymentFailure.ofPayment(refusal))
        XCTAssertTrue(failure.message.hasPrefix("Nothing was sent."), failure.message)
        XCTAssertTrue(failure.message.contains("requires protocol version 16"), failure.message)
        XCTAssertFalse(failure.holdsSlot)
        XCTAssertTrue(PaymentFailure.permitsFreshPayment(after: failure))
    }
}
