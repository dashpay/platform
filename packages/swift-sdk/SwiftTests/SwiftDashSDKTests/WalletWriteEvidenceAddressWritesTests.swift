import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// The Platform address writes of `ManagedPlatformAddressWallet` and their
/// `...WithWaitResult` forms: both forms of a write share one body, which
/// calls the write's `platform_address_wallet_*_with_wait_result` export, the
/// plain form with no slot. Here every twin runs beside its plain form through
/// the real export, with arguments Swift and Rust's own checks let through
/// and an address-wallet handle that names no wallet: Rust's handle registry
/// refuses it before anything is signed, built or sent, and the two forms
/// fail with the same error. The handle is next to `Handle.max`, which Rust's own tests use as
/// "no such handle": the registry hands out small numbers, so neither the
/// calls nor the wallet's `deinit` reach a wallet another test holds. No
/// manager made these wallets, so every call runs unadmitted; how the calls
/// are admitted is `PlatformAddressWalletAdmissionTests`.
final class WalletWriteEvidenceAddressWritesTests: XCTestCase {
    private typealias Wallet = ManagedPlatformAddressWallet

    /// A storage whose mnemonic reads fail without reaching the Keychain. No
    /// call here gets as far as reading one.
    private final class NoMnemonicStorage: WalletStorage, @unchecked Sendable {
        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            throw WalletStorageError.mnemonicNotFound
        }

        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? { nil }
    }

    private static let hash20 = Data(repeating: 1, count: 20)
    private static let txid = Data(repeating: 4, count: 32)
    /// A testnet Core address that parses, so a withdrawal gets as far as the
    /// handle registry.
    private static let core = "yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt"
    private static let p2pkh = PlatformAddressDestination(storageBytes: Data([0]) + hash20)
    private static let credit = PlatformAddressDestinationCredit(destination: p2pkh, credits: 1_000_000)
    private static let remainder = PlatformAddressDestinationFunding(destination: p2pkh, credits: nil)
    private static let recipient = Wallet.FundFromAssetLockRecipient(addressType: 0, hash: hash20, credits: nil)
    private static let external = Wallet.FundFromAssetLockRecipient(
        addressType: 0, hash: Data(repeating: 2, count: 20), credits: 1_000_000)

    private func wallet() -> Wallet {
        Wallet(handle: Handle.max - 2, manager: nil)
    }

    private func signer() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    /// What `write` threw, as text, or `"succeeded"`.
    private func refusal(_ write: () async throws -> Void) async -> String {
        do {
            try await write()
            return "succeeded"
        } catch {
            return String(describing: error)
        }
    }

    /// Both forms of one write fail, with the same error, and the plain one
    /// got as far as Rust's handle registry: `.notFound` with the registry's
    /// "requested ... not found", which no Swift check throws.
    private func assertSameRefusal(
        _ name: String,
        plain: () async throws -> Void,
        withEvidence: () async throws -> Void,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async {
        let plainRefusal = await refusal(plain)
        let evidenceRefusal = await refusal(withEvidence)
        XCTAssertTrue(
            plainRefusal.hasPrefix("notFound(\"requested ") && plainRefusal.contains(" not found\""),
            "\(name) did not reach the handle registry: \(plainRefusal)", file: file, line: line)
        XCTAssertEqual(plainRefusal, evidenceRefusal, name, file: file, line: line)
    }

    func testShouldFailAlikeInBothFormsOfEveryTransferAndWithdrawal() async throws {
        let wallet = wallet()
        let signer = try signer()
        let output = Wallet.TransferOutput(addressType: 0, hash: Self.hash20, credits: 1_000_000)
        let input = Wallet.WithdrawalInput(addressType: 0, hash: Self.hash20, credits: 1_000_000)

        await assertSameRefusal(
            "transfer(outputs:)",
            plain: { _ = try await wallet.transfer(accountIndex: 0, outputs: [output], signer: signer) },
            withEvidence: {
                _ = try await wallet.transferWithWaitResult(accountIndex: 0, outputs: [output], signer: signer)
            })
        await assertSameRefusal(
            "transfer(destinations:)",
            plain: { _ = try await wallet.transfer(accountIndex: 0, destinations: [Self.credit], signer: signer) },
            withEvidence: {
                _ = try await wallet.transferWithWaitResult(
                    accountIndex: 0, destinations: [Self.credit], signer: signer)
            })
        await assertSameRefusal(
            "withdraw",
            plain: {
                _ = try await wallet.withdraw(
                    accountIndex: 0, coreAddress: Self.core, coreFeePerByte: 1, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithWaitResult(
                    accountIndex: 0, coreAddress: Self.core, coreFeePerByte: 1, signer: signer)
            })
        await assertSameRefusal(
            "withdraw(amountCredits:)",
            plain: {
                _ = try await wallet.withdraw(
                    accountIndex: 0, coreAddress: Self.core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithWaitResult(
                    accountIndex: 0, coreAddress: Self.core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer)
            })
        await assertSameRefusal(
            "withdraw(inputs:)",
            plain: {
                _ = try await wallet.withdraw(
                    accountIndex: 0, coreAddress: Self.core, inputs: [input], coreFeePerByte: 1,
                    signer: signer)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithWaitResult(
                    accountIndex: 0, coreAddress: Self.core, inputs: [input], coreFeePerByte: 1,
                    signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfEveryFundingFromAnAssetLock() async throws {
        let wallet = wallet()
        let signer = try signer()
        let txid = Self.txid

        await assertSameRefusal(
            "fundFromAssetLock(recipients:)",
            plain: {
                _ = try await wallet.fundFromAssetLock(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.fundFromAssetLockWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient], signer: signer)
            })
        await assertSameRefusal(
            "fundFromAssetLock(destinations:)",
            plain: {
                _ = try await wallet.fundFromAssetLock(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.fundFromAssetLockWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            })
        await assertSameRefusal(
            "fundFromAssetLockExternal(recipients:)",
            plain: {
                _ = try await wallet.fundFromAssetLockExternal(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient, Self.external], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.fundFromAssetLockExternalWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient, Self.external], signer: signer)
            })
        await assertSameRefusal(
            "fundFromAssetLockExternal(destinations:)",
            plain: {
                _ = try await wallet.fundFromAssetLockExternal(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.fundFromAssetLockExternalWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            })
        await assertSameRefusal(
            "resumeFundFromAssetLock(recipients:)",
            plain: {
                _ = try await wallet.resumeFundFromAssetLock(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.resumeFundFromAssetLockWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient], signer: signer)
            })
        await assertSameRefusal(
            "resumeFundFromAssetLock(destinations:)",
            plain: {
                _ = try await wallet.resumeFundFromAssetLock(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.resumeFundFromAssetLockWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            })
        await assertSameRefusal(
            "resumeFundFromAssetLockExternal(recipients:)",
            plain: {
                _ = try await wallet.resumeFundFromAssetLockExternal(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient, Self.external], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.resumeFundFromAssetLockExternalWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [Self.recipient, Self.external], signer: signer)
            })
        await assertSameRefusal(
            "resumeFundFromAssetLockExternal(destinations:)",
            plain: {
                _ = try await wallet.resumeFundFromAssetLockExternal(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.resumeFundFromAssetLockExternalWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [Self.remainder], signer: signer)
            })
        await assertSameRefusal(
            "resumeFundFromAssetLockToRecordedRecipients",
            plain: {
                _ = try await wallet.resumeFundFromAssetLockToRecordedRecipients(
                    outPointTxid: txid, outPointVout: 0, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.resumeFundFromAssetLockToRecordedRecipientsWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, signer: signer)
            })
        await assertSameRefusal(
            "refundUnpayableExternalFunding",
            plain: {
                try await wallet.refundUnpayableExternalFunding(
                    outPointTxid: txid, outPointVout: 0, confirmedRecipients: [Self.remainder],
                    signer: signer)
            },
            withEvidence: {
                _ = try await wallet.refundUnpayableExternalFundingWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, confirmedRecipients: [Self.remainder],
                    signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfEveryP2pqkhSpend() async throws {
        let wallet = wallet()
        let signer = try signer()
        let storage = NoMnemonicStorage()
        let credit = Self.credit
        let core = Self.core

        await assertSameRefusal(
            "transferWithP2pqkh",
            plain: {
                _ = try await wallet.transferWithP2pqkh(
                    accountIndex: 0, destinations: [credit], signer: signer, storage: storage)
            },
            withEvidence: {
                _ = try await wallet.transferWithP2pqkhWithWaitResult(
                    accountIndex: 0, destinations: [credit], signer: signer, storage: storage)
            })
        await assertSameRefusal(
            "transferWithP2pqkh(maxFeeCredits:)",
            plain: {
                _ = try await wallet.transferWithP2pqkh(
                    accountIndex: 0, inputs: [credit], destinations: [credit], feeFromDestination: true,
                    maxFeeCredits: 1_000, signer: signer, storage: storage)
            },
            withEvidence: {
                _ = try await wallet.transferWithP2pqkhWithWaitResult(
                    accountIndex: 0, inputs: [credit], destinations: [credit], feeFromDestination: true,
                    maxFeeCredits: 1_000, signer: signer, storage: storage)
            })
        await assertSameRefusal(
            "withdrawWithP2pqkh",
            plain: {
                _ = try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer, storage: storage)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer, storage: storage)
            })
        await assertSameRefusal(
            "withdrawWithP2pqkh(inputs:)",
            plain: {
                _ = try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, inputs: [credit], coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, inputs: [credit], coreFeePerByte: 1,
                    signer: signer, storage: storage)
            })
        await assertSameRefusal(
            "withdrawWithP2pqkh(amountCredits:)",
            plain: {
                _ = try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer, storage: storage)
            })
        await assertSameRefusal(
            "withdrawWithP2pqkh(maxFeeCredits:)",
            plain: {
                _ = try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, maxFeeCredits: 1_000,
                    signer: signer, storage: storage)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, maxFeeCredits: 1_000,
                    signer: signer, storage: storage)
            })
        await assertSameRefusal(
            "withdrawWithP2pqkh(amountCredits:maxFeeCredits:)",
            plain: {
                _ = try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    maxFeeCredits: 1_000, signer: signer, storage: storage)
            },
            withEvidence: {
                _ = try await wallet.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    maxFeeCredits: 1_000, signer: signer, storage: storage)
            })
    }
}
