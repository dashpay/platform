package org.dashfoundation.dashsdk.queries

import org.junit.Assert.assertEquals
import org.junit.Test

/** [ProtocolVersionInfo] read from the JSON `dash_sdk_get_protocol_version_info` writes. */
class ProtocolVersionInfoTest {

    @Test
    fun `should read the version observation Rust writes`() {
        val info = ProtocolVersionInfo.fromJson(
            """{"verifiedVersion":11,"effectiveVersion":11,"maximumSupportedVersion":12,"newerProtocolAvailable":false}""",
        )

        assertEquals(ProtocolVersionInfo(11, 11, 12, false), info)
    }

    @Test
    fun `should read no verified version before any proved response`() {
        val info = ProtocolVersionInfo.fromJson(
            """{"verifiedVersion":null,"effectiveVersion":12,"maximumSupportedVersion":12,"newerProtocolAvailable":true}""",
        )

        assertEquals(ProtocolVersionInfo(null, 12, 12, true), info)
    }
}
