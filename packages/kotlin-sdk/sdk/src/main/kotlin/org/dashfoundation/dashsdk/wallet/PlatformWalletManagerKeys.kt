package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.WalletUtilitiesNative
import org.dashfoundation.dashsdk.identity.KeyType

// Keys a loaded wallet derives with the manager's mnemonic resolver: a
// provider key at an index (Swift `ManagedPlatformWallet.providerKeyAtIndex`)
// and an identity key at its wallet slot (Swift
// `ManagedPlatformWallet.deriveIdentityAuthKeyAtSlot`). On the manager, as
// `coreAddressPrivateKey` is, because the resolver is the manager's and its
// teardown fence must cover the call. Rust derives; nothing is decided here.

/**
 * The provider key families of a wallet: port of Swift
 * `ManagedPlatformWallet.ProviderKeyKind`. [accountTypeTag] is the account
 * type tag Rust takes (`AccountTypeTagFFI`), the one the account rows carry.
 */
enum class ProviderKeyKind(val accountTypeTag: Int) {
    /** BLS masternode operator keys (`ProviderOperatorKeys`, tag 10). */
    OPERATOR_BLS(10),

    /** Ed25519 platform-node keys (`ProviderPlatformKeys`, tag 11). */
    PLATFORM_NODE_EDDSA(11),

    /** secp256k1 masternode voting keys (`ProviderVotingKeys`, tag 8). */
    VOTING_ECDSA(8),

    /** secp256k1 masternode owner keys (`ProviderOwnerKeys`, tag 9). */
    OWNER_ECDSA(9),
}

/**
 * One provider key derived at one index, in the hex forms Rust renders: port
 * of Swift `ManagedPlatformWallet.ProviderDerivedKey`.
 *
 * @property index the key index derived.
 * @property publicKeyHex the raw public key in the modern (IETF)
 *   serialization: 96 hex characters for a BLS operator key, 64 for an
 *   Ed25519 platform-node key, 66 for a secp256k1 key.
 * @property legacyPublicKeyHex the same BLS point in Dash's legacy
 *   serialization; null for every other family.
 * @property nodeIdHex the 20-byte platform node id; null except for
 *   platform-node keys.
 * @property privateKeyHex the 32-byte private scalar, only when asked for.
 * @property address the P2PKH address of a voting or owner key; null otherwise.
 * @property privateKeyWif the WIF of a voting or owner key, only when asked for.
 */
data class ProviderDerivedKey(
    val index: Long,
    val publicKeyHex: String,
    val legacyPublicKeyHex: String?,
    val nodeIdHex: String?,
    val privateKeyHex: String?,
    val address: String?,
    val privateKeyWif: String?,
)

/**
 * An identity key the wallet derived at its slot: port of Swift
 * `ManagedPlatformWallet.DerivedIdentityKey`. [privateKeyData] is the key in
 * the form dpp takes it for [keyType]; [clear] zeroes it once the caller is
 * done.
 */
class DerivedIdentityKey(
    val keyType: KeyType,
    val identityIndex: Int,
    val keyIndex: Int,
    val derivationPath: String,
    val publicKeyData: ByteArray,
    /** The 20-byte hash160 of the public key. */
    val publicKeyHash: ByteArray,
    val privateKeyData: ByteArray,
) {
    /** Zero [privateKeyData]. */
    fun clear() = privateKeyData.fill(0)
}

private fun PlatformWalletManager.loadedWallet(walletId: ByteArray): ManagedPlatformWallet {
    require(walletId.size == 32) { "walletId must be 32 bytes, got ${walletId.size}" }
    return wallet(forWalletId = walletId)
        ?: throw DashSdkError.NotFound("wallet ${walletId.joinToString("") { "%02x".format(it) }} is not loaded")
}

/**
 * The provider key of [kind] at [index] of the loaded wallet [walletId],
 * derived by Rust (`platform_wallet_provider_key_at_index`) with this
 * manager's mnemonic resolver. With [includePrivate] the private forms are
 * returned as well. Port of Swift
 * `ManagedPlatformWallet.providerKeyAtIndex(kind:index:includePrivate:storage:)`.
 *
 * @throws DashSdkError.NotFound when no wallet [walletId] is loaded here
 * @throws DashSdkError when the wallet has no account of that kind or the
 *   derivation fails
 */
suspend fun PlatformWalletManager.providerKeyAtIndex(
    walletId: ByteArray,
    kind: ProviderKeyKind,
    index: Int,
    includePrivate: Boolean = false,
): ProviderDerivedKey {
    require(index >= 0) { "index must be non-negative, got $index" }
    return teardownGate.op {
        val wallet = loadedWallet(walletId)
        val key = mapNativeErrors {
            WalletUtilitiesNative.providerKeyAtIndex(
                wallet.handle,
                mnemonicResolverHandle,
                kind.accountTypeTag,
                index,
                includePrivate,
            )
        }
        ProviderDerivedKey(
            index = key.index.toUInt().toLong(),
            publicKeyHex = key.publicKeyHex.orEmpty(),
            legacyPublicKeyHex = key.legacyPublicKeyHex,
            nodeIdHex = key.nodeIdHex,
            privateKeyHex = key.privateKeyHex,
            address = key.address,
            privateKeyWif = key.privateKeyWif,
        )
    }
}

/**
 * The identity key of [keyType] the loaded wallet [walletId] derives at
 * ([identityIndex], [keyId]) on this manager's network, through Rust's
 * `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver` with this
 * manager's mnemonic resolver. Port of Swift
 * `ManagedPlatformWallet.deriveIdentityAuthKeyAtSlot(identityIndex:keyId:keyType:expectedPublicKeyData:network:storage:)`.
 *
 * With [expectedPublicKeyData] (an identity key's data; must not be empty)
 * Rust returns the key only when it is that key. The caller zeroes the
 * returned key's private half with [DerivedIdentityKey.clear].
 *
 * @throws DashSdkError.NotFound when no wallet [walletId] is loaded here, or
 *   (Rust's `NotFound`) when the derived key is not [expectedPublicKeyData]'s
 * @throws DashSdkError for a key type the wallet does not derive (BLS, a
 *   script hash) or a failed derivation
 */
suspend fun PlatformWalletManager.deriveIdentityAuthKeyAtSlot(
    walletId: ByteArray,
    identityIndex: Int,
    keyId: Int,
    keyType: KeyType = KeyType.ECDSA_SECP256K1,
    expectedPublicKeyData: ByteArray? = null,
): DerivedIdentityKey {
    require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
    require(keyId >= 0) { "keyId must be non-negative, got $keyId" }
    require(expectedPublicKeyData == null || expectedPublicKeyData.isNotEmpty()) {
        "expectedPublicKeyData must not be empty"
    }
    return teardownGate.opWithCleanupOnCancellation(cleanup = { it.clear() }) {
        loadedWallet(walletId)
        val key = mapNativeErrors {
            WalletUtilitiesNative.deriveIdentityKeyAtSlot(
                network.ffiValue,
                walletId,
                mnemonicResolverHandle,
                keyType.ffiValue,
                identityIndex,
                keyId,
                expectedPublicKeyData,
            )
        }
        DerivedIdentityKey(
            keyType = keyType,
            identityIndex = identityIndex,
            keyIndex = keyId,
            derivationPath = key.derivationPath,
            publicKeyData = key.publicKeyData,
            publicKeyHash = key.publicKeyHash,
            privateKeyData = key.privateKey,
        )
    }
}
