package org.dashfoundation.dashsdk.feeshares

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.ContractFeeSharesNative
import org.dashfoundation.dashsdk.ffi.ContractModerationNative
import org.dashfoundation.dashsdk.wallet.op

/**
 * Contract fee share reads (protocol version 16): what one identity holds of a contract's fee
 * shares, who holds them, which of them are offered for sale, and one seller's offer. Kotlin
 * counterpart of the Swift SDK's `SDK+ContractFeeShares.swift`; reach it through
 * `Sdk.contractFeeShares`. The names follow the JavaScript SDK's
 * `sdk.contracts.feeShareHolding`, `feeShareHolders`, `feeShareOffers` and `feeShareOffer`.
 *
 * Thin wrapper over [ContractFeeSharesNative], one native call per method. rs-sdk decides
 * everything: the page caps, the cursor of the next page, which offer is a seller's own. A
 * page's cursor is passed back as it came, and no page is sorted here. Every call runs under
 * the SDK's query gate, so closing the SDK waits for it. Ids are base58 strings.
 *
 * Below protocol version 16 no request is sent: the SDK's protocol gate refuses it first, and
 * every method throws.
 *
 * The wallet's side (the claim of a holding and the four writes) is the
 * `ManagedPlatformWallet` extension functions of `org.dashfoundation.dashsdk.wallet`
 * (`claimContractFees`, `transferFeeShares`, `offerFeeShares`, `withdrawFeeShareOffer`,
 * `purchaseFeeShares`), as in the Swift SDK.
 */
class ContractFeeShares internal constructor(private val sdk: Sdk) {

    /**
     * What [identityId] holds of the fee shares of [contractId], with the credits in the
     * contract's owner fee pot and what the holders were paid out of it. The identity need
     * not exist: one that does not holds none.
     *
     * @return the state, or null when the FFI returns no data. A contract the network does
     *   not hold is an error on the node.
     */
    suspend fun holding(contractId: String, identityId: String): ContractFeeShareHoldingState? =
        sdk.queryGate.op {
            mapNativeErrors { ContractFeeSharesNative.getHolding(sdk.handle, contractId, identityId) }
                ?.let(ContractFeeSharesJson::holdingState)
        }

    /**
     * One page of the holders of the fee shares of [contractId], in identity id order. A
     * contract that declares no fee shares has an empty page.
     *
     * @param startAfter the previous page's [ContractFeeShareHoldersPage.nextStartAfter];
     *   null for the first page.
     * @param limit the most holders to return, passed as it is (0 included, which the node
     *   judges); null for the page cap of the network queried.
     */
    suspend fun holders(
        contractId: String,
        startAfter: String? = null,
        limit: UInt? = null,
    ): ContractFeeShareHoldersPage? = sdk.queryGate.op {
        mapNativeErrors {
            ContractFeeSharesNative.getHolders(sdk.handle, contractId, startAfter, limit.toNativeLimit())
        }?.let(ContractFeeSharesJson::holdersPage)
    }

    /**
     * One page of the open offers of the fee shares of [contractId] for sale, in seller id
     * order: the only order the offers are stored in. The page is not sorted by price, so the
     * cheapest offer is found by reading every page.
     *
     * @param startAfter the previous page's [ContractFeeShareOffersPage.nextStartAfter]; null
     *   for the first page.
     * @param limit the most offers to return, passed as it is (0 included, which the node
     *   judges); null for the page cap of the network queried.
     */
    suspend fun offers(
        contractId: String,
        startAfter: String? = null,
        limit: UInt? = null,
    ): ContractFeeShareOffersPage? = sdk.queryGate.op {
        mapNativeErrors {
            ContractFeeSharesNative.getOffers(sdk.handle, contractId, startAfter, limit.toNativeLimit())
        }?.let(ContractFeeSharesJson::offersPage)
    }

    /**
     * The offer [sellerId] has open of the fee shares of [contractId], proved either way; null
     * when it has none.
     *
     * The offer is what the network held when it answered. Whoever buys from it names the
     * price it agrees to itself (`ManagedPlatformWallet.purchaseFeeShares`): nothing agrees
     * to a price in its name.
     */
    suspend fun offer(contractId: String, sellerId: String): ContractFeeShareOpenOffer? =
        sdk.queryGate.op {
            mapNativeErrors { ContractFeeSharesNative.getOffer(sdk.handle, contractId, sellerId) }
                ?.let(ContractFeeSharesJson::openOffer)
        }
}

/** The native `limit`: [ContractModerationNative.NO_LIMIT] for none, the value otherwise. */
private fun UInt?.toNativeLimit(): Long = this?.toLong() ?: ContractModerationNative.NO_LIMIT
