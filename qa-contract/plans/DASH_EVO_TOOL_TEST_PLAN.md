# DashEvoTool — Dash Platform v5.2 (PV16) QA Test Plan

Unified, deduplicated Dash Evo Tool desktop/CLI QA catalog for **Dash Platform v5.2 (Protocol Version 16)**, wired into [`qa-contract`](../README.md) under app `DashEvoTool` (`code: 6`).

Consolidates all Dash Evo Tool rows from the v5.2 tracks:

- **`mn-p2sh-payouts`** (`#5840`, `dash-evo-tool#1357`): P2SH owner-key withdrawals, automatic signing-key selection skipping `BIP13_SCRIPT_HASH`, operator Option A workaround, and R1 removed-masternode guard.
- **`spam-protection`** (`#7120`): multi-input InstantSend → ChainLock fallback on PV16 identity creation and PV16 address fee-reserve accuracy.
- **`segwit`** (`#7211`, `#7307`): split-form broadcast, `-32008` transition-window fallback, and duplicate-key P2SH legacy fallback.
- **`multi-item-batch`** (`#3815`): post-batch observation parity (read-only; a dedicated DET multi-item batch composer UI is not in v5.2 scope).

> **Scope note:** `acl` has no Dash Evo Tool rows yet because `dash-evo-tool` is a separate repository not yet surveyed for PV16 `permissions` support.

---

## 1. How to use this document

All rows target live Testnet E2E (`testnet` tag; rehearse on a PV16 DevNet before Testnet activation).

- **Tier** ∈ `Essential` · `Common` · `Thorough` · `Uncommon`
- **Layer** ∈ `Platform` · `Cross`
- **Status** ∈ `✅` (ready on v5.2 DET build) · `⚠️` (gated on PR 5.3 `cap=10` multi-item batch activation)

---

## 2. Prerequisites & fixtures

- Dash Evo Tool v5.2 build (`dash-evo-tool#1357` guard and v5.2 `rs-dpp`/`rs-sdk` pins included) connected to PV16 Testnet (or PV16 DevNet for pre-activation rehearsal).
- Registered test masternodes/evonodes with P2SH owner payout (`8...`/`9...` on testnet), P2SH operator payout, and a masternode removed before PV16 activation (for `MNP2SH-15`).
- Fragmented Core wallet UTXOs (6–10 small UTXOs totaling just above `0.00601351 DASH`) for `SP-11`, and pre-PV16 duplicate-key P2SH address for `SW-16`.

---

## 3. Legend

| Status | Meaning |
|---|---|
| ✅ | Runnable with Dash Evo Tool v5.2 build against PV16 Testnet / DevNet. |
| ⚠️ | Gated on unmerged v5.2 PRs (`mn-p2sh-payouts` stack `#7266` / PR 5 `#7295`, or multi-item batch PR 5.3 `cap=10`). |

---

## 4. Catalog

### 4.1 Identity — `Domain=Identity`

#### Testnet E2E

| ID | Action | Layer | Tier | Status | Tags | Entry point & test notes |
|---|---|---|---|---|---|---|
| MNP2SH-09 | End-to-end owner-key withdrawal for a P2SH masternode arrives at Core P2SH address | Cross | Essential | ⚠️ | testnet, masternode, withdrawal, p2sh, proof | Masternode owner withdrawal (`getIdentityWithdrawals` / Core `getrawtransaction`; gated on `mn-p2sh-payouts` stack `#7266`). **Prerequisites:** Stack `#7266` landed; Testnet running PV16; registered test masternode/evonode whose Core `payoutAddress` is a P2SH address (`8...`/`9...`) with accrued Platform credits on its owner identity; owner private key loaded. **Steps & pass:** (1) Proved `getIdentity` shows enabled `TRANSFER` key with `type == BIP13_SCRIPT_HASH` and 20-byte hash matching Core `protx info`. (2) Initiate owner-key credit withdrawal (no explicit `output_script`, amount above P2SH dust + fee). (3) Query `getIdentityWithdrawals`: `outputScript` is `OP_HASH160 <20-byte-hash> OP_EQUAL` (`a914...87`), NOT P2PKH (`76a914...88ac`). (4) Track `Pooled` → `Broadcasted` → `Complete`. (5) Verify via Core RPC `getrawtransaction` / `listtransactions` that Asset Unlock pays the exact P2SH script and is spendable by the P2SH redeem script. |
| MNP2SH-12 | Automatic signing-key selection (rs-dpp try_from_identity, PR 5 #7295) skips BIP13_SCRIPT_HASH | Platform | Common | ⚠️ | testnet, masternode, withdrawal, p2sh, regression | `try_from_identity` withdrawal signing selection (gated on PR 5 `#7295` in stack `#7266`; on current `v5.2-dev`, `TransferOnly` still selects `BIP13_SCRIPT_HASH` and reaches signing instead of excluding it). **Prerequisites:** `#7295` landed; Testnet PV16; P2SH owner identity with `OWNER` (`ECDSA_HASH160`) and `TRANSFER` (`BIP13_SCRIPT_HASH`) keys; signer holding owner key. **Steps & pass:** Trigger automatic withdrawal signing (`TransferPreferred` / `Any` / `OwnerPreferred` with no explicit `output_script`). Pass: client automatically skips `BIP13_SCRIPT_HASH` `TRANSFER` key and signs with `OWNER` key (no signing error or invalid-key-type rejection). With `TransferOnly`, client returns `DesiredKeyWithTypePurposeSecurityLevelMissing` locally without broadcasting. |
| MNP2SH-13 | Operator P2SH Option A workaround (temporary P2PKH + explicit P2SH output_script) | Cross | Common | ⚠️ | testnet, masternode, withdrawal, p2sh | `protx update_service` + explicit `output_script` withdrawal (gated on `mn-p2sh-payouts` stack `#7266`). **Prerequisites:** Stack `#7266` landed; Testnet PV16; masternode with operator identity holding credits and P2SH operator payout (`BIP13_SCRIPT_HASH`). **Steps & pass:** (1) Proved operator identity has `BIP13_SCRIPT_HASH` `TRANSFER` key; attempting to sign with it is refused locally. (2) Update Core operator payout via `protx update_service` to temporary P2PKH address, wait for chain-lock + Platform sync, confirm `ECDSA_HASH160` `TRANSFER` key enabled. (3) Withdraw credits signed by that `TRANSFER` key with explicit P2SH `output_script`. (4) Restore P2SH operator payout via `protx update_service`. Pass: credits arrive at P2SH address on Core and original `BIP13_SCRIPT_HASH` key re-enables without adding a new key ID. |
| MNP2SH-15 | Residual R1 safety check: masternode removed before PV16 with P2SH payout stays guarded | Cross | Uncommon | ✅ | testnet, masternode, withdrawal, p2sh, regression | `dash-evo-tool#1357` owner-withdrawal destination guard. **Prerequisites:** Testnet masternode that had a P2SH payout and was removed from Core's list before PV16 activation (owner identity retains legacy `ECDSA_HASH160` over script hash). **Steps & pass:** Proved `getIdentityKeys` confirms `TRANSFER` key remains `ECDSA_HASH160` (expected per R1 — backfill only enumerates active list). Attempt owner-key withdrawal with DET `#1357` guard enabled. Pass: client refuses locally because Drive's derived destination is P2PKH while the registered payout is P2SH, preventing silent fund loss. |
| SW-16 | Dash Evo Tool split-form broadcast, -32008 transition-window fallback, and duplicate-key P2SH fallback | Cross | Common | ✅ | testnet, segwit, post-quantum, p2sh, upgrade | DET v5.2 split-form transition signer. **Prerequisites:** Dash Evo Tool v5.2 build pointed at Testnet across PV15→PV16 upgrade window. **Steps & pass:** (1) Before block `A+1`, verify automatic `-32008` legacy fallback completes identity/address operations without user error; (2) after block `A+1`, verify ML-DSA-65 / P2PQKH / shielded operations submit in split form and verify proved results; (3) spend a pre-PV16 duplicate-key P2SH address -> automatically falls back to legacy form and succeeds. |
| SP-11 | PV16 multi-input InstantSend asset lock proactive & reactive ChainLock fallback on identity creation (#7120) | Cross | Common | ✅ | testnet, fees, funding | `estimated_funding_for_keys_with_proof_bytes` / `chain_lock_proof_covers_archive_shortfall`. **Prerequisites:** Testnet at PV16; Core wallet fragmented into 6–10 small UTXOs totaling just above the 6-key PV16 funding minimum `0.00601351 DASH` (`601,351 duffs`, InstantSend asset-lock proof oversized relative to archive-fee allowance). **Steps & pass:** Register a new 6-key PV16 identity from the fragmented Core wallet. Pass: wallet estimates proof-aware funding, proactively switches to ChainLock proof (or falls back reactively once the block ChainLocks) without abandoning or double-spending the asset lock; identity registers cleanly with full expected credit balance. |

---

### 4.2 Platform Addresses — `Domain=Address`

#### Testnet E2E

| ID | Action | Layer | Tier | Status | Tags | Entry point & test notes |
|---|---|---|---|---|---|---|
| SP-14 | Testnet PV16 address funding, near-max transfer, and L1 withdrawal fee-reserve accuracy | Cross | Thorough | ✅ | testnet, fees, funding, withdrawal | Platform address funding, transfer, and L1 withdrawal. **Prerequisites:** Testnet at PV16; funded Core wallet and Platform addresses (P2PKH and P2PQKH where available). **Steps & pass:** (1) Fund a Platform address from Core; (2) transfer near-maximum balance (leaving only the wallet's calculated reserve) between Platform addresses; (3) withdraw credits from a Platform address to a Core L1 address. Pass: every wallet-approved send is admitted by Drive CheckTx without `AddressesNotEnoughFundsError`, exact PV16 archive fee (`tx_bytes * 6,750 cr`) is deducted on-chain, and L1 withdrawal settles cleanly. |

---

### 4.3 Documents — `Domain=Document`

#### Testnet E2E

| ID | Action | Layer | Tier | Status | Tags | Entry point & test notes |
|---|---|---|---|---|---|---|
| BATCH-14 | Dash Evo Tool observation parity after PV16 multi-item batch execution | Platform | Uncommon | ⚠️ | testnet, batch, read-only | DET identity / document / token read views (gated on PR 5.3 `cap=10`). **Prerequisites:** Testnet PV16 (`cap=10`); Dash Evo Tool connected to testnet; multi-item batch (e.g. `BATCH-12`) and late paid refusal (`BATCH-10`) already executed on-chain. **Steps & pass:** Query affected identity, contracts, documents, and token balances in Dash Evo Tool. Pass: all created/replaced documents and updated token balances display cleanly with proof verification; identity credit balance reflects exact net debit (including PV16 archive fee); contract nonces match post-batch values; zero deserialization or proof-verification errors. (Dedicated DET multi-item batch composer UI is not in v5.2 scope.) |

---

## 5. Summary

- **Total rows:** 8 (all Testnet E2E across `mn-p2sh-payouts` [4], `spam-protection` [2], `segwit` [1], `multi-item-batch` [1]).
