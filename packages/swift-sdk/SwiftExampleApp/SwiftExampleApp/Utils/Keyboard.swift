import SwiftUI
import UIKit

@MainActor
enum Keyboard {
    /// Close the keyboard, whichever field has it.
    ///
    /// A payment form calls this on submit. The keyboard covers the tab bar,
    /// a number pad has no key that closes it, and a form that holds because
    /// the payment's outcome is unknown sends the person to another tab to
    /// check.
    static func close() {
        UIApplication.shared.sendAction(
            #selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil
        )
    }

    /// Make every scrolling container around `field` close the keyboard when
    /// it is dragged. A second call for the same container changes nothing.
    ///
    /// This listens to the drag and leaves `keyboardDismissMode` alone,
    /// because a SwiftUI `Form` sets that back.
    static func closeOnDrag(around field: UIView) {
        for scrollView in scrollViews(around: field) {
            scrollView.panGestureRecognizer.addTarget(
                DragObserver.shared, action: #selector(DragObserver.dragged(_:))
            )
        }
    }

    /// The containers `field` scrolls in, without `field` itself: scrolling
    /// the text of an editor keeps its keyboard.
    static func scrollViews(around field: UIView) -> [UIScrollView] {
        sequence(first: field, next: \.superview).dropFirst().compactMap { $0 as? UIScrollView }
    }

    @MainActor
    private final class DragObserver: NSObject {
        static let shared = DragObserver()

        @objc func dragged(_ gesture: UIPanGestureRecognizer) {
            if gesture.state == .began { Keyboard.close() }
        }
    }
}

extension View {
    /// Dragging any screen closes the keyboard, in every tab and every sheet.
    /// Applied once, at the root of the app.
    ///
    /// `.scrollDismissesKeyboard(_:)` at the root does not do this: sheets do
    /// not inherit it, so each of them would need its own. A field posts its
    /// notification wherever it is shown.
    func dragClosesKeyboard() -> some View {
        self
            .onReceive(
                NotificationCenter.default.publisher(for: UITextField.textDidBeginEditingNotification)
            ) { closeOnDrag($0) }
            .onReceive(
                NotificationCenter.default.publisher(for: UITextView.textDidBeginEditingNotification)
            ) { closeOnDrag($0) }
    }

    private func closeOnDrag(_ notification: Notification) {
        guard let field = notification.object as? UIView else { return }
        Keyboard.closeOnDrag(around: field)
    }
}
