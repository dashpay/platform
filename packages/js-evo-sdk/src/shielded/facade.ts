import * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

/**
 * Read-only access to the shielded (Orchard) pool: total balance, encrypted
 * notes, anchors, nullifier statuses. Each query has a `*WithProof` variant
 * that additionally returns proof + metadata for cryptographic verification.
 *
 * Building / signing / broadcasting shielded transitions is intentionally
 * out of scope here — that requires the Orchard prover and is tracked
 * separately. See PR #3235 for the deferral rationale.
 */
export class ShieldedFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  // ── Pool state ────────────────────────────────────────────────────────

  async poolState(): Promise<bigint | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedPoolState();
  }

  async poolStateWithProof(): Promise<wasm.ProofMetadataResponseTyped<bigint | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedPoolStateWithProofInfo();
  }

  // ── Encrypted notes ──────────────────────────────────────────────────

  /**
   * The encrypted notes of the pool from `startIndex` on, in the order they were added.
   *
   * @param startIndex - Where to start. It must be 0 or a multiple of 2048, the number of
   * notes in one chunk of the pool: any other index is refused. After a chunk read to its
   * end, read on from the next multiple of 2048. After a chunk that is not full yet, or was
   * read in part, ask again from that chunk's start.
   * @param count - How many notes to return at most, and 0 for as many as the node returns
   * at once, which also caps a larger count. Ask for at least 2048 to read a whole chunk:
   * the rest of a chunk cannot be asked for separately.
   */
  async encryptedNotes(startIndex: bigint, count: number): Promise<wasm.ShieldedEncryptedNote[]> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedEncryptedNotes(startIndex, count);
  }

  /** {@link encryptedNotes}, with the proof and metadata of the answer. */
  async encryptedNotesWithProof(
    startIndex: bigint,
    count: number,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ShieldedEncryptedNote[]>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedEncryptedNotesWithProofInfo(startIndex, count);
  }

  // ── Anchors ──────────────────────────────────────────────────────────

  async anchors(): Promise<Uint8Array[]> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedAnchors();
  }

  async anchorsWithProof(): Promise<wasm.ProofMetadataResponseTyped<Uint8Array[]>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedAnchorsWithProofInfo();
  }

  async mostRecentAnchor(): Promise<Uint8Array | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getMostRecentShieldedAnchor();
  }

  async mostRecentAnchorWithProof(): Promise<wasm.ProofMetadataResponseTyped<Uint8Array | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getMostRecentShieldedAnchorWithProofInfo();
  }

  // ── Nullifiers ───────────────────────────────────────────────────────

  /**
   * Each nullifier must be a `Uint8Array` of exactly 32 bytes; otherwise
   * the underlying call rejects with `InvalidArgument`.
   */
  async nullifiers(nullifiers: Uint8Array[]): Promise<wasm.ShieldedNullifierStatus[]> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedNullifiers(nullifiers);
  }

  async nullifiersWithProof(
    nullifiers: Uint8Array[],
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ShieldedNullifierStatus[]>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getShieldedNullifiersWithProofInfo(nullifiers);
  }
}
