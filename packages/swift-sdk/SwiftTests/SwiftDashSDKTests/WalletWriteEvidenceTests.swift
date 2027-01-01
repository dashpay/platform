import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// The evidence of a wallet write's waits, as a
/// `platform_wallet_*_with_wait_result` call writes it to
/// `wait_result_json_out`, and how a wallet write's shared body hands that
/// out-parameter to C. The JSON is what the Rust tests of
/// `rs-platform-wallet-ffi/src/wait_result/tests.rs` pin; nothing here reaches
/// a network.
final class WalletWriteEvidenceTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private static func metadataJSON(_ height: UInt64) -> String {
        """
        {"height": \(height), "core_chain_locked_height": 7, "epoch": 3, "time_ms": \(1_800_000_000_000 + height),
         "protocol_version": 16, "chain_id": "dash-test-1"}
        """
    }

    private static func metadata(_ height: UInt64) -> BatchResponseMetadata {
        BatchResponseMetadata(
            height: height, coreChainLockedHeight: 7, epoch: 3, timeMs: 1_800_000_000_000 + height,
            protocolVersion: 16, chainId: "dash-test-1")
    }

    /// `wait()` of the Rust tests as `wait_result_to_json` writes it: a wait
    /// for a transition that executed in block 42, with the identity's balance
    /// at the block before.
    private static let waitJSON = """
    {"guarantee": {"type": "affected_state", "tag": 1},
     "execution_proved": true,
     "owner_balance": 1000,
     "metadata": \(metadataJSON(42)),
     "receipt": {"block_height": 42, "code": 0, "gas_used": 123},
     "state_before_block": {"type": "verified_identity", "tag": 4,
                            "identity": {"identity_id": "\(id(4).toBase58())", "balance": 900, "revision": null},
                            "owner_balance": null,
                            "metadata": \(metadataJSON(41))}}
    """

    private static let wait = WaitEvidence(
        guarantee: .affectedState,
        executionProved: true,
        ownerBalance: 1_000,
        metadata: metadata(42),
        receipt: VerifiedTransactionReceipt(blockHeight: 42, code: 0, gasUsed: 123),
        stateBeforeBlock: .verifiedIdentity(
            IdentityStateBeforeBlock(identityId: id(4), balance: 900, revision: nil),
            ownerBalance: nil,
            metadata: metadata(41)))

    private static func waitedStep(_ name: String) -> String {
        #"{"step": "\#(name)", "wait_result": \#(waitJSON), "absent": null}"#
    }

    private static func absentStep(_ name: String, _ reason: String) -> String {
        #"{"step": "\#(name)", "wait_result": null, "absent": \#(reason)}"#
    }

    private static let adopted = #"{"type": "earlier_result_adopted", "tag": 0}"#
    private static let readLater = #"{"type": "proved_by_later_read", "tag": 1}"#
    private static let effectReadLater = #"{"type": "effect_proved_by_later_read", "tag": 2}"#

    private static func evidenceJSON(_ steps: String...) -> String {
        evidenceJSON(steps)
    }

    private static func evidenceJSON(_ steps: [String]) -> String {
        #"{"steps": [\#(steps.joined(separator: ", "))]}"#
    }

    /// The evidence of `write_evidence_to_json(&topped_up().evidence)`.
    private static let toppedUp = evidenceJSON(waitedStep("identity_top_up"))

    // MARK: The evidence

    func testShouldReadAStepWithTheEvidenceOfItsWait() throws {
        let evidence = try WalletWriteEvidence.decode(json: Self.toppedUp)

        XCTAssertEqual(evidence, WalletWriteEvidence(steps: [
            WalletWriteStepEvidence(step: .identityTopUp, wait: .waited(Self.wait)),
        ]))
        // The step's wait is read by the SDK's own evidence parser.
        XCTAssertEqual(evidence.steps.first?.wait, .waited(try WaitEvidence.decode(json: Self.waitJSON)))
        XCTAssertEqual(evidence.waitEvidence(for: .identityTopUp), Self.wait)
    }

    /// A credit transfer and a withdrawal whose wait returned no verified
    /// result, proved afterwards by a block that holds their transition, an
    /// identity create from the pool whose effect a later read proved, and a
    /// create that took over an earlier call's result.
    func testShouldReadEachReasonAStepHasNoWait() throws {
        XCTAssertEqual(
            try WalletWriteEvidence.decode(json: Self.evidenceJSON(Self.absentStep("identity_create", Self.adopted))),
            WalletWriteEvidence(steps: [
                WalletWriteStepEvidence(step: .identityCreate, wait: .absent(.earlierResultAdopted)),
            ]))
        XCTAssertEqual(
            try WalletWriteEvidence.decode(json: Self.evidenceJSON(
                Self.absentStep("identity_credit_withdrawal", Self.readLater))),
            WalletWriteEvidence(steps: [
                WalletWriteStepEvidence(step: .identityCreditWithdrawal, wait: .absent(.provedByLaterRead)),
            ]))

        let transfer = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.absentStep("identity_credit_transfer", Self.readLater)))
        XCTAssertEqual(transfer, WalletWriteEvidence(steps: [
            WalletWriteStepEvidence(step: .identityCreditTransfer, wait: .absent(.provedByLaterRead)),
        ]))
        XCTAssertNil(transfer.waitEvidence(for: .identityCreditTransfer), "the step succeeded with no wait")

        let created = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.absentStep("identity_create_from_shielded_pool", Self.effectReadLater)))
        XCTAssertEqual(created, WalletWriteEvidence(steps: [
            WalletWriteStepEvidence(step: .identityCreateFromShieldedPool, wait: .absent(.effectProvedByLaterRead)),
        ]))
        XCTAssertNil(created.waitEvidence(for: .identityCreateFromShieldedPool), "the step succeeded with no wait")
    }

    /// Every reason Rust's `AbsentWait` writes, by its `name` and `tag`
    /// (`rs-platform-wallet/src/write_evidence.rs`). A reason Rust adds is
    /// added here, with the next tag, and gets a case of its own.
    private static let everyAbsentReason: [(name: String, tag: UInt16, reason: WalletWriteAbsentWait)] = [
        ("earlier_result_adopted", 0, .earlierResultAdopted),
        ("proved_by_later_read", 1, .provedByLaterRead),
        ("effect_proved_by_later_read", 2, .effectProvedByLaterRead),
    ]

    func testShouldReadEveryReasonRustWritesAsItsOwnCase() throws {
        for entry in Self.everyAbsentReason {
            let json = #"{"type": "\#(entry.name)", "tag": \#(entry.tag)}"#
            let evidence = try WalletWriteEvidence.decode(json: Self.evidenceJSON(Self.absentStep("shield", json)))
            XCTAssertEqual(evidence.steps, [WalletWriteStepEvidence(step: .shield, wait: .absent(entry.reason))], entry.name)
        }
        // The two reasons a later read gives are told apart.
        XCTAssertNotEqual(WalletWriteAbsentWait.provedByLaterRead, .effectProvedByLaterRead)
    }

    func testShouldKeepTheStepsInTheOrderTheyWereSent() throws {
        let evidence = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.absentStep("identity_create", Self.adopted),
            Self.waitedStep("identity_top_up")))

        XCTAssertEqual(evidence.steps, [
            WalletWriteStepEvidence(step: .identityCreate, wait: .absent(.earlierResultAdopted)),
            WalletWriteStepEvidence(step: .identityTopUp, wait: .waited(Self.wait)),
        ])
        XCTAssertEqual(evidence.waitEvidence(for: .identityTopUp), Self.wait)
        XCTAssertNil(evidence.waitEvidence(for: .identityCreate), "an absent step has no wait")
        XCTAssertNil(evidence.waitEvidence(for: .identityCreditTransfer), "no such step")
    }

    func testShouldKeepAStepNameThisVersionDoesNotKnow() throws {
        let evidence = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.waitedStep("identity_rename"),
            Self.absentStep("identity_top_up_from_addresses", Self.readLater)))

        XCTAssertEqual(evidence.steps.map(\.step), [.other("identity_rename"), .identityTopUpFromAddresses])
        XCTAssertEqual(evidence.steps.map(\.step.name), ["identity_rename", "identity_top_up_from_addresses"])
        XCTAssertEqual(evidence.waitEvidence(for: .other("identity_rename")), Self.wait)

    }

    /// Every name Rust's `WriteStep::name` writes, in the order of
    /// `every_write_step()` in `rs-platform-wallet/src/write_evidence.rs`.
    /// A name Rust adds is added here, and the test fails until this SDK has
    /// a case for it.
    private static let everyStepName: [(String, WalletWriteStep)] = [
        ("identity_create", .identityCreate),
        ("identity_create_from_addresses", .identityCreateFromAddresses),
        ("identity_top_up", .identityTopUp),
        ("identity_top_up_from_addresses", .identityTopUpFromAddresses),
        ("identity_credit_transfer", .identityCreditTransfer),
        ("identity_credit_transfer_to_addresses", .identityCreditTransferToAddresses),
        ("identity_credit_withdrawal", .identityCreditWithdrawal),
        ("document_create", .documentCreate),
        ("document_replace", .documentReplace),
        ("document_delete", .documentDelete),
        ("document_erase", .documentErase),
        ("document_transfer", .documentTransfer),
        ("document_set_price", .documentSetPrice),
        ("document_purchase", .documentPurchase),
        ("token_claim", .tokenClaim),
        ("token_mint", .tokenMint),
        ("token_burn", .tokenBurn),
        ("token_freeze", .tokenFreeze),
        ("token_unfreeze", .tokenUnfreeze),
        ("token_destroy_frozen_funds", .tokenDestroyFrozenFunds),
        ("token_pause", .tokenPause),
        ("token_resume", .tokenResume),
        ("token_direct_purchase", .tokenDirectPurchase),
        ("token_set_price", .tokenSetPrice),
        ("token_transfer", .tokenTransfer),
        ("token_config_update", .tokenConfigUpdate),
        ("data_contract_create", .dataContractCreate),
        ("data_contract_update", .dataContractUpdate),
        ("contract_fee_claim", .contractFeeClaim),
        ("app_transition", .appTransition),
        ("identity_update", .identityUpdate),
        ("identity_key_limits_update", .identityKeyLimitsUpdate),
        ("dpns_expiring_preorder_delete", .dpnsExpiringPreorderDelete),
        ("dpns_preorder", .dpnsPreorder),
        ("dpns_domain", .dpnsDomain),
        ("dpns_name_delete", .dpnsNameDelete),
        ("dpns_name_tombstone", .dpnsNameTombstone),
        ("contract_user_moderation", .contractUserModeration),
        ("masternode_vote", .masternodeVote),
        ("fee_share_transfer", .feeShareTransfer),
        ("fee_share_offer", .feeShareOffer),
        ("fee_share_offer_withdrawal", .feeShareOfferWithdrawal),
        ("fee_share_purchase", .feeSharePurchase),
        ("address_funds_transfer", .addressFundsTransfer),
        ("address_credit_withdrawal", .addressCreditWithdrawal),
        ("address_funding_from_asset_lock", .addressFundingFromAssetLock),
        ("shield", .shield),
        ("shield_from_identity", .shieldFromIdentity),
        ("shielded_transfer", .shieldedTransfer),
        ("unshield", .unshield),
        ("shielded_withdrawal", .shieldedWithdrawal),
        ("identity_create_from_shielded_pool", .identityCreateFromShieldedPool),
        ("identity_top_up_from_shielded_pool", .identityTopUpFromShieldedPool),
        ("shield_from_asset_lock", .shieldFromAssetLock),
        ("token_purchase_from_shielded_pool", .tokenPurchaseFromShieldedPool),
        ("token_shielded_transfer_with_shielded_fee", .tokenShieldedTransferWithShieldedFee),
        ("token_unshield_with_shielded_fee", .tokenUnshieldWithShieldedFee),
        ("token_shield", .tokenShield),
        ("token_direct_purchase_to_pool", .tokenDirectPurchaseToPool),
        ("token_mint_to_pool", .tokenMintToPool),
        ("token_shielded_transfer", .tokenShieldedTransfer),
        ("token_unshield", .tokenUnshield),
        ("token_burn_from_pool", .tokenBurnFromPool),
        ("dashpay_contact_request", .dashpayContactRequest),
        ("dashpay_contact_info_create", .dashpayContactInfoCreate),
        ("dashpay_contact_info_replace", .dashpayContactInfoReplace),
        ("dashpay_profile_create", .dashpayProfileCreate),
        ("dashpay_profile_replace", .dashpayProfileReplace),
        ("dashpay_private_contact_request", .dashpayPrivateContactRequest),
        ("dashpay_key_exchange_contact_request", .dashpayKeyExchangeContactRequest),
        ("key_exchange", .keyExchange),
        ("private_document_create", .privateDocumentCreate),
    ]

    func testShouldReadEveryStepNameRustWritesAsItsOwnCase() throws {
        for (name, step) in Self.everyStepName {
            XCTAssertEqual(WalletWriteStep(name: name), step, name)
            XCTAssertEqual(step.name, name)
        }
        // Each case this SDK knows is one of Rust's names, and none is missing.
        XCTAssertEqual(WalletWriteStep.known, Self.everyStepName.map(\.1))

        // As steps of an evidence, in the order they were written.
        let evidence = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.everyStepName.enumerated().map { index, entry in
                index.isMultiple(of: 2) ? Self.waitedStep(entry.0) : Self.absentStep(entry.0, Self.readLater)
            }))
        XCTAssertEqual(evidence.steps.map(\.step), Self.everyStepName.map(\.1))
        // Even positions were written with a wait, odd ones as absent.
        XCTAssertEqual(evidence.waitEvidence(for: .tokenClaim), Self.wait)
        XCTAssertNil(evidence.waitEvidence(for: .tokenMint), "an absent step has no wait")
    }

    /// A write that succeeded and sent nothing to wait for: an erase that
    /// submitted nothing, an app transition that is not confirmed, a refund of
    /// an address funding called again only to store its record.
    func testShouldReadAnEvidenceWithNoStepsAsAnEmptyList() throws {
        let none = #"{"steps": []}"#
        XCTAssertEqual(try WalletWriteEvidence.decode(json: none), WalletWriteEvidence(steps: []))

        // It is evidence, not missing or unreadable evidence.
        let text = try XCTUnwrap(strdup(none))
        defer { free(text) }
        XCTAssertEqual(WalletWriteEvidence.read(text), .success(WalletWriteEvidence(steps: [])))

        let fake = FakeCall()
        let written = try WaitEvidenceRequest.keepWalletWrite.walletCall(
            fake.call(writing: none), value: { 7 }, freeString: fake.freeString)
        XCTAssertEqual(written.value, 7)
        XCTAssertEqual(written.evidence, .success(WalletWriteEvidence(steps: [])))
        XCTAssertEqual(fake.frees.count, 1, "the string is freed once")
    }

    /// A DPNS registration is the first write of several steps: up to three,
    /// in the order sent, as `dpns_registration_evidence` in
    /// `rs-platform-wallet/src/wallet/identity/network/dpns.rs` writes them.
    func testShouldReadTheStepsOfADpnsRegistrationInTheOrderSent() throws {
        // A pending preorder about to expire deleted first, then the preorder
        // and the domain.
        let three = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.waitedStep("dpns_expiring_preorder_delete"),
            Self.waitedStep("dpns_preorder"),
            Self.waitedStep("dpns_domain")))
        XCTAssertEqual(three.steps.map(\.step), [.dpnsExpiringPreorderDelete, .dpnsPreorder, .dpnsDomain])
        XCTAssertEqual(three.steps.map(\.wait), Array(repeating: .waited(Self.wait), count: 3))

        // No delete was sent: the preorder and the domain.
        let two = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.waitedStep("dpns_preorder"),
            Self.waitedStep("dpns_domain")))
        XCTAssertEqual(two.steps.map(\.step), [.dpnsPreorder, .dpnsDomain])
        XCTAssertNil(two.waitEvidence(for: .dpnsExpiringPreorderDelete), "no such step")
        XCTAssertEqual(two.waitEvidence(for: .dpnsDomain), Self.wait)

        // A pending preorder an earlier registration left, revealed again:
        // this call sent no preorder and waited for none.
        let adopted = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.absentStep("dpns_preorder", Self.adopted),
            Self.waitedStep("dpns_domain")))
        XCTAssertEqual(adopted.steps, [
            WalletWriteStepEvidence(step: .dpnsPreorder, wait: .absent(.earlierResultAdopted)),
            WalletWriteStepEvidence(step: .dpnsDomain, wait: .waited(Self.wait)),
        ])
        XCTAssertNil(adopted.waitEvidence(for: .dpnsPreorder))
        XCTAssertEqual(adopted.waitEvidence(for: .dpnsDomain), Self.wait)
    }

    /// An app transition whose wait returned no verified result, proved
    /// afterwards by a block that holds exactly its bytes.
    func testShouldReadAnAppTransitionProvedByALaterRead() throws {
        let evidence = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.absentStep("app_transition", Self.readLater)))
        XCTAssertEqual(evidence, WalletWriteEvidence(steps: [
            WalletWriteStepEvidence(step: .appTransition, wait: .absent(.provedByLaterRead)),
        ]))
        XCTAssertNil(evidence.waitEvidence(for: .appTransition))
    }

    func testShouldKeepAnAbsentReasonThisVersionDoesNotKnow() throws {
        let evidence = try WalletWriteEvidence.decode(json: Self.evidenceJSON(
            Self.absentStep("identity_credit_transfer", #"{"type": "proved_by_receipt", "tag": 3, "height": 9}"#),
            // A known name under a tag it never had is not that reason.
            Self.absentStep("identity_credit_transfer_to_addresses", #"{"type": "earlier_result_adopted", "tag": 7}"#),
            // Nor is another name under a known tag, or a known name under
            // another reason's tag.
            Self.absentStep("shield", #"{"type": "proved_by_receipt", "tag": 2}"#),
            Self.absentStep("shield_from_identity", #"{"type": "effect_proved_by_later_read", "tag": 1}"#)))

        XCTAssertEqual(evidence.steps, [
            WalletWriteStepEvidence(
                step: .identityCreditTransfer,
                wait: .absent(.other(BatchOtherValue(type: "proved_by_receipt", tag: 3, fields: ["height": 9])))),
            WalletWriteStepEvidence(
                step: .identityCreditTransferToAddresses,
                wait: .absent(.other(BatchOtherValue(type: "earlier_result_adopted", tag: 7, fields: [:])))),
            WalletWriteStepEvidence(
                step: .shield,
                wait: .absent(.other(BatchOtherValue(type: "proved_by_receipt", tag: 2, fields: [:])))),
            WalletWriteStepEvidence(
                step: .shieldFromIdentity,
                wait: .absent(.other(BatchOtherValue(type: "effect_proved_by_later_read", tag: 1, fields: [:])))),
        ])
    }

    // MARK: Refusals

    func testShouldRefuseAnObjectThatIsNotTheContract() {
        let malformed = [
            "", "{", "[]", "null", #"{"steps": null}"#, "{}", #"{"steps": {}}"#, #"{"steps": [1]}"#,
            // A step without a name, or with a name that is not text.
            Self.evidenceJSON(#"{"wait_result": null, "absent": \#(Self.adopted)}"#),
            Self.evidenceJSON(#"{"step": 3, "wait_result": null, "absent": \#(Self.adopted)}"#),
            // Neither or both of the wait and the reason, or a key left out:
            // Rust writes both keys, the inactive one as null.
            Self.evidenceJSON(#"{"step": "identity_create", "wait_result": null, "absent": null}"#),
            Self.evidenceJSON(#"{"step": "identity_create"}"#),
            Self.evidenceJSON(#"{"step": "identity_create", "absent": \#(Self.adopted)}"#),
            Self.evidenceJSON(#"{"step": "identity_create", "wait_result": \#(Self.waitJSON)}"#),
            Self.evidenceJSON(
                #"{"step": "identity_create", "wait_result": \#(Self.waitJSON), "absent": \#(Self.adopted)}"#),
            // A wait the SDK's parser refuses, and reasons that are not tagged values.
            Self.evidenceJSON(Self.waitedStep("identity_create").replacingOccurrences(
                of: #""execution_proved": true,"#, with: "")),
            Self.evidenceJSON(Self.absentStep("identity_create", #""earlier_result_adopted""#)),
            Self.evidenceJSON(Self.absentStep("identity_create", #"{"type": "earlier_result_adopted"}"#)),
        ]
        for json in malformed {
            XCTAssertThrowsError(try WalletWriteEvidence.decode(json: json), json)
        }
    }

    // MARK: Reading what a call wrote

    func testShouldReadWhatACallWroteAndNeverFailTheWrite() throws {
        let text = try XCTUnwrap(strdup(Self.toppedUp))
        defer { free(text) }
        XCTAssertEqual(WalletWriteEvidence.read(text), .success(try WalletWriteEvidence.decode(json: Self.toppedUp)))
        XCTAssertEqual(String(cString: text), Self.toppedUp, "the string is read, not changed")

        // Success is read from the result code, never from the pointer: none,
        // or one that does not read, says why there is no evidence.
        XCTAssertEqual(WalletWriteEvidence.read(nil), .failure(.notWritten))
        let broken = try XCTUnwrap(strdup(#"{"steps": [{"step": "identity_create"}]}"#))
        defer { free(broken) }
        guard case .failure(.unreadable(let reason)) = WalletWriteEvidence.read(broken) else {
            return XCTFail("expected an unreadable evidence")
        }
        XCTAssertTrue(reason.contains("evidence.steps[0]"), "the reason says where: \(reason)")
    }

    // MARK: The shared body of a wallet write

    /// A fake C call of a wallet write: it checks the slot it was handed,
    /// writes `text` there (a string the test owns, freed by `freeString`) and
    /// returns `code`.
    private final class FakeCall: @unchecked Sendable {
        var slotWasNull: Bool?
        var calls = 0
        var frees: [UnsafeMutablePointer<CChar>?] = []

        func call(
            writing text: String?, code: PlatformWalletFFIResultCode = PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS
        ) -> (UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> PlatformWalletFFIResult {
            { slot in
                self.calls += 1
                self.slotWasNull = slot == nil
                if let slot {
                    XCTAssertNil(slot.pointee, "the slot starts null")
                    slot.pointee = text.flatMap { strdup($0) }
                }
                return PlatformWalletFFIResult(code: code, message: nil)
            }
        }

        func freeString(_ string: UnsafeMutablePointer<CChar>?) {
            frees.append(string)
            free(string)
        }
    }

    func testShouldReturnTheValueAndTheEvidenceOfTheEvidenceForm() throws {
        let fake = FakeCall()
        let written = try WaitEvidenceRequest.keepWalletWrite.walletCall(
            fake.call(writing: Self.toppedUp), value: { 7 }, freeString: fake.freeString)

        XCTAssertEqual(fake.slotWasNull, false, "the evidence form passes a slot")
        XCTAssertEqual(written.value, 7)
        XCTAssertEqual(written.evidence, .success(try WalletWriteEvidence.decode(json: Self.toppedUp)))
        XCTAssertEqual(fake.frees.count, 1, "the string is freed once")
        XCTAssertNotNil(fake.frees.first ?? nil)
    }

    func testShouldReturnTheValueWithNoEvidenceWhenASuccessWroteNone() throws {
        let fake = FakeCall()
        let written = try WaitEvidenceRequest.keepWalletWrite.walletCall(
            fake.call(writing: nil), value: { 7 }, freeString: fake.freeString)

        XCTAssertEqual(written.value, 7, "the write succeeded, and its value stands")
        XCTAssertEqual(written.evidence, .failure(.notWritten))
        XCTAssertEqual(fake.frees.count, 1)
        XCTAssertNil(fake.frees.first ?? nil, "nothing was written to free")
    }

    func testShouldReturnTheValueWithADecodeErrorWhenTheEvidenceDoesNotRead() throws {
        let unreadable = [
            #"{"steps": "none"}"#,
            // A step that leaves out its inactive key.
            Self.evidenceJSON(#"{"step": "identity_create", "absent": \#(Self.adopted)}"#),
            Self.evidenceJSON(#"{"step": "identity_top_up", "wait_result": \#(Self.waitJSON)}"#),
        ]
        for json in unreadable {
            let fake = FakeCall()
            let written = try WaitEvidenceRequest.keepWalletWrite.walletCall(
                fake.call(writing: json), value: { 7 }, freeString: fake.freeString)

            XCTAssertEqual(written.value, 7, "the write succeeded, and its value stands: \(json)")
            guard case .failure(.unreadable) = written.evidence else {
                return XCTFail("expected an unreadable evidence, got \(written.evidence)")
            }
            XCTAssertEqual(fake.frees.count, 1, "the string is freed once")
            XCTAssertNotNil(fake.frees.first ?? nil)
        }
    }

    func testShouldPassNoSlotForThePlainForm() throws {
        let fake = FakeCall()
        let written: (value: Int, evidence: Void) = try WaitEvidenceRequest.discard.walletCall(
            fake.call(writing: Self.toppedUp), value: { 7 }, freeString: fake.freeString)

        XCTAssertEqual(fake.slotWasNull, true, "the plain form asks for no evidence")
        XCTAssertEqual(written.value, 7)
        XCTAssertEqual(fake.frees.count, 1)
        XCTAssertNil(fake.frees.first ?? nil, "nothing was asked for, so nothing is freed")
    }

    func testShouldThrowTheCallsErrorAndBuildNoValueInBothForms() throws {
        for wanted in [false, true] {
            let fake = FakeCall()
            var built = false
            let call = fake.call(writing: nil, code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_PARAMETER)
            do {
                if wanted {
                    _ = try WaitEvidenceRequest.keepWalletWrite.walletCall(
                        call, value: { built = true }, freeString: fake.freeString)
                } else {
                    _ = try WaitEvidenceRequest.discard.walletCall(
                        call, value: { built = true }, freeString: fake.freeString)
                }
                XCTFail("a failed call throws")
            } catch PlatformWalletError.invalidParameter {
            } catch {
                XCTFail("expected the call's own error, got \(error)")
            }
            XCTAssertFalse(built, "no value is built from a failed call")
            XCTAssertEqual(fake.frees.count, 1)
            XCTAssertNil(fake.frees.first ?? nil)
        }
    }

    // MARK: Through a wallet write's body

    private func wallet() -> ManagedPlatformWallet {
        ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
    }

    private func signer() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    /// A top-up's evidence form hands its export a slot, and a success that
    /// wrote nothing there returns its balance with no evidence.
    func testShouldReturnTheBalanceOfATopUpThatWroteNoEvidence() async throws {
        let fake = FakeCall()
        let written = try await wallet().topUpFromAccountAddresses(
            identityId: Self.id(1), accountIndex: 0, amountCredits: 1, feeReserveCredits: 1,
            signer: try signer(), storage: WalletStorage(), waitEvidence: .keepWalletWrite
        ) { _, _, _, _, _, _, _, outBalance, waitResultOut in
            fake.slotWasNull = waitResultOut == nil
            outBalance!.pointee = 42
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }

        XCTAssertEqual(fake.slotWasNull, false)
        XCTAssertEqual(written.value, 42)
        XCTAssertEqual(written.evidence, .failure(.notWritten))
    }

    /// The plain form of a write and its evidence form call the same export
    /// and fail alike: here the real one, which finds no wallet under a null
    /// handle and writes no evidence.
    func testShouldFailAlikeInBothFormsThroughTheRealExport() async throws {
        let wallet = wallet()
        let signer = try signer()

        func refusal(_ write: () async throws -> Void) async -> String {
            do {
                try await write()
                return "succeeded"
            } catch {
                return String(describing: error)
            }
        }

        let transfer = await refusal {
            try await wallet.transferCredits(
                fromIdentityId: Self.id(1), toIdentityId: Self.id(2), amount: 1, signer: signer)
        }
        let transferWithEvidence = await refusal {
            _ = try await wallet.transferCreditsWithWaitResult(
                fromIdentityId: Self.id(1), toIdentityId: Self.id(2), amount: 1, signer: signer)
        }
        XCTAssertTrue(transfer.contains("notFound"), transfer)
        XCTAssertEqual(transfer, transferWithEvidence)

        // An address that does not parse is refused before the wallet is read.
        let withdrawal = await refusal {
            try await wallet.withdrawCredits(
                identityId: Self.id(1), amount: 1, toAddress: "not an address", signer: signer)
        }
        let withdrawalWithEvidence = await refusal {
            _ = try await wallet.withdrawCreditsWithWaitResult(
                identityId: Self.id(1), amount: 1, toAddress: "not an address", signer: signer)
        }
        XCTAssertTrue(withdrawal.contains("invalidParameter"), withdrawal)
        XCTAssertEqual(withdrawal, withdrawalWithEvidence)

        let topUp = await refusal {
            _ = try await wallet.topUpIdentityFromAddresses(
                identityId: Self.id(1),
                inputs: [.init(addressType: 0, hash: Data(repeating: 0x11, count: 20), credits: 1_000)],
                addressSigner: signer)
        }
        let topUpWithEvidence = await refusal {
            _ = try await wallet.topUpIdentityFromAddressesWithWaitResult(
                identityId: Self.id(1),
                inputs: [.init(addressType: 0, hash: Data(repeating: 0x11, count: 20), credits: 1_000)],
                addressSigner: signer)
        }
        XCTAssertTrue(topUp.contains("notFound"), topUp)
        XCTAssertEqual(topUp, topUpWithEvidence)
    }

    // MARK: The result

    func testShouldCompareWriteResultsByTheirValueAndTheirEvidence() throws {
        let evidence = try WalletWriteEvidence.decode(json: Self.toppedUp)
        let result = WalletWriteResult(value: 7, evidence: .success(evidence))
        XCTAssertEqual(result, WalletWriteResult(value: 7, evidence: .success(evidence)))
        XCTAssertNotEqual(result, WalletWriteResult(value: 8, evidence: .success(evidence)), "another value")
        XCTAssertNotEqual(result, WalletWriteResult(value: 7, evidence: .failure(.notWritten)), "no evidence")
        XCTAssertEqual(try result.evidence.get().waitEvidence(for: .identityTopUp)?.receipt?.blockHeight, 42)
    }
}
