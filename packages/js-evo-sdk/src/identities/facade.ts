import * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

export class IdentitiesFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  async fetch(identityId: wasm.IdentifierLike): Promise<wasm.Identity | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentity(identityId);
  }

  async fetchWithProof(identityId: wasm.IdentifierLike):
    Promise<wasm.ProofMetadataResponseTyped<wasm.Identity | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityWithProofInfo(identityId);
  }

  async fetchUnproved(identityId: wasm.IdentifierLike): Promise<wasm.Identity> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityUnproved(identityId);
  }

  async getKeys(query: wasm.IdentityKeysQuery): Promise<wasm.IdentityPublicKey[]> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityKeys(query);
  }

  async getKeysWithProof(
    query: wasm.IdentityKeysQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.IdentityPublicKey[]>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityKeysWithProofInfo(query);
  }

  async nonce(identityId: wasm.IdentifierLike): Promise<bigint | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityNonce(identityId);
  }

  async nonceWithProof(
    identityId: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<bigint | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityNonceWithProofInfo(identityId);
  }

  async contractNonce(identityId: wasm.IdentifierLike, contractId: wasm.IdentifierLike):
    Promise<bigint | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityContractNonce(identityId, contractId);
  }

  async contractNonceWithProof(
    identityId: wasm.IdentifierLike,
    contractId: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<bigint | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityContractNonceWithProofInfo(identityId, contractId);
  }

  /**
   * What is left of the budgets of several keys of one identity (protocol version 14).
   * Every requested key id is in the map: a bigint for a budgeted key (0n means the key
   * can no longer sign), undefined for a key without a budget or a key that does not exist.
   */
  async keysRemainingBudgets(
    identityId: wasm.IdentifierLike,
    keyIds: number[],
  ): Promise<Map<number, bigint | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityKeysRemainingBudgets(identityId, keyIds);
  }

  async keysRemainingBudgetsWithProof(
    identityId: wasm.IdentifierLike,
    keyIds: number[],
  ): Promise<wasm.ProofMetadataResponseTyped<Map<number, bigint | undefined>>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityKeysRemainingBudgetsWithProofInfo(identityId, keyIds);
  }

  async balance(identityId: wasm.IdentifierLike): Promise<bigint | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityBalance(identityId);
  }

  async balanceWithProof(
    identityId: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<bigint | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityBalanceWithProofInfo(identityId);
  }

  async balances(identityIds: wasm.IdentifierLikeArray): Promise<Map<string, bigint | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentitiesBalances(identityIds);
  }

  async balancesWithProof(
    identityIds: wasm.IdentifierLikeArray,
  ): Promise<wasm.ProofMetadataResponseTyped<
    Map<string, bigint | undefined>
  >> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentitiesBalancesWithProofInfo(identityIds);
  }

  async balanceAndRevision(
    identityId: wasm.IdentifierLike,
  ): Promise<wasm.IdentityBalanceAndRevision | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityBalanceAndRevision(identityId);
  }

  async balanceAndRevisionWithProof(
    identityId: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<
    wasm.IdentityBalanceAndRevision | undefined
  >> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityBalanceAndRevisionWithProofInfo(identityId);
  }

  async byPublicKeyHash(publicKeyHash: wasm.PublicKeyHashLike): Promise<wasm.Identity | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityByPublicKeyHash(publicKeyHash);
  }

  async byPublicKeyHashWithProof(
    publicKeyHash: wasm.PublicKeyHashLike,
  ): Promise<wasm.ProofMetadataResponseTyped<
    wasm.Identity | undefined
  >> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityByPublicKeyHashWithProofInfo(publicKeyHash);
  }

  async byNonUniquePublicKeyHash(
    publicKeyHash: wasm.PublicKeyHashLike,
    startAfter?: wasm.IdentifierLike,
  ): Promise<wasm.Identity[]> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityByNonUniquePublicKeyHash(publicKeyHash, startAfter);
  }

  async byNonUniquePublicKeyHashWithProof(
    publicKeyHash: wasm.PublicKeyHashLike,
    startAfter?: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.Identity[]>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityByNonUniquePublicKeyHashWithProofInfo(publicKeyHash, startAfter || undefined);
  }

  async contractKeys(query: wasm.IdentitiesContractKeysQuery): Promise<wasm.IdentityContractKeys[]> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentitiesContractKeys(query);
  }

  async contractKeysWithProof(
    query: wasm.IdentitiesContractKeysQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.IdentityContractKeys[]>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentitiesContractKeysWithProofInfo(query);
  }

  async tokenBalances(identityId: wasm.IdentifierLike, tokenIds: wasm.IdentifierLikeArray):
    Promise<Map<string, bigint>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityTokenBalances(identityId, tokenIds);
  }

  async tokenBalancesWithProof(
    identityId: wasm.IdentifierLike,
    tokenIds: wasm.IdentifierLikeArray,
  ): Promise<wasm.ProofMetadataResponseTyped<Map<string, bigint>>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getIdentityTokenBalancesWithProofInfo(identityId, tokenIds);
  }

  /**
   * Checks the keys of a new identity as Platform checks them at the protocol version the
   * network runs now (one proved query), and rejects with the reason when Platform would refuse
   * them: a key type or format the network does not admit yet, a classical key a new identity
   * may no longer register (from protocol version 16), or a key set the key structure check
   * refuses (with the consensus error's code). Call it before funding the identity; `create`
   * and `addresses.createIdentity` run it before they broadcast.
   *
   * It reads the keys alone: it does not tell whether a key is registered already, so use an
   * identity index the wallet has not registered before. It rejects when the network's version
   * cannot be proved, and with a `Config` error when this SDK is older than the network.
   */
  async checkCreateKeys(publicKeys: wasm.IdentityPublicKey[]): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.checkIdentityCreateKeys(publicKeys);
  }

  /**
   * Finds the identities a wallet's BIP39 seed (or its mnemonic) registered: it looks up the
   * identity holding the MASTER key of each identity index in turn, by the key's unique hash,
   * and stops after `gapLimit` (default 5) indices in a row hold none. An index is looked up
   * by the `ML_DSA_65_ECDSA_P384` MASTER key `wallet.newIdentityKeys` registers, by the
   * secp256k1 key of a wallet's BIP32 identity path (every identity a wallet registered before
   * protocol version 16 carries it), and by a MASTER key of each other type the seed derives
   * and Platform takes a new MASTER key of (`SLH_DSA_SHA2_128S`). Where none of these finds an
   * identity, it is looked up by the hash of the secp256k1 key (`ECDSA_HASH160`) and by a
   * hashed composite key (`ML_DSA_65_ECDSA_P384_HASH256`), and one found that way is returned
   * only when the seed gives every key that can sign for it. No more than 101 identities holding
   * one hash are read: one beyond them is not returned, and nothing in the result says so.
   * Resolves to the identities found, each with its index. Identities registered at the same
   * index with MASTER keys of different types are returned under that index, except one found
   * only by a hash, which is not looked for where another was found.
   *
   * Finding an identity is not having its keys: `wallet.identitySignerFromSeed` signs with
   * the keys of the seed's own trees, and holds none for an identity registered with the
   * BIP32 secp256k1 keys. Such an identity is returned so that its index is known to be used;
   * do not register a new identity at it.
   *
   * Each index costs a key pair and a proved query for each of those key types, the queries
   * sent together, for every index from `startIndex` to the end of the first run of
   * `gapLimit` empty indices. The nodes answering learn the hash of each MASTER key asked
   * for, the empty indices included, so they can link the identities found in one search: an
   * app that needs them kept apart asks a node it trusts with that.
   */
  async findFromSeed(options: wasm.FindIdentitiesFromSeedOptions): Promise<wasm.FoundIdentity[]> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.findIdentitiesFromSeed(options);
  }

  async create(options: wasm.IdentityCreateOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityCreate(options);
  }

  async topUp(options: wasm.IdentityTopUpOptions): Promise<bigint> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityTopUp(options);
  }

  async creditTransfer(options: wasm.IdentityCreditTransferOptions): Promise<wasm.IdentityCreditTransferResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityCreditTransfer(options);
  }

  async creditWithdrawal(options: wasm.IdentityCreditWithdrawalOptions): Promise<bigint> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityCreditWithdrawal(options);
  }

  async update(options: wasm.IdentityUpdateOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityUpdate(options);
  }

  /**
   * Raises the limits of one of the identity's authentication keys (protocol version 14):
   * adds credits to its total budget, or moves its expiry later. Signed by a MASTER key, or a
   * CRITICAL authentication key without limits and without contract bounds, that the signer
   * holds. Resolves to the key as
   * stored after the update.
   */
  async updateKeyLimits(options: wasm.IdentityKeyLimitsUpdateOptions): Promise<wasm.IdentityPublicKey> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.identityUpdateKeyLimits(options);
  }
}
