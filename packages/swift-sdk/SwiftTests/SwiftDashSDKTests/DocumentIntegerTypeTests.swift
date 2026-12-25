import XCTest

@testable import SwiftDashSDK

/// From protocol version 16 a document schema names the integer type a
/// property is stored as (`"type": "u8"` and so on). Contracts kept from
/// before still write `"type": "integer"`, so clients read both.
final class DocumentIntegerTypeTests: XCTestCase {

    func testShouldReadEachOfTheEightNames() {
        let names = ["u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64"]

        XCTAssertEqual(names.compactMap { DocumentIntegerType(schemaType: $0)?.name }, names)
        XCTAssertEqual(DocumentIntegerType.allCases.map(\.name), names)
    }

    func testShouldNotNameATypeForIntegerOrOtherSchemaTypes() {
        for type in ["integer", "number", "string", "boolean", "array", "object", "U8", "u128", ""] {
            XCTAssertNil(DocumentIntegerType(schemaType: type), type)
        }
        XCTAssertNil(DocumentIntegerType(schemaType: nil))
    }

    func testShouldTreatTheEightNamesAndIntegerAsIntegers() {
        XCTAssertTrue(DocumentIntegerType.isInteger(schemaType: "integer"))
        for type in DocumentIntegerType.allCases {
            XCTAssertTrue(DocumentIntegerType.isInteger(schemaType: type.name), type.name)
        }
        for type in ["number", "string", "boolean", "array", "object"] {
            XCTAssertFalse(DocumentIntegerType.isInteger(schemaType: type), type)
        }
        XCTAssertFalse(DocumentIntegerType.isInteger(schemaType: nil))
    }
}
