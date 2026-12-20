import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkDashPay` (the DashPay
/// area), for its Objective-C++ class only (`ios/DashSdkDashPay.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkDashPay.ts` first, then makes the SDK call on the main
/// actor. Documents are signed with the manager's `KeychainSigner`; DashPay's
/// contact keys come from the Keychain mnemonic through `MnemonicResolver`,
/// inside the SDK. The stored-row reads fetch the SDK's own SwiftData models
/// through the manager's container and write nothing.
@objc(DashSdkDashPayImpl)
public final class DashSdkDashPayImpl: NSObject, Sendable {
    @objc public override init() {
        super.init()
    }

    /// The module is going away. It holds nothing per manager or per
    /// instance.
    @objc public func invalidate() {}

    /// The manager's identity signer, as every other signing call of the
    /// package builds it.
    @MainActor
    private static func signer(_ entry: DashSdkManagerEntry) -> KeychainSigner {
        KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    // MARK: - Profiles

    @objc(createProfile:walletId:args:resolve:reject:)
    public func createProfile(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        submitProfile(managerId, walletId, args, create: true, resolve, reject)
    }

    @objc(updateProfile:walletId:args:resolve:reject:)
    public func updateProfile(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        submitProfile(managerId, walletId, args, create: false, resolve, reject)
    }

    /// `createDashPayProfile` or `updateDashPayProfile`, as the method named.
    private func submitProfile(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, create: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                identity: try given.id("identityId"),
                update: try DashSdkDashPayMarshal.profileUpdate(args, given))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let profile = create
                ? try await wallet.createDashPayProfile(
                    identityId: input.identity, update: input.update, signer: Self.signer(entry))
                : try await wallet.updateDashPayProfile(
                    identityId: input.identity, update: input.update, signer: Self.signer(entry))
            return DashSdkMarshal.profile(profile)
        }
    }

    @objc(syncProfiles:walletId:resolve:reject:)
    public func syncProfiles(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return Int(try await wallet.syncDashPayProfiles())
        }
    }

    @objc(paymentAddressSupport:walletId:resolve:reject:)
    public func paymentAddressSupport(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkDashPayMarshal.paymentAddressSupport(try await wallet.dashPayPaymentAddressSupport())
        }
    }

    @objc(paymentAddressBytes:text:network:resolve:reject:)
    public func paymentAddressBytes(
        _ kind: Any?, text: Any?, network: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (kind: try DashSdkMarshal.paymentAddressKind(try DashSdkArguments.string(kind, "kind"), "kind"),
             text: try DashSdkArguments.string(text, "text"),
             network: try DashSdkMarshal.network(try DashSdkArguments.string(network, "network"), "network"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.hex(try DashPayProfile.paymentAddressBytes(
                kind: input.kind, from: input.text, network: input.network))
        }
    }

    @objc(buildAutoAcceptQr:walletId:identityId:username:resolve:reject:)
    public func buildAutoAcceptQr(
        _ managerId: Any?, walletId: Any?, identityId: Any?, username: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                identity: try DashSdkCalls.id(identityId, "identityId"),
                username: try DashSdkArguments.string(username, "username"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try await wallet.buildAutoAcceptQR(ownerIdentityId: input.identity, username: input.username)
        }
    }

    @objc(sendContactRequestFromQr:walletId:senderIdentityId:uri:resolve:reject:)
    public func sendContactRequestFromQr(
        _ managerId: Any?, walletId: Any?, senderIdentityId: Any?, uri: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
                uri: try DashSdkArguments.string(uri, "uri"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            _ = try await wallet.sendContactRequestFromQR(
                senderIdentityId: input.sender, uri: input.uri, signer: Self.signer(entry))
            return nil
        }
    }

    // MARK: - Contacts and requests

    /// The owner's `PersistentDashpayContactRequest` rows, in the store's
    /// order and unfiltered beyond the owner.
    @objc(dashPayContactRequests:ownerIdentityId:resolve:reject:)
    public func dashPayContactRequests(
        _ managerId: Any?, ownerIdentityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let owner = input.owner
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentDashpayContactRequest>(
                predicate: #Predicate { $0.ownerIdentityId == owner }))
            return rows.map(DashSdkDashPayMarshal.contactRequest)
        }
    }

    @objc(setContactInfo:walletId:args:resolve:reject:)
    public func setContactInfo(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                identity: try given.id("identityId"),
                contact: try given.id("contactId"),
                alias: try given.optionalString("alias"),
                note: try given.optionalString("note"),
                hidden: try DashSdkDashPayMarshal.bool(args, "hidden", "args"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let outcome = try await wallet.setDashPayContactInfo(
                identityId: input.identity,
                contactId: input.contact,
                alias: input.alias,
                note: input.note,
                hidden: input.hidden,
                signer: Self.signer(entry))
            return DashSdkDashPayMarshal.contactInfoOutcome(outcome)
        }
    }

    @objc(ignoreContactSender:walletId:ourIdentityId:contactIdentityId:resolve:reject:)
    public func ignoreContactSender(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, contactIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.pair(managerId, walletId, ourIdentityId, contactIdentityId) })
        else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            try await wallet.ignoreContactSender(ourIdentityId: input.ours, contactIdentityId: input.contact)
            return nil
        }
    }

    @objc(unignoreContactSender:walletId:ourIdentityId:contactIdentityId:resolve:reject:)
    public func unignoreContactSender(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, contactIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.pair(managerId, walletId, ourIdentityId, contactIdentityId) })
        else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            try await wallet.unignoreContactSender(ourIdentityId: input.ours, contactIdentityId: input.contact)
            return nil
        }
    }

    /// The manager, the wallet, our identity and a contact.
    private static func pair(
        _ managerId: Any?, _ walletId: Any?, _ ourIdentityId: Any?, _ contactIdentityId: Any?
    ) throws -> (manager: String, wallet: Data, ours: Data, contact: Data) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (
            manager: ids.manager, wallet: ids.wallet,
            ours: try DashSdkCalls.id(ourIdentityId, "ourIdentityId"),
            contact: try DashSdkCalls.id(contactIdentityId, "contactIdentityId"))
    }

    /// The owner's `PersistentDashpayIgnoredSender` rows, in the store's order.
    @objc(dashPayIgnoredSenders:ownerIdentityId:resolve:reject:)
    public func dashPayIgnoredSenders(
        _ managerId: Any?, ownerIdentityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let owner = input.owner
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentDashpayIgnoredSender>(
                predicate: #Predicate { $0.ownerIdentityId == owner }))
            return rows.map(DashSdkDashPayMarshal.ignoredSender)
        }
    }

    @objc(acceptPrivateContactRequest:walletId:ourIdentityId:senderIdentityId:account:resolve:reject:)
    public func acceptPrivateContactRequest(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, account: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                ours: try DashSdkCalls.id(ourIdentityId, "ourIdentityId"),
                sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
                account: try DashSdkArguments.number(account, "account"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            guard let request = try wallet.managedIdentity(identityId: input.ours)
                .getIncomingContactRequest(senderId: input.sender)
            else {
                throw DashSdkBridgeError(
                    "the wallet holds no incoming contact request from senderIdentityId to ourIdentityId")
            }
            _ = try await entry.manager.acceptPrivateContactRequest(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                request: request,
                signer: Self.signer(entry))
            return nil
        }
    }

    @objc(privateContactReadiness:walletId:identityId:resolve:reject:)
    public func privateContactReadiness(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.identity(managerId, walletId, identityId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkDashPayMarshal.readiness(try wallet.privateContactReadiness(identityId: input.identity))
        }
    }

    @objc(privatePaymentsRestoreFailure:walletId:identityId:resolve:reject:)
    public func privatePaymentsRestoreFailure(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.identity(managerId, walletId, identityId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkMarshal.orNull(try wallet.privatePaymentsRestoreFailure(identityId: input.identity))
        }
    }

    /// The manager, the wallet and one identity.
    private static func identity(
        _ managerId: Any?, _ walletId: Any?, _ identityId: Any?
    ) throws -> (manager: String, wallet: Data, identity: Data) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
    }

    @objc(privatePairHeld:walletId:senderIdentityId:recipientIdentityId:resolve:reject:)
    public func privatePairHeld(
        _ managerId: Any?, walletId: Any?, senderIdentityId: Any?, recipientIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.direction(managerId, walletId, senderIdentityId, recipientIdentityId)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try wallet.privatePairHeld(senderId: input.sender, recipientId: input.recipient)
        }
    }

    @objc(publicContactRequestUnconfirmed:walletId:senderIdentityId:recipientIdentityId:resolve:reject:)
    public func publicContactRequestUnconfirmed(
        _ managerId: Any?, walletId: Any?, senderIdentityId: Any?, recipientIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.direction(managerId, walletId, senderIdentityId, recipientIdentityId)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try wallet.publicContactRequestUnconfirmed(senderId: input.sender, recipientId: input.recipient)
        }
    }

    /// The manager, the wallet, a sender of the wallet and a recipient.
    private static func direction(
        _ managerId: Any?, _ walletId: Any?, _ senderIdentityId: Any?, _ recipientIdentityId: Any?
    ) throws -> (manager: String, wallet: Data, sender: Data, recipient: Data) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (
            manager: ids.manager, wallet: ids.wallet,
            sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
            recipient: try DashSdkCalls.id(recipientIdentityId, "recipientIdentityId"))
    }

    // MARK: - Payments

    @objc(sendDashPayPayment:walletId:args:resolve:reject:)
    public func sendDashPayPayment(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                from: try given.id("fromIdentityId"),
                to: try given.id("toContactIdentityId"),
                amount: try given.uint64("amountDuffs"),
                memo: try given.optionalString("memo"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let sent = try await wallet.sendDashPayPayment(
                fromIdentityId: input.from,
                toContactIdentityId: input.to,
                amountDuffs: input.amount,
                memo: input.memo)
            return DashSdkDashPayMarshal.paymentSent(txid: sent.txid, feeDuffs: sent.feeDuffs)
        }
    }

    /// `coreWallet().pooledSpendableBalance()` with the SDK's default account
    /// type and index.
    @objc(contactPaymentSpendableBalance:walletId:resolve:reject:)
    public func contactPaymentSpendableBalance(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkMarshal.decimal(try wallet.coreWallet().pooledSpendableBalance())
        }
    }

    @objc(refreshDashPayPayments:walletId:identityId:resolve:reject:)
    public func refreshDashPayPayments(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.identity(managerId, walletId, identityId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let payments = try DashSdkCalls.entry(input.manager).manager.refreshDashPayPayments(
                walletId: input.wallet, identityId: input.identity)
            return payments.map(DashSdkDashPayMarshal.payment)
        }
    }

    /// The owner's `PersistentDashpayPayment` rows, in the store's order.
    @objc(dashPayPayments:ownerIdentityId:resolve:reject:)
    public func dashPayPayments(
        _ managerId: Any?, ownerIdentityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let owner = input.owner
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentDashpayPayment>(
                predicate: #Predicate { $0.ownerIdentityId == owner }))
            return rows.map(DashSdkDashPayMarshal.storedPayment)
        }
    }

    // MARK: - Invitations

    @objc(invitationDuffsLimits:reject:)
    public func invitationDuffsLimits(_ resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        DashSdkCalls.run(resolve, reject) {
            [
                "minDuffs": DashSdkMarshal.decimal(ManagedPlatformWallet.minInvitationDuffs),
                "maxDuffs": DashSdkMarshal.decimal(ManagedPlatformWallet.maxInvitationDuffs),
            ]
        }
    }

    @objc(invitationMinimumDuffs:walletId:resolve:reject:)
    public func invitationMinimumDuffs(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkMarshal.decimal(try await wallet.invitationMinimumDuffs())
        }
    }

    @objc(createInvitation:walletId:args:resolve:reject:)
    public func createInvitation(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                amount: try given.uint64("amountDuffs"),
                account: try given.number("fundingAccount"),
                inviter: try given.optionalId("inviterIdentityId"),
                username: try given.optionalString("inviterUsername"),
                now: try DashSdkDashPayMarshal.unixSeconds(given, "nowUnix"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try await wallet.createInvitation(
                amountDuffs: input.amount,
                fundingAccount: input.account,
                inviterIdentityId: input.inviter,
                inviterUsername: input.username,
                nowUnix: input.now)
        }
    }

    @objc(parseInvitation:walletId:uri:resolve:reject:)
    public func parseInvitation(
        _ managerId: Any?, walletId: Any?, uri: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, uri: try DashSdkArguments.string(uri, "uri"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkDashPayMarshal.invitationPreview(try wallet.parseInvitation(uri: input.uri))
        }
    }

    /// The wallet's `PersistentInvitation` rows, in the store's order.
    @objc(invitations:walletId:resolve:reject:)
    public func invitations(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let walletBytes = input.wallet
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentInvitation>(
                predicate: #Predicate { $0.walletId == walletBytes }))
            return rows.map(DashSdkDashPayMarshal.invitation)
        }
    }

    /// `prePersistIdentityKeysForRegistration(identityIndex:)` stores the new
    /// identity's keys in the Keychain, then `claimInvitation` registers
    /// exactly the keys it returned.
    ///
    /// The Swift SDK has no call that derives and stores the classical
    /// DashPay pair (SwiftExampleApp's `IdentityRegistrationKeys` does it in
    /// app code, with the DashPay contract id and the pair's key layout), so
    /// `includeDashPayKeys` where the key set says the network takes the pair
    /// is refused as unavailable on iOS, before anything is sent, rather than
    /// registering an identity without it.
    @objc(claimInvitation:walletId:args:resolve:reject:)
    public func claimInvitation(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                uri: try given.string("uri"),
                index: try given.number("identityIndex"),
                includeDashPayKeys: try DashSdkDashPayMarshal.bool(args, "includeDashPayKeys", "args"),
                now: try DashSdkDashPayMarshal.unixSeconds(given, "nowUnix"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let keys = try await wallet.prePersistIdentityKeysForRegistration(identityIndex: input.index)
            if input.includeDashPayKeys && keys.takesClassicalDashPayKeys {
                throw DashSdkCalls.unavailableOnIOS(
                    "claimInvitation with includeDashPayKeys on a network that takes the classical DashPay pair",
                    "call that derives and stores that pair")
            }
            let identity = try await wallet.claimInvitation(
                uri: input.uri,
                identityIndex: input.index,
                identityPubkeys: keys.keys,
                signer: Self.signer(entry),
                nowUnix: input.now)
            return DashSdkMarshal.hex(try identity.getId())
        }
    }

    @objc(reclaimInvitationAsTopUp:walletId:args:resolve:reject:)
    public func reclaimInvitationAsTopUp(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                identity: try given.id("identityId"),
                txid: try given.id("outPointTxid"),
                vout: try given.number("outPointVout"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let balance = try await wallet.resumeTopUpWithAssetLock(
                identityId: input.identity,
                outPointTxid: input.txid,
                outPointVout: input.vout,
                consumeInvitationVoucher: true)
            return DashSdkMarshal.decimal(balance)
        }
    }

    /// `prePersistIdentityKeysForRegistration(identityIndex:)`, then
    /// `resumeIdentityWithAssetLock` with exactly the keys it returned.
    @objc(reclaimInvitationAsNewIdentity:walletId:args:resolve:reject:)
    public func reclaimInvitationAsNewIdentity(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                txid: try given.id("outPointTxid"),
                vout: try given.number("outPointVout"),
                index: try given.number("identityIndex"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let keys = try await wallet.prePersistIdentityKeysForRegistration(identityIndex: input.index)
            let (identityId, _) = try await wallet.resumeIdentityWithAssetLock(
                outPointTxid: input.txid,
                outPointVout: input.vout,
                identityIndex: input.index,
                identityPubkeys: keys.keys,
                signer: Self.signer(entry),
                consumeInvitationVoucher: true)
            return DashSdkMarshal.hex(identityId)
        }
    }
}
