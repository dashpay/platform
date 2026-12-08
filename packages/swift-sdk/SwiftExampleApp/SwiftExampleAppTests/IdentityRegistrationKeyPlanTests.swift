import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the create-identity, claim and reclaim flows compute from the new
/// identity's own keys, which Rust decides when they are derived: the key id
/// the DashPay pair starts at, and the asset-lock minimum for the keys the
/// registration actually carries.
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

    /// The DashPay pair takes the key ids right after the identity's own
    /// keys, however many the network's protocol version gave.
    func testTheDashPayPairStartsAfterTheIdentitysOwnKeys() {
        XCTAssertEqual(IdentityRegistrationKeys.dashpayFirstKeyId(after: ownKeys(4)), 4)
        XCTAssertEqual(IdentityRegistrationKeys.dashpayFirstKeyId(after: ownKeys(5)), 5)
        XCTAssertEqual(IdentityRegistrationKeys.dashpayFirstKeyId(after: ownKeys(1)), 1)
        XCTAssertEqual(IdentityRegistrationKeys.dashpayKeyPairCount, 2)
    }

    /// The minimum follows `calculate_min_required_fee_v1`: 202,000 duffs of
    /// base costs plus 6,500 duffs per key, the same for every key type.
    func testTheMinimumFollowsTheNumberOfKeysRegistered() {
        XCTAssertEqual(IdentityRegistrationFunding.minimumDuffs(forKeyCount: 0), 202_000)
        XCTAssertEqual(IdentityRegistrationFunding.minimumDuffs(forKeyCount: 4), 228_000)
        XCTAssertEqual(IdentityRegistrationFunding.minimumDuffs(forKeyCount: 6), 241_000)
        XCTAssertEqual(IdentityRegistrationFunding.minimumDuffs(forKeyCount: 7), 247_500)
    }

    /// What a number of keys adds to the minimum: the per-key cost shown
    /// before submit, and the DashPay pair's share.
    func testWhatKeysAddToTheMinimum() {
        XCTAssertEqual(IdentityRegistrationFunding.keyCreationDuffs(forKeyCount: 1), 6_500)
        XCTAssertEqual(
            IdentityRegistrationFunding.keyCreationDuffs(
                forKeyCount: IdentityRegistrationKeys.dashpayKeyPairCount
            ),
            13_000
        )
    }

    /// The part of the minimum known before submit (the base costs and the
    /// DashPay pair) never exceeds the full minimum once the identity's own
    /// keys are known, so it can gate the submit button without refusing an
    /// amount the full check would accept.
    func testTheMinimumKnownBeforeSubmitIsALowerBound() {
        let known = IdentityRegistrationFunding.minimumDuffs(
            forKeyCount: IdentityRegistrationKeys.dashpayKeyPairCount
        )
        for ownKeyCount in 1...8 {
            let full = IdentityRegistrationFunding.minimumDuffs(
                forKeyCount: ownKeyCount + IdentityRegistrationKeys.dashpayKeyPairCount
            )
            XCTAssertLessThan(known, full)
        }
    }
}
