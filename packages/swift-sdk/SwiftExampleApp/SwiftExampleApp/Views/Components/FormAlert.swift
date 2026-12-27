import SwiftUI

/// What a form tells the person in its alert: a refusal, which leaves the form
/// open, or an outcome, which closes it on OK.
struct FormAlert: Identifiable {
    let id = UUID()
    let title: String
    let message: String
    var closesForm = false
}

extension View {
    /// Shows `alert` and runs `close` once an alert that closes the form is
    /// dismissed.
    ///
    /// A form has one such state and one such modifier for everything it can
    /// say: of two `.alert(item:)` on the same view only the last one presents,
    /// so a second one makes the first show nothing (`scripts/test_form_alert_use.py`).
    func formAlert(_ alert: Binding<FormAlert?>, close: @escaping () -> Void = {}) -> some View {
        self.alert(item: alert) { shown in
            Alert(
                title: Text(shown.title),
                message: Text(shown.message),
                dismissButton: .default(Text("OK")) {
                    if shown.closesForm { close() }
                }
            )
        }
    }
}
