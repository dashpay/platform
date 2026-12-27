import * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

export class AddressesFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  /**
   * Fetches information about a Platform address including its nonce and balance.
   *
   * @param address - The platform address to query (PlatformAddress, Uint8Array, or bech32m string)
   * @returns PlatformAddressInfo containing address, nonce, and balance, or undefined if not found
   */
  async get(address: wasm.PlatformAddressLike): Promise<wasm.PlatformAddressInfo | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getAddressInfo(address);
  }

  /**
   * Fetches information about a Platform address with proof.
   *
   * @param address - The platform address to query (PlatformAddress, Uint8Array, or bech32m string)
   * @returns ProofMetadataResponse containing PlatformAddressInfo with proof information
   */
  async getWithProof(
    address: wasm.PlatformAddressLike,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.PlatformAddressInfo | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getAddressInfoWithProofInfo(address);
  }

  /**
   * Fetches information about multiple Platform addresses.
   *
   * @param addresses - Array of platform addresses to query
   * @returns Map of PlatformAddress to PlatformAddressInfo (or undefined for unfunded addresses)
   */
  async getMany(
    addresses: wasm.PlatformAddressLikeArray,
  ): Promise<Map<string, wasm.PlatformAddressInfo | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getAddressesInfos(addresses);
  }

  /**
   * Fetches information about multiple Platform addresses with proof.
   *
   * @param addresses - Array of platform addresses to query
   * @returns ProofMetadataResponse containing Map of PlatformAddress to PlatformAddressInfo
   */
  async getManyWithProof(
    addresses: wasm.PlatformAddressLikeArray,
  ): Promise<wasm.ProofMetadataResponseTyped<Map<string, wasm.PlatformAddressInfo | undefined>>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getAddressesInfosWithProofInfo(addresses);
  }

  /**
   * Fetches the public keys Platform addresses have stored (protocol version 16).
   *
   * A P2PQKH address can store the public key it is the hash of; a spend from it can then
   * leave the key out of its witness. Every address asked for is answered: its stored key,
   * or undefined when it stores none. Only a P2PQKH address stores a key, so an address of
   * another type is always answered with undefined. The answer is always verified against a
   * proof.
   *
   * @param addresses - Array of platform addresses to query
   * @returns Map of hex-encoded address bytes to PlatformAddressPublicKey (or undefined for
   * an address that stores no key)
   *
   * @example
   * ```typescript
   * const address = PlatformAddress.fromBech32m("tdash1...");
   * const publicKeys = await sdk.addresses.getPublicKeys([address]);
   * const stored = publicKeys.get(address.toHex());
   * if (stored) {
   *   console.log(stored.keyType, stored.data.length); // "ML_DSA_65" 1952
   * }
   * ```
   */
  async getPublicKeys(
    addresses: wasm.PlatformAddressLikeArray,
  ): Promise<Map<string, wasm.PlatformAddressPublicKey | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getAddressesPublicKeys(addresses);
  }

  /**
   * Fetches the public keys Platform addresses have stored (protocol version 16), with the
   * proof and the metadata of the answer.
   *
   * @param addresses - Array of platform addresses to query
   * @returns ProofMetadataResponse containing Map of hex-encoded address bytes to
   * PlatformAddressPublicKey (or undefined for an address that stores no key)
   */
  async getPublicKeysWithProof(
    addresses: wasm.PlatformAddressLikeArray,
  ): Promise<
    wasm.ProofMetadataResponseTyped<Map<string, wasm.PlatformAddressPublicKey | undefined>>
  > {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getAddressesPublicKeysWithProofInfo(addresses);
  }

  /**
   * Transfers credits between Platform addresses.
   *
   * @param options - Transfer options including inputs, outputs, and signer
   * @returns Promise resolving to transfer result with updated address information
   *
   * @example
   * ```typescript
   * const recipientAddr = PlatformAddress.fromBech32m("tdash1...");
   * const privateKey = PrivateKey.fromWIF("cPrivateKeyWif...");
   *
   * const signer = new PlatformAddressSigner();
   * const senderAddr = signer.addKey(privateKey); // Derives P2PKH address from key
   *
   * const input = new PlatformAddressInput(senderAddr, 0n, 100000n);
   * const output = new PlatformAddressOutput(recipientAddr, 90000n);
   *
   * const result = await sdk.addresses.transfer({
   *   inputs: [input],
   *   outputs: [output],
   *   signer
   * });
   * ```
   */
  async transfer(
    options: wasm.AddressFundsTransferOptions,
  ): Promise<Map<string, wasm.PlatformAddressInfo>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.addressFundsTransfer(options);
  }

  /**
   * Top up an identity from Platform addresses.
   *
   * @param options - Top up options including the identity, inputs, and signer
   * @returns Promise resolving to result with updated address infos and new identity balance
   *
   * @example
   * ```typescript
   * const identity = await sdk.identities.fetch("...");
   * const privateKey = PrivateKey.fromWIF("cPrivateKeyWif...");
   *
   * const signer = new PlatformAddressSigner();
   * const sourceAddr = signer.addKey(privateKey); // Derives P2PKH address from key
   *
   * const input = new PlatformAddressInput(sourceAddr, 0n, 50000n);
   *
   * const result = await sdk.addresses.topUpIdentity({
   *   identity,
   *   inputs: [input],
   *   signer
   * });
   *
   * console.log('New identity balance:', result.newBalance);
   * ```
   */
  async topUpIdentity(options: wasm.IdentityTopUpFromAddressesOptions): Promise<wasm.IdentityTopUpFromAddressesResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityTopUpFromAddresses(options);
  }

  /**
   * Withdraws Platform address credits to Dash Core.
   *
   * @param options - Withdrawal options including inputs, output script, pooling, and signer
   * @returns Promise resolving to Map of PlatformAddress to PlatformAddressInfo
   *
   * @example
   * ```typescript
   * const privateKey = PrivateKey.fromWIF("cPrivateKeyWif...");
   *
   * // Core output script for the L1 destination (its 20-byte public key hash)
   * const coreScript = CoreScript.fromP2PKH(coreAddressHash);
   *
   * const signer = new PlatformAddressSigner();
   * const platformAddr = signer.addKey(privateKey); // Derives P2PKH address from key
   *
   * // From protocol version 14 the Core fee (190 bytes × coreFeePerByte duffs) comes out
   * // of the withdrawn amount: at 144 duffs/byte the minimum is 28,360,000 credits. The
   * // address must also keep enough for the Platform transition fee, which by default is
   * // deducted from the first input.
   * const result = await sdk.addresses.withdraw({
   *   inputs: [{ address: platformAddr, amount: 100_000_000n }], // nonce read from Platform
   *   coreFeePerByte: 144, // a non-zero Fibonacci rate; 144 is the wallets' default
   *   pooling: PoolingWasm.Never, // address withdrawals accept only Never
   *   outputScript: coreScript,
   *   signer
   * });
   * ```
   */
  async withdraw(
    options: wasm.AddressFundsWithdrawOptions,
  ): Promise<Map<string, wasm.PlatformAddressInfo>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.addressFundsWithdraw(options);
  }

  /**
   * Transfer credits from an identity to Platform addresses.
   *
   * @param options - Transfer options including the identity, outputs, and signer
   * @returns Result with updated address information and new identity balance
   *
   * @example
   * ```typescript
   * const identity = await sdk.identities.fetch("...");
   * const recipientAddr = PlatformAddress.fromBech32m("tdash1...");
   * const privateKey = PrivateKey.fromWIF("cPrivateKeyWif..."); // Identity transfer key
   *
   * const output = new PlatformAddressOutput(recipientAddr, 100000n);
   *
   * // Create identity signer and add the transfer key
   * const signer = new IdentitySigner();
   * signer.addKey(privateKey);
   *
   * const result = await sdk.addresses.transferFromIdentity({
   *   identity,
   *   outputs: [output],
   *   signer
   * });
   *
   * console.log(`New identity balance: ${result.newBalance}`);
   * console.log(`Updated addresses:`, result.addressInfos);
   * ```
   */
  async transferFromIdentity(
    options: wasm.IdentityTransferToAddressesOptions,
  ): Promise<wasm.IdentityTransferToAddressesResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityTransferToAddresses(options);
  }

  /**
   * Fund Platform addresses from an asset lock.
   *
   * @param options - Funding options including asset lock proof, outputs, and signer
   * @returns Promise resolving to Map of PlatformAddress to PlatformAddressInfo
   *
   * @example
   * ```typescript
   * const assetLockPrivateKey = PrivateKey.fromWIF("cPrivateKeyWif...");
   * const addressPrivateKey = PrivateKey.fromWIF("cPrivateKeyWif...");
   *
   * // Create asset lock proof from L1 transaction
   * const assetLockProof = AssetLockProof.createInstantAssetLockProof(
   *   instantLockBytes,
   *   transactionBytes,
   *   outputIndex
   * );
   *
   * const signer = new PlatformAddressSigner();
   * const platformAddr = signer.addKey(addressPrivateKey); // Derives P2PKH address from key
   *
   * const output = new PlatformAddressOutput(platformAddr, 100000n);
   *
   * const result = await sdk.addresses.fundFromAssetLock({
   *   assetLockProof,
   *   assetLockPrivateKey,
   *   outputs: [output],
   *   signer
   * });
   * ```
   */
  async fundFromAssetLock(
    options: wasm.AddressFundingFromAssetLockOptions,
  ): Promise<Map<string, wasm.PlatformAddressInfo>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.addressFundingFromAssetLock(options);
  }

  /**
   * Create an identity funded from Platform addresses.
   *
   * @param options - Creation options including identity, inputs, and signers
   * @returns Promise resolving to result with created identity and updated address infos
   *
   * @example
   * ```typescript
   * const addressPrivateKey = PrivateKey.fromWIF("cAddressPrivateKeyWif...");
   * const identityPrivateKey = PrivateKey.fromWIF("cIdentityKeyWif...");
   *
   * // Create identity structure with public keys
   * const identity = new Identity(Identifier.random());
   * identity.addPublicKey(identityPublicKey);
   *
   * // Create signers
   * const addressSigner = new PlatformAddressSigner();
   * const sourceAddr = addressSigner.addKey(addressPrivateKey); // Derives P2PKH address from key
   *
   * const input = new PlatformAddressInput(sourceAddr, 0n, 100000n);
   *
   * const identitySigner = new IdentitySigner();
   * identitySigner.addKey(identityPrivateKey);
   *
   * const result = await sdk.addresses.createIdentity({
   *   identity,
   *   inputs: [input],
   *   identitySigner,
   *   addressSigner
   * });
   *
   * console.log('Created identity:', result.identity.id());
   * console.log('Updated addresses:', result.addressInfos);
   * ```
   */
  async createIdentity(
    options: wasm.IdentityCreateFromAddressesOptions,
  ): Promise<wasm.IdentityCreateFromAddressesResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityCreateFromAddresses(options);
  }
}
