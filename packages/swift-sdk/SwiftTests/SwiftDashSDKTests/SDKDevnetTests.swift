import XCTest

@testable import SwiftDashSDK

/// Opening a devnet from explicit values: its quorum service URL by name, and
/// the `quorumURL` an SDK is built with. Nothing here uses the network.
final class SDKDevnetTests: XCTestCase {

    func testShouldReturnTheQuorumURLOfANamedDevnet() throws {
        XCTAssertEqual(
            try SDK.devnetQuorumBaseURL(name: "palmatum"),
            "https://quorums.palmatum.networks.dash.org")
    }

    /// Rust owns the name rules. This pins that its refusal reaches the
    /// caller as `.invalidParameter`.
    func testShouldRefuseANameThatIsNotADevnets() {
        for name in ["", "mainnet", "a/b"] {
            XCTAssertThrowsError(try SDK.devnetQuorumBaseURL(name: name), "\"\(name)\"") { error in
                guard case SDKError.invalidParameter = error else {
                    return XCTFail("\"\(name)\" was refused with \(error)")
                }
            }
        }
    }

    /// Rust reads a C string up to its first NUL, so it would take the part
    /// before it for the whole value.
    func testShouldRefuseANameOrQuorumURLWithANulCharacter() {
        let attempts: [() throws -> Void] = [
            { _ = try SDK.devnetQuorumBaseURL(name: "mezcal\u{0}other") },
            { _ = try SDK(network: .regtest, quorumURL: "http://127.0.0.1:1\u{0}/other") },
        ]
        for attempt in attempts {
            XCTAssertThrowsError(try attempt()) { error in
                guard case SDKError.invalidParameter = error else {
                    return XCTFail("refused with \(error)")
                }
            }
        }
    }

    func testShouldUseTheExplicitQuorumURLInsteadOfTheUserDefaultsKey() {
        withQuorumURLInDefaults("http://127.0.0.1:1/defaults") {
            assertQuorumURLReachingRust(
                explicit: "http://127.0.0.1:1/explicit", is: "http://127.0.0.1:1/explicit")
        }
    }

    func testShouldUseTheUserDefaultsKeyWithoutAnExplicitQuorumURL() {
        withQuorumURLInDefaults("http://127.0.0.1:1/defaults") {
            assertQuorumURLReachingRust(explicit: nil, is: "http://127.0.0.1:1/defaults")
        }
    }

    /// Rust refuses a plaintext quorum URL for mainnet before it resolves or
    /// contacts anything, and names the URL in the error, which shows the one
    /// the initializer passed on. Mainnet takes an override only under
    /// `useDockerSetup`, which `withQuorumURLInDefaults` turns on.
    private func assertQuorumURLReachingRust(
        explicit quorumURL: String?,
        is expected: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertThrowsError(
            try SDK(network: .mainnet, contextProvider: .trusted, quorumURL: quorumURL),
            file: file, line: line
        ) { error in
            guard case SDKError.internalError(let message) = error else {
                return XCTFail("unexpected error \(error)", file: file, line: line)
            }
            XCTAssertTrue(message.contains("'\(expected)'"), message, file: file, line: line)
        }
    }

    /// Run `body` with the local setup on and `quorumURL` under the
    /// UserDefaults key. The values go in the argument domain, which is
    /// searched first and lives only in this process, so nothing is written to
    /// disk even if the test crashes.
    private func withQuorumURLInDefaults(_ quorumURL: String, _ body: () -> Void) {
        let defaults = UserDefaults.standard
        let domain = UserDefaults.argumentDomain
        let saved = defaults.volatileDomain(forName: domain)
        let overrides: [String: Any] = [
            "useDockerSetup": true,
            "platformDAPIAddresses": "http://127.0.0.1:1",
            "platformQuorumURL": quorumURL,
        ]
        defaults.removeVolatileDomain(forName: domain)
        defaults.setVolatileDomain(saved.merging(overrides) { $1 }, forName: domain)
        defer {
            defaults.removeVolatileDomain(forName: domain)
            defaults.setVolatileDomain(saved, forName: domain)
        }
        body()
    }
}
