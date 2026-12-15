import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the create-identity, claim and reclaim flows compute around the new
/// identity's keys, which Rust decides: whether the classical DashPay pair is
/// added, the key id it starts at, and the Core-funded amount the create
/// screen fills in from Rust's minimum.
final class IdentityRegistrationKeyPlanTests: XCTestCase {

    private func ownKeys(_ count: Int) -> [ManagedPlatformWallet.IdentityPubkey] {
        (0..<count).map { keyId in
            ManagedPlatformWallet.IdentityPubkey(
                keyId: UInt32(keyId),
                keyType: .mlDsa65,
                purpose: .authentication,
                securityLevel: .high,
                pubkeyBytes: Data(repeating: UInt8(keyId), count: 1952)
            )
        }
    }

    /// The classical DashPay pair is added only where Rust says the network
    /// takes it and the user chose it: never where the network does not
    /// take it, whatever the user chose.
    func testTheDashPayPairIsAddedOnlyWhereTheNetworkTakesItAndTheUserChoseIt() {
        XCTAssertTrue(IdentityRegistrationKeys.registersClassicalDashPayPair(networkTakesIt: true, userChoseIt: true))
        XCTAssertFalse(IdentityRegistrationKeys.registersClassicalDashPayPair(networkTakesIt: true, userChoseIt: false))
        XCTAssertFalse(IdentityRegistrationKeys.registersClassicalDashPayPair(networkTakesIt: false, userChoseIt: true))
        XCTAssertFalse(IdentityRegistrationKeys.registersClassicalDashPayPair(networkTakesIt: false, userChoseIt: false))
    }

    /// The DashPay pair takes the key ids right after the identity's own
    /// keys, however many the network's protocol version gave.
    func testTheDashPayPairStartsAfterTheIdentitysOwnKeys() {
        XCTAssertEqual(IdentityRegistrationKeys.dashpayFirstKeyId(after: ownKeys(4)), 4)
        XCTAssertEqual(IdentityRegistrationKeys.dashpayFirstKeyId(after: ownKeys(5)), 5)
        XCTAssertEqual(IdentityRegistrationKeys.dashpayFirstKeyId(after: ownKeys(1)), 1)
        XCTAssertEqual(IdentityRegistrationKeys.dashpayKeyPairCount, 2)
    }

    /// The Core-funded amount the screen fills in is the default, or Rust's
    /// minimum for the keys when it is higher. Rust's figures: protocol
    /// version 16's four ML_DSA_65 keys 366,789 duffs, with the DashPay pair
    /// 434,954; version 15's classical four 228,000, with the pair 241,000.
    func testThePrefillIsTheDefaultOrRustsMinimumWhicheverIsHigher() {
        XCTAssertEqual(IdentityRegistrationFunding.defaultCoreFundingDuffs, 250_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 366_789), 366_789)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 434_954), 434_954)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 228_000), 250_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 241_000), 250_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 250_000), 250_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 0), 250_000)
    }

    /// Rust gives the minimum in credits; a lock holds duffs, so the credits
    /// round up to the smallest lock that holds them.
    func testRustsCreditsRoundUpToTheDuffsALockHolds() {
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 366_789_000), 366_789)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 366_788_001), 366_789)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 434_953_999), 434_954)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 999), 1)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 0), 0)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: UInt64.max), UInt64.max / 1_000 + 1)
    }

    /// The amount filled in is exact to the duff, so the field parses back to
    /// the minimum and never to an amount below it.
    func testTheFilledInAmountIsExactToTheDuff() {
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 434_954), "0.00434954")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 366_789), "0.00366789")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 250_000), "0.0025")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 100_000_000), "1")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 123_456_789), "1.23456789")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 1), "0.00000001")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 0), "0")
        for duffs: UInt64 in [434_954, 366_789, 250_000, 1_234_561, 123_456_789] {
            let text = IdentityRegistrationFunding.dashText(duffs: duffs)
            let parsed = UInt64((Double(text)! * 100_000_000).rounded())
            XCTAssertEqual(parsed, duffs, text)
        }
    }
}
