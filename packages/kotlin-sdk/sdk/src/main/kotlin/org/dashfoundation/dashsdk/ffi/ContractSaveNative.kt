package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for storing a fetched data contract: mirrors
 * `rs-unified-sdk-jni/src/contract_save.rs`.
 *
 * Internal: the public API is `Sdk.saveDataContract` and `storeDataContract`
 * (`org.dashfoundation.dashsdk.persistence`).
 */
internal object ContractSaveNative {

    /**
     * How to store the contract [contractJson], fetched for the 32-byte [contractId], as the
     * JSON `platform_wallet_plan_contract_save` writes. [storedVersion] (0 when the row records
     * none) and [storedOnThisNetwork] describe the stored row when [hasStored].
     */
    external fun planContractSave(
        contractJson: String,
        contractId: ByteArray,
        hasStored: Boolean,
        storedVersion: Long,
        storedOnThisNetwork: Boolean,
        minimumVersion: Long,
    ): String
}
