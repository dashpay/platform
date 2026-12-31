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
        submitProfile(managerId, walletId, args, create: true, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the profile the plain form resolves with.
    @objc(createProfileWithWaitResult:walletId:args:resolve:reject:)
    public func createProfileWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        submitProfile(managerId, walletId, args, create: true, wantWaitResult: true, resolve, reject)
    }

    @objc(updateProfile:walletId:args:resolve:reject:)
    public func updateProfile(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        submitProfile(managerId, walletId, args, create: false, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the profile the plain form resolves with.
    @objc(updateProfileWithWaitResult:walletId:args:resolve:reject:)
    public func updateProfileWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        submitProfile(managerId, walletId, args, create: false, wantWaitResult: true, resolve, reject)
    }

    /// `createDashPayProfile` or `updateDashPayProfile`, as the method named, or
    /// its `...WithWaitResult` form.
    private func submitProfile(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, create: Bool, wantWaitResult: Bool,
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
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let profile = create
                    ? try await wallet.createDashPayProfile(
                        identityId: input.identity, update: input.update, signer: signer)
                    : try await wallet.updateDashPayProfile(
                        identityId: input.identity, update: input.update, signer: signer)
                return DashSdkMarshal.profile(profile)
            }
            let written = create
                ? try await wallet.createDashPayProfileWithWaitResult(
                    identityId: input.identity, update: input.update, signer: signer)
                : try await wallet.updateDashPayProfileWithWaitResult(
                    identityId: input.identity, update: input.update, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.profile(written.value), evidence: written.evidence)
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

    @objc(sendContactRequestFromQr:walletId:senderIdentityId:uri:intent:shieldedAddress:resolve:reject:)
    public func sendContactRequestFromQr(
        _ managerId: Any?, walletId: Any?, senderIdentityId: Any?, uri: Any?, intent: Any?, shieldedAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendFromQr(
            managerId, walletId, senderIdentityId, uri, intent, shieldedAddress, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(sendContactRequestFromQrWithWaitResult:walletId:senderIdentityId:uri:intent:shieldedAddress:resolve:reject:)
    public func sendContactRequestFromQrWithWaitResult(
        _ managerId: Any?, walletId: Any?, senderIdentityId: Any?, uri: Any?, intent: Any?, shieldedAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendFromQr(
            managerId, walletId, senderIdentityId, uri, intent, shieldedAddress, wantWaitResult: true, resolve, reject)
    }

    /// `sendContactRequestFromQR`, or its `...WithWaitResult` form.
    private func sendFromQr(
        _ managerId: Any?, _ walletId: Any?, _ senderIdentityId: Any?, _ uri: Any?, _ intent: Any?,
        _ shieldedAddress: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
                uri: try DashSdkArguments.string(uri, "uri"),
                intent: try DashSdkDashPayMarshal.contactRequestIntent(
                    DashSdkArguments.string(intent, "intent"), "intent"),
                choice: try DashSdkDashPayMarshal.shieldedAddressChoice(
                    DashSdkArguments.optionalString(shieldedAddress, "shieldedAddress"), "shieldedAddress"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let outcome = try await wallet.sendContactRequestFromQR(
                    senderIdentityId: input.sender, uri: input.uri, intent: input.intent,
                    shieldedAddress: input.choice, signer: signer)
                return DashSdkDashPayMarshal.contactRequestResult(outcome)
            }
            let written = try await wallet.sendContactRequestFromQRWithWaitResult(
                senderIdentityId: input.sender, uri: input.uri, intent: input.intent,
                shieldedAddress: input.choice, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.contactRequestResult(written.value), evidence: written.evidence)
        }
    }

    @objc(showContactCode:walletId:identityId:username:resolve:reject:)
    public func showContactCode(
        _ managerId: Any?, walletId: Any?, identityId: Any?, username: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ours = try Self.identity(managerId, walletId, identityId)
            return (
                manager: ours.manager, wallet: ours.wallet, identity: ours.identity,
                username: try DashSdkArguments.string(username, "username"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkDashPayMarshal.shownContactCode(
                try await wallet.showContactCode(ownerIdentityId: input.identity, username: input.username))
        }
    }

    @objc(contactRequestsFromCode:walletId:identityId:resolve:reject:)
    public func contactRequestsFromCode(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.identity(managerId, walletId, identityId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try await wallet.contactRequestsFromCode(identityId: input.identity).map(DashSdkMarshal.hex)
        }
    }

    @objc(contactCodeUsername:resolve:reject:)
    public func contactCodeUsername(
        _ code: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let text = DashSdkCalls.read(reject, { try DashSdkArguments.string(code, "code") }) else { return }
        DashSdkCalls.run(resolve, reject) { try ManagedPlatformWallet.contactCodeUsername(text) }
    }

    @objc(contactCodeKind:resolve:reject:)
    public func contactCodeKind(
        _ code: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let text = DashSdkCalls.read(reject, { try DashSdkArguments.string(code, "code") }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkDashPayMarshal.contactCodeKind(try ManagedPlatformWallet.contactCodeKind(text))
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
        saveContactInfo(managerId, walletId, args, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the outcome the plain form resolves with.
    @objc(setContactInfoWithWaitResult:walletId:args:resolve:reject:)
    public func setContactInfoWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        saveContactInfo(managerId, walletId, args, wantWaitResult: true, resolve, reject)
    }

    /// `setDashPayContactInfo`, or its `...WithWaitResult` form.
    private func saveContactInfo(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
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
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let outcome = try await wallet.setDashPayContactInfo(
                    identityId: input.identity,
                    contactId: input.contact,
                    alias: input.alias,
                    note: input.note,
                    hidden: input.hidden,
                    signer: signer)
                return DashSdkDashPayMarshal.contactInfoOutcome(outcome)
            }
            let written = try await wallet.setDashPayContactInfoWithWaitResult(
                identityId: input.identity,
                contactId: input.contact,
                alias: input.alias,
                note: input.note,
                hidden: input.hidden,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.contactInfoOutcome(written.value), evidence: written.evidence)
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

    @objc(syncKeyExchangeContactRequests:walletId:resolve:reject:)
    public func syncKeyExchangeContactRequests(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            // The SDK's own store: the wrapping key is in the Keychain, where
            // `PlatformWalletManager.deleteWallet` deletes it.
            let result = try await wallet.syncKeyExchangeContactRequests(secretStore: KeyExchangeSecretStore())
            return DashSdkDashPayMarshal.keyExchangeSyncReport(result)
        }
    }

    @objc(contactRequestRoute:walletId:identityId:contactId:resolve:reject:)
    public func contactRequestRoute(
        _ managerId: Any?, walletId: Any?, identityId: Any?, contactId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ours = try Self.identity(managerId, walletId, identityId)
            return (
                manager: ours.manager, wallet: ours.wallet, identity: ours.identity,
                contact: try DashSdkArguments.optionalString(contactId, "contactId")
                    .map { try DashSdkArguments.id($0, "contactId") })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkDashPayMarshal.contactRequestRoute(
                try await wallet.contactRequestRoute(identityId: input.identity, contactId: input.contact))
        }
    }

    @objc(sendKeyExchangeContactRequest:walletId:args:resolve:reject:)
    public func sendKeyExchangeContactRequest(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendKeyExchangeRequest(managerId, walletId, args, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(sendKeyExchangeContactRequestWithWaitResult:walletId:args:resolve:reject:)
    public func sendKeyExchangeContactRequestWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendKeyExchangeRequest(managerId, walletId, args, wantWaitResult: true, resolve, reject)
    }

    /// `sendKeyExchangeContactRequest`, or its `...WithWaitResult` form.
    private func sendKeyExchangeRequest(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkPayments.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try given.number("account"),
                sender: try given.id("senderId"),
                recipient: try given.id("recipientId"),
                intent: try DashSdkDashPayMarshal.keyExchangeRequestIntent(
                    try given.string("intent"), "args.intent"),
                label: try given.optionalString("accountLabel"))
        }) else { return }
        DashSdkPayments.run(resolve, reject) { willPay in
            let entry = try DashSdkCalls.entry(input.manager)
            // The SDK's own store, as for the read (`syncKeyExchangeContactRequests`).
            willPay()
            if !wantWaitResult {
                let outcome = try await entry.manager.sendKeyExchangeContactRequest(
                    walletId: input.wallet,
                    resolver: MnemonicResolver(),
                    secretStore: KeyExchangeSecretStore(),
                    account: input.account,
                    senderIdentityId: input.sender,
                    recipientIdentityId: input.recipient,
                    intent: input.intent,
                    accountLabel: input.label)
                return DashSdkDashPayMarshal.keyExchangeRequestOutcome(outcome)
            }
            let written = try await entry.manager.sendKeyExchangeContactRequestWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                secretStore: KeyExchangeSecretStore(),
                account: input.account,
                senderIdentityId: input.sender,
                recipientIdentityId: input.recipient,
                intent: input.intent,
                accountLabel: input.label)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.keyExchangeRequestOutcome(written.value), evidence: written.evidence)
        }
    }

    /// The SDK's `sendKeyExchangeContactRequest` with a `contactCode`, then what the
    /// request it returned says of the code's proof.
    @objc(sendKeyExchangeContactRequestFromCode:walletId:args:resolve:reject:)
    public func sendKeyExchangeContactRequestFromCode(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendKeyExchangeRequestFromCode(managerId, walletId, args, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(sendKeyExchangeContactRequestFromCodeWithWaitResult:walletId:args:resolve:reject:)
    public func sendKeyExchangeContactRequestFromCodeWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendKeyExchangeRequestFromCode(managerId, walletId, args, wantWaitResult: true, resolve, reject)
    }

    /// `sendKeyExchangeContactRequestFromCode`, or its `...WithWaitResult` form.
    private func sendKeyExchangeRequestFromCode(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkPayments.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try given.number("account"),
                sender: try given.id("senderId"),
                recipient: try given.id("recipientId"),
                code: try given.string("code"))
        }) else { return }
        DashSdkPayments.run(resolve, reject) { willPay in
            let entry = try DashSdkCalls.entry(input.manager)
            willPay()
            if !wantWaitResult {
                let outcome = try await entry.manager.sendKeyExchangeContactRequest(
                    walletId: input.wallet,
                    resolver: MnemonicResolver(),
                    secretStore: KeyExchangeSecretStore(),
                    account: input.account,
                    senderIdentityId: input.sender,
                    recipientIdentityId: input.recipient,
                    contactCode: input.code)
                return DashSdkDashPayMarshal.keyExchangeRequestFromCode(outcome)
            }
            let written = try await entry.manager.sendKeyExchangeContactRequestWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                secretStore: KeyExchangeSecretStore(),
                account: input.account,
                senderIdentityId: input.sender,
                recipientIdentityId: input.recipient,
                contactCode: input.code)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.keyExchangeRequestFromCode(written.value), evidence: written.evidence)
        }
    }

    @objc(acceptContactRequestThroughKeyExchange:walletId:ourIdentityId:senderIdentityId:account:resolve:reject:)
    public func acceptContactRequestThroughKeyExchange(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, account: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        acceptThroughKeyExchange(
            managerId, walletId, ourIdentityId, senderIdentityId, account, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with the evidence alone (`WalletWriteEvidenceResult`): the plain form resolves with nothing.
    @objc(acceptContactRequestThroughKeyExchangeWithWaitResult:walletId:ourIdentityId:senderIdentityId:account:resolve:reject:)
    public func acceptContactRequestThroughKeyExchangeWithWaitResult(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, account: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        acceptThroughKeyExchange(
            managerId, walletId, ourIdentityId, senderIdentityId, account, wantWaitResult: true, resolve, reject)
    }

    /// `acceptContactRequestThroughKeyExchange`, or its `...WithWaitResult` form.
    private func acceptThroughKeyExchange(
        _ managerId: Any?, _ walletId: Any?, _ ourIdentityId: Any?, _ senderIdentityId: Any?, _ account: Any?,
        wantWaitResult: Bool, _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkPayments.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                ours: try DashSdkCalls.id(ourIdentityId, "ourIdentityId"),
                sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
                account: try DashSdkArguments.number(account, "account"))
        }) else { return }
        DashSdkPayments.run(resolve, reject) { willPay in
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            guard let request = try wallet.managedIdentity(identityId: input.ours)
                .getIncomingContactRequest(senderId: input.sender)
            else {
                throw DashSdkBridgeError(
                    "the wallet holds no incoming contact request from senderIdentityId to ourIdentityId")
            }
            willPay()
            if !wantWaitResult {
                _ = try await entry.manager.acceptContactRequestThroughKeyExchange(
                    walletId: input.wallet,
                    resolver: MnemonicResolver(),
                    secretStore: KeyExchangeSecretStore(),
                    account: input.account,
                    request: request)
                return nil
            }
            let written = try await entry.manager.acceptContactRequestThroughKeyExchangeWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                secretStore: KeyExchangeSecretStore(),
                account: input.account,
                request: request)
            return DashSdkBatchMarshal.walletWriteEvidence(written.evidence)
        }
    }

    @objc(keyExchangeRequestPending:walletId:senderIdentityId:recipientIdentityId:resolve:reject:)
    public func keyExchangeRequestPending(
        _ managerId: Any?, walletId: Any?, senderIdentityId: Any?, recipientIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.direction(managerId, walletId, senderIdentityId, recipientIdentityId)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try wallet.managedIdentity(identityId: input.sender)
                .isKeyExchangeRequestPending(contactId: input.recipient)
        }
    }

    @objc(latestContactRequests:walletId:identityId:contactId:resolve:reject:)
    public func latestContactRequests(
        _ managerId: Any?, walletId: Any?, identityId: Any?, contactId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ours = try Self.identity(managerId, walletId, identityId)
            return (
                manager: ours.manager, wallet: ours.wallet, identity: ours.identity,
                contact: try DashSdkCalls.id(contactId, "contactId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let latest = try await DashSdkCalls.entry(input.manager).manager.latestContactRequests(
                walletId: input.wallet, identityId: input.identity, contactId: input.contact)
            return DashSdkDashPayMarshal.latestContactRequests(latest)
        }
    }

    @objc(syncContactRequestsReporting:walletId:resolve:reject:)
    public func syncContactRequestsReporting(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkDashPayMarshal.contactRequestSyncReport(try await wallet.syncContactRequestsReporting())
        }
    }

    @objc(acceptPrivateContactRequest:walletId:ourIdentityId:senderIdentityId:account:shieldedAddress:resolve:reject:)
    public func acceptPrivateContactRequest(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, account: Any?,
        shieldedAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        acceptPrivate(managerId, walletId, ourIdentityId, senderIdentityId, account, shieldedAddress,
                      wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(acceptPrivateContactRequestWithWaitResult:walletId:ourIdentityId:senderIdentityId:account:shieldedAddress:resolve:reject:)
    public func acceptPrivateContactRequestWithWaitResult(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, account: Any?,
        shieldedAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        acceptPrivate(managerId, walletId, ourIdentityId, senderIdentityId, account, shieldedAddress,
                      wantWaitResult: true, resolve, reject)
    }

    /// `acceptPrivateContactRequest`, or its `...WithWaitResult` form.
    private func acceptPrivate(
        _ managerId: Any?, _ walletId: Any?, _ ourIdentityId: Any?, _ senderIdentityId: Any?, _ account: Any?,
        _ shieldedAddress: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                ours: try DashSdkCalls.id(ourIdentityId, "ourIdentityId"),
                sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
                account: try DashSdkArguments.number(account, "account"),
                choice: try DashSdkDashPayMarshal.shieldedAddressChoice(
                    DashSdkArguments.optionalString(shieldedAddress, "shieldedAddress"), "shieldedAddress"))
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
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let accepted = try await entry.manager.acceptPrivateContactRequest(
                    walletId: input.wallet,
                    resolver: MnemonicResolver(),
                    account: input.account,
                    request: request,
                    shieldedAddress: input.choice,
                    signer: signer)
                return DashSdkDashPayMarshal.acceptedContactRequest(accepted)
            }
            let written = try await entry.manager.acceptPrivateContactRequestWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                request: request,
                shieldedAddress: input.choice,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.acceptedContactRequest(written.value), evidence: written.evidence)
        }
    }

    @objc(acceptPublicContactRequest:walletId:ourIdentityId:senderIdentityId:shieldedAddress:resolve:reject:)
    public func acceptPublicContactRequest(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, shieldedAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        acceptPublic(managerId, walletId, ourIdentityId, senderIdentityId, shieldedAddress, wantWaitResult: false,
                     resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(acceptPublicContactRequestWithWaitResult:walletId:ourIdentityId:senderIdentityId:shieldedAddress:resolve:reject:)
    public func acceptPublicContactRequestWithWaitResult(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, shieldedAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        acceptPublic(managerId, walletId, ourIdentityId, senderIdentityId, shieldedAddress, wantWaitResult: true,
                     resolve, reject)
    }

    /// `acceptContactRequest`, or its `...WithWaitResult` form, on the request the wallet holds.
    private func acceptPublic(
        _ managerId: Any?, _ walletId: Any?, _ ourIdentityId: Any?, _ senderIdentityId: Any?,
        _ shieldedAddress: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                ours: try DashSdkCalls.id(ourIdentityId, "ourIdentityId"),
                sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
                choice: try DashSdkDashPayMarshal.shieldedAddressChoice(
                    DashSdkArguments.optionalString(shieldedAddress, "shieldedAddress"), "shieldedAddress"))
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
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let accepted = try await wallet.acceptContactRequest(
                    request, shieldedAddress: input.choice, signer: signer)
                return DashSdkDashPayMarshal.acceptedContactRequest(accepted)
            }
            let written = try await wallet.acceptContactRequestWithWaitResult(
                request, shieldedAddress: input.choice, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.acceptedContactRequest(written.value), evidence: written.evidence)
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
            return try rows.map(DashSdkDashPayMarshal.invitation)
        }
    }

    /// `claimInvitation(uri:identityIndex:identityPubkeys:signer:nowUnix:)`
    /// with the caller's key rows as given; their private keys are the
    /// caller's to have stored in the Keychain, as that call requires.
    @objc(claimInvitation:walletId:args:resolve:reject:)
    public func claimInvitation(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        claim(managerId, walletId, args, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the identity id the plain form resolves with.
    @objc(claimInvitationWithWaitResult:walletId:args:resolve:reject:)
    public func claimInvitationWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        claim(managerId, walletId, args, wantWaitResult: true, resolve, reject)
    }

    /// `claimInvitation`, or its `...WithWaitResult` form.
    private func claim(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                uri: try given.string("uri"),
                index: try given.number("identityIndex"),
                keys: try DashSdkDashPayMarshal.claimKeys(args),
                now: try DashSdkDashPayMarshal.unixSeconds(given, "nowUnix"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let identity = try await wallet.claimInvitation(
                    uri: input.uri,
                    identityIndex: input.index,
                    identityPubkeys: input.keys,
                    signer: signer,
                    nowUnix: input.now)
                return DashSdkMarshal.hex(try identity.getId())
            }
            let written = try await wallet.claimInvitationWithWaitResult(
                uri: input.uri,
                identityIndex: input.index,
                identityPubkeys: input.keys,
                signer: signer,
                nowUnix: input.now)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(try written.value.getId()), evidence: written.evidence)
        }
    }

    /// The arguments of `reclaimInvitationAsTopUp` and its
    /// `...WithWaitResult` sibling.
    private static func reclaimAsTopUpInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (manager: String, wallet: Data, identity: Data, txid: Data, vout: UInt32)
    {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: ids.manager, wallet: ids.wallet,
            identity: try given.id("identityId"),
            txid: try given.txid("outPointTxid"),
            vout: try given.number("outPointVout"))
    }

    @objc(reclaimInvitationAsTopUp:walletId:args:resolve:reject:)
    public func reclaimInvitationAsTopUp(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.reclaimAsTopUpInput(managerId, walletId, args)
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

    /// `resumeTopUpWithAssetLockWithWaitResult(identityId:outPointTxid:outPointVout:consumeInvitationVoucher: true)`.
    @objc(reclaimInvitationAsTopUpWithWaitResult:walletId:args:resolve:reject:)
    public func reclaimInvitationAsTopUpWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.reclaimAsTopUpInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let written = try await wallet.resumeTopUpWithAssetLockWithWaitResult(
                identityId: input.identity,
                outPointTxid: input.txid,
                outPointVout: input.vout,
                consumeInvitationVoucher: true)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `reclaimInvitationAsNewIdentity` and its
    /// `...WithWaitResult` sibling.
    private static func reclaimAsNewIdentityInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (manager: String, wallet: Data, txid: Data, vout: UInt32, index: UInt32,
            keys: [ManagedPlatformWallet.IdentityPubkey])
    {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: ids.manager, wallet: ids.wallet,
            txid: try given.txid("outPointTxid"),
            vout: try given.number("outPointVout"),
            index: try given.number("identityIndex"),
            keys: try DashSdkDashPayMarshal.claimKeys(args))
    }

    /// `resumeIdentityWithAssetLock(outPointTxid:outPointVout:identityIndex:identityPubkeys:signer:consumeInvitationVoucher: true)`
    /// with the caller's key rows as given, as `claimInvitation`.
    @objc(reclaimInvitationAsNewIdentity:walletId:args:resolve:reject:)
    public func reclaimInvitationAsNewIdentity(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.reclaimAsNewIdentityInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let (identityId, _) = try await wallet.resumeIdentityWithAssetLock(
                outPointTxid: input.txid,
                outPointVout: input.vout,
                identityIndex: input.index,
                identityPubkeys: input.keys,
                signer: signer,
                consumeInvitationVoucher: true)
            return DashSdkMarshal.hex(identityId)
        }
    }

    /// `resumeIdentityWithAssetLockWithWaitResult(...consumeInvitationVoucher: true)`,
    /// with the caller's key rows as given.
    @objc(reclaimInvitationAsNewIdentityWithWaitResult:walletId:args:resolve:reject:)
    public func reclaimInvitationAsNewIdentityWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.reclaimAsNewIdentityInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.resumeIdentityWithAssetLockWithWaitResult(
                outPointTxid: input.txid,
                outPointVout: input.vout,
                identityIndex: input.index,
                identityPubkeys: input.keys,
                signer: signer,
                consumeInvitationVoucher: true)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value.0), evidence: written.evidence)
        }
    }
}
