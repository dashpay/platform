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

    func testShouldTakeTheFocusFromTheFieldThatHasIt() throws {
        let scene = try XCTUnwrap(
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        )
        let window = UIWindow(windowScene: scene)
        let field = UITextField()
        window.addSubview(field)
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        XCTAssertTrue(field.becomeFirstResponder())

        Keyboard.close()

        XCTAssertFalse(field.isFirstResponder)
    }
}
