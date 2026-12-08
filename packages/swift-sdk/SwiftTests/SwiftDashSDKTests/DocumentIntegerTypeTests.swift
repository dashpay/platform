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

    func testShouldGiveEachTypeItsRange() {
        let ranges: [DocumentIntegerType: (Int64, UInt64)] = [
            .u8: (0, 255),
            .u16: (0, 65_535),
            .u32: (0, 4_294_967_295),
            .u64: (0, 18_446_744_073_709_551_615),
            .i8: (-128, 127),
            .i16: (-32_768, 32_767),
            .i32: (-2_147_483_648, 2_147_483_647),
            .i64: (-9_223_372_036_854_775_808, 9_223_372_036_854_775_807)
        ]

        for type in DocumentIntegerType.allCases {
            let range = ranges[type]
            XCTAssertEqual(type.minimum, range?.0, type.name)
            XCTAssertEqual(type.maximum, range?.1, type.name)
        }
    }

    func testShouldContainOnlyValuesInsideTheTypesRange() {
        XCTAssertTrue(DocumentIntegerType.u8.contains(0))
        XCTAssertTrue(DocumentIntegerType.u8.contains(255))
        XCTAssertFalse(DocumentIntegerType.u8.contains(256))
        XCTAssertFalse(DocumentIntegerType.u8.contains(-1))

        XCTAssertTrue(DocumentIntegerType.i8.contains(-128))
        XCTAssertTrue(DocumentIntegerType.i8.contains(127))
        XCTAssertFalse(DocumentIntegerType.i8.contains(-129))
        XCTAssertFalse(DocumentIntegerType.i8.contains(128))

        // u64 holds the whole UInt64 range and nothing negative
        XCTAssertTrue(DocumentIntegerType.u64.contains(UInt64.max))
        XCTAssertTrue(DocumentIntegerType.u64.contains(Int.max))
        XCTAssertFalse(DocumentIntegerType.u64.contains(Int64.min))

        XCTAssertTrue(DocumentIntegerType.i64.contains(Int64.min))
        XCTAssertTrue(DocumentIntegerType.i64.contains(Int64.max))
        XCTAssertFalse(DocumentIntegerType.i64.contains(UInt64(Int64.max) + 1))
    }

    func testShouldNarrowTheTypesRangeByTheDeclaredBounds() {
        XCTAssertTrue(DocumentIntegerType.u8.bounds(minimum: nil, maximum: nil) == ("0", "255"))
        XCTAssertTrue(DocumentIntegerType.u8.bounds(minimum: 1, maximum: 100) == ("1", "100"))
        XCTAssertTrue(DocumentIntegerType.u8.bounds(minimum: nil, maximum: 100) == ("0", "100"))
        XCTAssertTrue(DocumentIntegerType.i16.bounds(minimum: -5, maximum: nil) == ("-5", "32767"))
        XCTAssertTrue(DocumentIntegerType.i8.bounds(minimum: nil, maximum: -1) == ("-128", "-1"))
        XCTAssertTrue(
            DocumentIntegerType.u64.bounds(minimum: nil, maximum: nil) == ("0", "18446744073709551615"))
        // A declared bound outside the type gives way to the type's own
        XCTAssertTrue(DocumentIntegerType.u8.bounds(minimum: -10, maximum: 1_000) == ("0", "255"))
    }
}
