package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.contracts.ContractCall
import org.dashfoundation.dashsdk.contracts.ContractCallResult
import org.dashfoundation.dashsdk.contracts.SmartContractAction
import org.dashfoundation.dashsdk.contracts.SmartContractActionOutcome
import org.dashfoundation.dashsdk.contracts.SmartContractJson
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.SmartContractsNative

// Acting on contracts with code (protocol version 17): `platform_wallet_smart_contract_call`
// and `platform_wallet_smart_contract_act`. rs-sdk, the wallet and Platform decide everything;
// these wrappers marshal the arguments in and the JSON out. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWalletSmartContracts.swift`.

/**
 * Call a method of the contract [contractId] (32 bytes), signed and paid for by [identityId], an
 * identity this wallet holds, and return what the call left, as its proof shows it.
 *
 * Rust signs with the weakest authentication key that may sign the call and that [signerHandle]
 * holds: a HIGH one for a call that hands the contract nothing, a CRITICAL one for any other. One
 * bound to the contract signs only a call that hands over no token. A call the network confirmed is
 * returned even if the caller was cancelled while the native call ran
 * ([opReturningCompletedResult]).
 *
 * @param signerHandle a native `SignerHandle` (the wallet manager's identity signer); the
 *   caller keeps it alive through the call.
 * @throws IllegalArgumentException for an id that is not 32 bytes.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError when this wallet holds no such signing
 *   identity, or Platform refuses the call, with its consensus code. A call that failed in the
 *   contract (41605) is one of them, and is charged for.
 */
suspend fun ManagedPlatformWallet.callSmartContract(
    identityId: ByteArray,
    contractId: ByteArray,
    call: ContractCall,
    signerHandle: Long,
): ContractCallResult = writeSmartContract(
    identityId, contractId, SmartContractJson.encode(call), signerHandle, SmartContractsNative::call,
)

/**
 * Do [action] on the contract [contractId] (32 bytes), signed and paid for by [identityId], an
 * identity this wallet holds, and return what it left, as its proof shows it. Rust signs with a
 * CRITICAL authentication key. Everything else is as for [callSmartContract].
 */
suspend fun ManagedPlatformWallet.actOnSmartContract(
    identityId: ByteArray,
    contractId: ByteArray,
    action: SmartContractAction,
    signerHandle: Long,
): SmartContractActionOutcome = writeSmartContract(
    identityId, contractId, SmartContractJson.encode(action), signerHandle, SmartContractsNative::act,
)

private suspend inline fun <reified T> ManagedPlatformWallet.writeSmartContract(
    identityId: ByteArray,
    contractId: ByteArray,
    json: String,
    signerHandle: Long,
    crossinline write: (Long, ByteArray, ByteArray, String, Long) -> String?,
): T {
    require(identityId.size == 32) { "identityId must be exactly 32 bytes, got ${identityId.size}" }
    require(contractId.size == 32) { "contractId must be exactly 32 bytes, got ${contractId.size}" }
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        val result = mapNativeErrors { write(walletHandle, identityId, contractId, json, signerHandle) }
        readingPaidOutput("the smart contract result") {
            SmartContractJson.decode<T>(checkNotNull(result) { "no JSON" })
        }
    }
}
