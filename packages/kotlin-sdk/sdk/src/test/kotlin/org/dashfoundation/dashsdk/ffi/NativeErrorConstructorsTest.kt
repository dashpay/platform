package org.dashfoundation.dashsdk.ffi

import java.io.File
import java.lang.invoke.MethodType
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * A native error reaches Kotlin through a constructor of [DashSDKException] that
 * Rust names by its descriptor. One that does not exist fails neither build:
 * the error then arrives without its code and its payment class.
 */
class NativeErrorConstructorsTest {

    /** The sources of both sides, as they are in this commit. */
    @Test
    fun `should have every constructor the JNI library calls`() {
        val called = Regex("\"(\\(ILjava/lang/String;[^\"]*\\)V)\"").findAll(supportSource())
            .map { it.groupValues[1] }.toSet()
        assertEquals("$called", 3, called.size)

        val declared = DashSDKException::class.java.constructors.map {
            MethodType.methodType(Void.TYPE, it.parameterTypes).toMethodDescriptorString()
        }
        for (descriptor in called) assertTrue("no constructor $descriptor in $declared", descriptor in declared)
    }

    /** A library built from another version hands over nothing at load, and the SDK does not start with it. */
    @Test
    fun `should refuse a library that cannot build the exception`() {
        val prepared = Any()
        assertSame(prepared, NativeLoader.requirePrepared(prepared, "the handback failure"))
        val refusal = assertThrows(IllegalStateException::class.java) {
            NativeLoader.requirePrepared(null, "the handback failure")
        }
        assertTrue(refusal.message, refusal.message!!.contains("may not be from the same version"))
    }

    private fun supportSource(): String = generateSequence(File("").absoluteFile) { it.parentFile }
        .map { File(it, "packages/rs-unified-sdk-jni/src/support.rs") }
        .first { it.isFile }
        .readText()
}
