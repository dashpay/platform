import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What Recover Wallets says when a wallet could not be recovered.
final class WalletRecoveryFailureTests: XCTestCase {

    private struct BuildError: LocalizedError {
        var errorDescription: String? { "DAPI addresses not available" }
    }

    private func failure(_ name: String, _ network: Network, quorumURL: String?) -> WalletRecoveryFailure {
        WalletRecoveryFailure(
            walletName: name, network: network, devnetQuorumURL: quorumURL, error: BuildError())
    }

    func testShouldCallItARecoveryPhraseInBothAlerts() {
        for count in [1, 2] {
            for message in [
                WalletRecoveryPrompt.recoverMessage(walletCount: count),
                WalletRecoveryPrompt.deleteMessage(walletCount: count),
            ] {
                XCTAssertTrue(message.contains("recovery phrase"), message)
                XCTAssertFalse(message.localizedCaseInsensitiveContains("mnemonic"), message)
            }
        }
    }

    func testShouldSayOnceThatTheDevnetAddressGoesInSettingsFirst() {
        for quorumURL in [nil, ""] {
            let failures = [
                failure("One", .devnet, quorumURL: quorumURL), failure("Two", .devnet, quorumURL: quorumURL),
            ]
            XCTAssertTrue(failures.allSatisfy(\.needsDevnetAddress))
            let message = WalletRecoveryFailure.message(for: failures)
            XCTAssertTrue(message.hasPrefix("Recovery failed for 2 wallets:\n"), message)
            XCTAssertTrue(message.contains("\"One\"") && message.contains("\"Two\""), message)
            XCTAssertEqual(message.components(separatedBy: "In Settings, pick Devnet").count, 2, message)
            XCTAssertTrue(message.contains("Quorum URL"), message)
            XCTAssertFalse(message.contains("DAPI"), message)
        }
    }

    func testShouldKeepTheReasonOfEveryOtherFailure() {
        for other in [
            failure("One", .devnet, quorumURL: "http://192.0.2.1:8080"),
            failure("One", .testnet, quorumURL: nil),
            failure("One", .mainnet, quorumURL: nil),
        ] {
            XCTAssertFalse(other.needsDevnetAddress)
            let message = WalletRecoveryFailure.message(for: [other])
            XCTAssertTrue(message.hasPrefix("Recovery failed: \"One\""), message)
            XCTAssertTrue(message.hasSuffix("DAPI addresses not available"), message)
            XCTAssertFalse(message.contains("Settings"), message)
        }
    }

    /// A network switch checks for wallets to recover again: only those not
    /// waiting for the devnet's address are offered, until it is set.
    func testShouldOfferOnlyTheOtherWalletsUntilTheDevnetAddressIsSet() {
        let devnet = Data([1]), testnet = Data([2])
        var wait = DevnetAddressWait()
        XCTAssertEqual(wait.offerable([devnet, testnet], devnetQuorumURL: nil), [devnet, testnet])

        wait.add(devnet)
        for quorumURL in [nil, ""] {
            XCTAssertEqual(wait.offerable([devnet, testnet], devnetQuorumURL: quorumURL), [testnet])
            XCTAssertFalse(wait.isEmpty)
        }

        XCTAssertEqual(
            wait.offerable([devnet, testnet], devnetQuorumURL: "http://192.0.2.1:8080"), [devnet, testnet])
        XCTAssertTrue(wait.isEmpty)
    }
}
