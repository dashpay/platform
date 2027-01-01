import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

final class EvonodeStatusRowsTests: XCTestCase {
    private func status(reported: Bool) -> EvonodeStatus {
        EvonodeStatus(
            version: .init(
                software: reported ? .init(dapi: "5.2.0", drive: "5.2.0", tenderdash: nil) : nil,
                protocol: reported
                    ? .init(tenderdash: nil, drive: .init(latest: 16, current: 15, nextEpoch: 16)) : nil),
            node: .init(id: "ab", proTxHash: nil),
            chain: .init(
                catchingUp: false, latestBlockHash: "", latestAppHash: "", earliestBlockHash: "",
                earliestAppHash: "", latestBlockHeight: 120, earliestBlockHeight: 1, maxPeerBlockHeight: 121,
                coreChainLockedHeight: reported ? 900 : nil),
            network: .init(chainId: "dash-testnet-51", peersCount: 7, listening: true),
            stateSync: .init(
                totalSyncedTime: 0, remainingTime: 0, totalSnapshots: 0, chunkProcessAvgTime: 0,
                snapshotHeight: 0, snapshotChunksCount: 0, backfilledBlocks: 0, backfillBlocksTotal: 0),
            time: .init(local: 1, block: nil, genesis: nil, epoch: nil))
    }

    private func value(_ id: String, _ status: EvonodeStatus) -> String? {
        EvonodeStatusRows.rows(status).first { $0.id == id }?.value
    }

    func testShouldShowWhatTheNodeReported() {
        let status = status(reported: true)
        XCTAssertEqual(value("drive", status), "5.2.0")
        XCTAssertEqual(value("protocolVersion", status), "15 (next epoch 16, supports 16)")
        XCTAssertEqual(value("platformHeight", status), "120")
        XCTAssertEqual(value("coreHeight", status), "900")
    }

    func testShouldSayWhatTheNodeLeftOutInsteadOfZero() {
        let status = status(reported: false)
        for id in ["dapi", "drive", "tenderdash", "protocolVersion", "coreHeight", "epoch", "blockTime"] {
            XCTAssertEqual(value(id, status), EvonodeStatusRows.notReported, id)
        }
    }
}
