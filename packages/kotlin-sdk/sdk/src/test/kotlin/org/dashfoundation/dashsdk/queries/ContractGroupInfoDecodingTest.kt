package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Decodes the JSON `dash_sdk_contract_group_get_info` writes (rs-sdk-ffi
 * `group/queries/contract_group_info.rs`, whose tests pin the same shapes) into
 * [ContractGroupInfo].
 */
class ContractGroupInfoDecodingTest {

    private val owner = "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF"
    private val admin = "8qbHmmKGkqNnvt5uWEHGuQWCq1MXYMmTZXzdGBKzjSxS"
    private val admin2 = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"

    @Test
    fun shouldDecodeAGroupWithAdminsANameAndADescription() {
        val info = ContractGroupInfo.decode(
            """{"ownerId":"$owner","adminIds":["$admin","$admin2"],""" +
                """"name":"Games","description":"Contracts of the games studio"}""",
        )
        assertEquals(
            ContractGroupInfo(owner, listOf(admin, admin2), "Games", "Contracts of the games studio"),
            info,
        )
    }

    @Test
    fun shouldDecodeASingleOwnerGroupWithoutNameOrDescription() {
        val info = ContractGroupInfo.decode("""{"ownerId":"$owner","adminIds":[]}""")!!
        assertEquals(owner, info.ownerId)
        assertTrue(info.adminIds.isEmpty())
        assertNull(info.name)
        assertNull(info.description)
    }

    @Test
    fun shouldIgnoreFieldsANewerFfiAdds() {
        val info = ContractGroupInfo.decode(
            """{"ownerId":"$owner","adminIds":["$admin"],"memberCount":3}""",
        )
        assertEquals(ContractGroupInfo(owner, listOf(admin)), info)
    }

    @Test
    fun shouldReturnNullForAProvedAbsence() {
        assertNull(ContractGroupInfo.decode(null))
    }

    @Test
    fun shouldRefuseMalformedJsonInsteadOfReturningAnEmptyGroup() {
        for (answer in listOf(
            "",
            "not json",
            """{"adminIds":[]}""",
            """{"ownerId":"$owner"}""",
            """{"ownerId":"$owner","adminIds":"$admin"}""",
            """{"ownerId":null,"adminIds":[]}""",
        )) {
            assertThrows(answer, DashSdkError.SerializationError::class.java) {
                ContractGroupInfo.decode(answer)
            }
        }
    }
}
