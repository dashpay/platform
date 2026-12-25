import XCTest
@testable import SwiftDashSDK

class PlatformWalletTypesTests: XCTestCase {
    // MARK: - Data Hex Extension Tests

    func testDataFromHexString() {
        let hexString = "48656c6c6f" // "Hello" in hex
        let data = Data(hexString: hexString)

        XCTAssertNotNil(data)
        XCTAssertEqual(data?.count, 5)

        if let data = data {
            let string = String(data: data, encoding: .utf8)
            XCTAssertEqual(string, "Hello")
        }
    }

    func testDataFromInvalidHexString() {
        let invalidHex = "xyz"
        let data = Data(hexString: invalidHex)

        XCTAssertNil(data)
    }

    /// An odd number of digits is not bytes: dropping the last one would read
    /// the 33-byte prefix of 66 hex digits and a stray character as an address.
    func testShouldRefuseAnOddLengthHexString() {
        XCTAssertNil(Data(hexString: "123"))
        let p2pqkhHex = "02" + String(repeating: "33", count: 32)
        XCTAssertEqual(Data(hexString: p2pqkhHex)?.count, 33)
        XCTAssertNil(Data(hexString: p2pqkhHex + "4"))
        XCTAssertNil(Data(hexString: p2pqkhHex + " "))
    }

    func testShouldRefuseASignWhitespaceAndNonAsciiDigits() {
        XCTAssertNil(Data(hexString: "+f"))
        XCTAssertNil(Data(hexString: "-0"))
        XCTAssertNil(Data(hexString: " 0a "))
        XCTAssertNil(Data(hexString: "0a\r\n"))
        // Fullwidth digits are hex digits to `Character`, not bytes.
        XCTAssertNil(Data(hexString: "\u{FF10}\u{FF11}"))
    }

    func testShouldReadMixedCaseHexAndAnEmptyString() {
        XCTAssertEqual(Data(hexString: "00aBcDeF"), Data([0x00, 0xab, 0xcd, 0xef]))
        XCTAssertEqual(Data(hexString: ""), Data())
    }
}
