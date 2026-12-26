package org.dashfoundation.dashsdk.ffi

import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * Rust looks the store's methods up by name and JNI descriptor
 * (`rs-unified-sdk-jni/src/pending_operation_store.rs`, whose own test pins
 * the same strings). A signature that drifts would only fail on a device.
 */
class NativePendingOperationStoreBridgeTest {

    private val bytes = ByteArray::class.java
    private val bytesArray = Array<ByteArray>::class.java
    private val boolean = Boolean::class.javaPrimitiveType
    private val long = Long::class.javaPrimitiveType
    private val int = Int::class.javaPrimitiveType

    @Test
    fun shouldDeclareInsertWithTheDescriptorRustCalls() {
        // ([B[BLjava/lang/String;ZJZJ[[B[B[B)I
        val method = NativePendingOperationStoreBridge::class.java.getMethod(
            "onInsert", bytes, bytes, String::class.java, boolean, long, boolean, long, bytesArray, bytes, bytes,
        )
        assertEquals(int, method.returnType)
    }

    @Test
    fun shouldDeclarePutWithTheDescriptorRustCalls() {
        // ([B[BLjava/lang/String;ZJZJ[[B[B)I
        val method = NativePendingOperationStoreBridge::class.java.getMethod(
            "onPut", bytes, bytes, String::class.java, boolean, long, boolean, long, bytesArray, bytes,
        )
        assertEquals(int, method.returnType)
    }

    @Test
    fun shouldDeclareTheCallsByIdAndByWalletWithTheDescriptorsRustCalls() {
        val bridge = NativePendingOperationStoreBridge::class.java
        // ([B)I
        assertEquals(int, bridge.getMethod("onDelete", bytes).returnType)
        // ([B)[B
        assertEquals(bytes, bridge.getMethod("onGet", bytes).returnType)
        // ([BZ)[[B
        assertEquals(bytesArray, bridge.getMethod("onList", bytes, boolean).returnType)
        // ([B)J
        assertEquals(long, bridge.getMethod("onPurgeWallet", bytes).returnType)
    }

    @Test
    fun shouldAnswerWithTheCodesOfTheNativeStore() {
        // PENDING_OPERATION_STORE_* in rs-platform-wallet-ffi.
        assertEquals(0, NativePendingOperationStoreBridge.OK)
        assertEquals(1, NativePendingOperationStoreBridge.NOT_FOUND)
        assertEquals(2, NativePendingOperationStoreBridge.INTENT_HELD)
        assertEquals(3, NativePendingOperationStoreBridge.GATE_HELD)
        assertEquals(20, NativePendingOperationStoreBridge.OUT_HOLDER_LENGTH)
    }
}
