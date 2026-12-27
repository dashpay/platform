import Foundation
import UIKit
import UniformTypeIdentifiers

/// Copying a private key, a recovery phrase or a link that carries one.
///
/// A plain `UIPasteboard.general.string = …` stays until something else is
/// copied and is offered on the person's other devices by Universal
/// Clipboard. Text on screen that shows a secret must not be selectable
/// either: the Copy action of `.textSelection(.enabled)` has no such limits.
extension UIPasteboard {
    /// How long a copied secret can be pasted, unless it ends by itself.
    static let secretLifetime: TimeInterval = 60

    /// Copy `secret` to this device only, for `secretLifetime` seconds, or until
    /// `expiry` for one that is worth nothing after that and is meant to be passed
    /// on.
    func setSecret(_ secret: String, until expiry: Date? = nil) {
        setItems(
            [[UTType.utf8PlainText.identifier: secret]],
            options: expiry.map(Self.secretOptions(until:)) ?? Self.secretOptions(copiedAt: Date())
        )
    }

    static func secretOptions(copiedAt now: Date) -> [OptionsKey: Any] {
        secretOptions(until: now.addingTimeInterval(secretLifetime))
    }

    static func secretOptions(until expiry: Date) -> [OptionsKey: Any] {
        [
            .localOnly: true,
            .expirationDate: expiry,
        ]
    }
}
