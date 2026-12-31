import Foundation
import SwiftDashSDK
import UIKit

/// What the app says of contact codes: under one it shows, on a request that came
/// from one, and after a send from one. What a code is, whether this device has a
/// record of it, which requests came from it and whether a request carries its
/// proof is the wallet's to say (`ManagedPlatformWallet.showContactCode`,
/// `contactRequestsFromCode`, `ContactRequest.hasContactCodeProof`).
enum ContactCodeTexts {
    // MARK: The owner

    /// On a request that came from a code this identity showed on this device.
    static let requestMark = "From your code"

    /// Under the code `shown`.
    static func caption(of shown: ShownContactCode) -> String {
        switch shown.kind {
        case .olderRequest:
            return "Scan to send me a contact request — auto-accepted for 1 hour."
        case .keyExchangeRequest:
            return "Scan to send me a contact request. Valid until \(AppDate.formatted(shown.validUntil))."
        }
    }

    /// What becomes of the requests from `shown`, nil where the caption says it.
    static func requestsNote(of shown: ShownContactCode) -> String? {
        switch shown.kind {
        case .olderRequest:
            return nil
        case .keyExchangeRequest:
            return shown.recorded
                ? "Private requests that come from it are shown first in Requests. Nothing is paid without a "
                    + "tap on Accept."
                : "This device could not note this code, so requests from it will arrive as ordinary ones "
                    + "here. The code works all the same."
        }
    }

    // MARK: Whoever scans it

    /// Asked before a request through a key exchange is sent to `owner`.
    static func question(about owner: ScannedCodeOwner) -> String {
        "\(ContactRequestRoute.privateAndPaidNote) \(owner.username) (identity "
            + "\(shortIdentityId(owner.identityId))) has to accept it."
    }

    /// The wallet refused a send from a code because its username names another
    /// identity by now than the one the user was asked about.
    static let nameMoved = "Nothing was sent. The username of this code belongs to somebody else now. Scan the "
        + "code again to see whom a request would go to."

    static let sentWithProof = "Sent, with the proof that it came from their code. They have to accept it."
    static let sentWithoutProof = "Sent. They will see it as an ordinary request."

    /// What is said once `submission`, sent from a code on `route`, went out.
    /// `hasProof` is the wallet's word on the request it returned, nil where that
    /// could not be read: the request is sent all the same. `missing` is why an older
    /// one carries no shielded address. Nil where the sheet only closes, as after a
    /// public request with nothing to tell.
    static func closingNotice(
        after submission: ContactRequestActivity.Submission, on route: ContactRequestRoute, hasProof: Bool?,
        without missing: MissingShieldedAddress? = nil
    ) -> ContactRequestClosingNotice? {
        let noAddress = missing?.textForUser
        switch (hasProof, route) {
        case (false, _):
            return ContactRequestClosingNotice(
                title: "Contact request", message: [sentWithoutProof, noAddress].compactMap { $0 }.joined(separator: " "))
        case (_, .classical):
            return noAddress.map { ContactRequestClosingNotice(title: "Contact request", message: "Sent. \($0)") }
        case (true, _): return ContactRequestClosingNotice(title: "Contact request", message: sentWithProof)
        case (nil, _): return .sent(submission)
        }
    }
}

extension ShownContactCode {
    /// Copies the whole text of the code, which holds a key: to this device only, and
    /// until the code expires. Returns what to tell the user. One that has expired is
    /// not copied: nothing would be left to paste.
    func copy(to pasteboard: UIPasteboard, at now: Date = Date()) -> String {
        guard now < validUntil else {
            return "This code has expired. Close this page and open it again for a new one."
        }
        pasteboard.setSecret(code, until: validUntil)
        return "Copied. It can be pasted on this device until \(AppDate.formatted(validUntil))."
    }
}

/// Whom a scanned contact code names: the username in it, and the identity it
/// belonged to when it was looked up.
struct ScannedCodeOwner: Equatable {
    let username: String
    let identityId: Data
}

/// `rows`, incoming requests, as they are listed: those of `fromCode`, the senders
/// whose request came from the identity's code, first, and each group newest first.
func incomingRequestsInOrder(
    _ rows: [PersistentDashpayContactRequest], fromCode: Set<Data>
) -> [PersistentDashpayContactRequest] {
    func isFirst(_ row: PersistentDashpayContactRequest) -> Bool { fromCode.contains(row.contactIdentityId) }
    return rows.sorted {
        isFirst($0) == isFirst($1) ? $0.createdAtMillis > $1.createdAtMillis : isFirst($0)
    }
}

/// The senders whose pending request came from a contact code of the identity, as
/// the wallet last said. It says so of what it tracks at that moment, so it is asked
/// again after every read of the requests and whenever they are shown, and nothing
/// is stored.
@MainActor
final class RequestsFromCode: ObservableObject {
    @Published private(set) var senders: Set<Data> = []

    private var isAsking = false
    private var next: (@MainActor () async throws -> [Data])?

    /// Asks the wallet by `question`. It may wait for the shielded store, which a
    /// scan can hold, so one question runs at a time, and one that is asked
    /// meanwhile is asked once that ended. Where the wallet cannot say, no request
    /// is marked: each is an ordinary one then.
    func ask(_ question: @escaping @MainActor () async throws -> [Data]) async {
        next = question
        guard !isAsking else { return }
        isAsking = true
        defer { isAsking = false }
        while let question = next {
            next = nil
            let told = Set((try? await question()) ?? [])
            if told != senders { senders = told }
        }
    }
}
