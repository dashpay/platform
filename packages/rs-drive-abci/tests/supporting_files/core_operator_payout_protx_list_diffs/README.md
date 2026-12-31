# `protx listdiff` recordings with operator payout changes

Output of Dash Core's `protx listdiff` on a throwaway regtest node, recorded from the official
release binaries of Dash Core v23.1.8 and v24.0.0-rc.3. Copied unchanged from
`rpc-json/tests/data/protx_listdiff` in dashpay/rust-dashcore, where `README.md` gives the release
archives and their checksums, the `dashd` options, and `record_listdiff.py`, the script to record
them again.

Three regular masternodes are registered in block 302 with an operator reward. Each later block
holds one step (`recording.json` names the masternodes, the payout addresses and the steps):

| Block | Step |
|---|---|
| 303 | MN1 and MN2 set a P2PKH operator payout (ProUpServTx) |
| 304 | MN1 changes its operator payout to a P2SH address |
| 305 | MN1's owner changes the operator key (ProUpRegTx: PoSe ban, operator fields reset) |
| 306 | MN1's new operator sets a P2PKH operator payout (ProUpServTx: revive) |
| 307-309 | payments; MN1 is paid in 309 |
| 310 | MN2's operator revokes (ProUpRevTx: operator fields reset) |

Files:

- `listdiff_1_<h>.json`: the full list at height `h` (every masternode in `addedMNs`).
- `listdiff_<h-1>_<h>.json`: the diff of block `h`.

`payout_kind_tests` in `update_masternode_list` replays them.
