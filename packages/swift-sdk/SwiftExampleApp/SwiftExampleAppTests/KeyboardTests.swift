import UIKit
import XCTest
@testable import SwiftExampleApp

@MainActor
final class KeyboardTests: XCTestCase {
    func testShouldFindEveryContainerTheFieldScrollsIn() {
        let outer = UIScrollView()
        let inner = UIScrollView()
        let row = UIView()
        let field = UITextField()
        outer.addSubview(inner)
        inner.addSubview(row)
        row.addSubview(field)

        XCTAssertEqual(Keyboard.scrollViews(around: field), [inner, outer])
    }

    func testShouldNotCountTheEditedTextAsAContainer() {
        let form = UIScrollView()
        let editor = UITextView()
        form.addSubview(editor)

        XCTAssertEqual(Keyboard.scrollViews(around: editor), [form])
    }

    func testShouldTakeTheFocusFromTheFieldThatHasIt() async throws {
        let window = UIWindow(windowScene: try await HostAppScene.connected())
        let field = UITextField()
        window.addSubview(field)
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        XCTAssertTrue(field.becomeFirstResponder())

        Keyboard.close()

        XCTAssertFalse(field.isFirstResponder)
    }
}
