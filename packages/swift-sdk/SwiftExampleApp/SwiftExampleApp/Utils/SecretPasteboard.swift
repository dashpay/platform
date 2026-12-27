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
    /// How long a copied secret can be pasted.
    static let secretLifetime: TimeInterval = 60

    /// Copy `secret` to this device only, for `secretLifetime` seconds.
    func setSecret(_ secret: String) {
        setItems(
            [[UTType.utf8PlainText.identifier: secret]],
            options: Self.secretOptions(copiedAt: Date())
        )
    }

    static func secretOptions(copiedAt now: Date) -> [OptionsKey: Any] {
        [
            .localOnly: true,
            .expirationDate: now.addingTimeInterval(secretLifetime),
        ]
    }
}
