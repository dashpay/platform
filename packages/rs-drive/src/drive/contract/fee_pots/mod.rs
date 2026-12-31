//! The two fee pots a data contract's document action fees accumulate in, and the last claim of
//! each pot: its epoch, its block time and who claimed it (protocol version 14).
//!
//! ```text
//! [40] PreFundedSpecializedBalances (sum tree)
//! ├── [64]  owner fee pots      (sum tree) -> <contract id> -> SumItem(credits)
//! ├── [128] voting balances
//! └── [192] moderators fee pots (sum tree) -> <contract id> -> SumItem(credits)
//!
//! [64] DataContractDocuments -> <contract id> -> [2] the contract's other tree
//!     ├── [32] last claim of the owner pot       Item(epoch u16 BE | time u64 BE | claimant id)
//!     ├── [80] fee shares, only for a contract that declares them (`config.feeShares`)
//!     │   ├── [H] holdings -> <identity id> -> Item(shares u32 BE | settled index u128 BE |
//!     │   │                                         unclaimed credits u64 BE), 28 bytes
//!     │   ├── [O] offers   -> <seller id> -> Item(shares u32 BE | price of one share in
//!     │   │                                       credits u64 BE), 12 bytes
//!     │   └── [P] paid out Item(credits u128 BE), 16 bytes
//!     └── [96] last claim of the moderators pot  Item(epoch u16 BE | time u64 BE | claimant id)
//! ```
//!
//! The pots sit under a root sum tree on purpose: the credits they hold left an identity's
//! balance and have not reached another one yet, so they must stay inside the sum of all
//! credits that `calculate_total_credits_balance` checks every block.
//!
//! Fee shares divide a contract's owner pot between the identities that hold its shares. The
//! pot itself does not move: what the fee shares tree holds is who holds how many shares and
//! what each was settled up to, never credits a balance could be paid from, so it is outside
//! every sum. It is written when a contract declaring fee shares is created, and by the update
//! that adds the declaration to a contract that had none: one holding per allocation, with its
//! shares, a settled index of 0 and nothing unclaimed, and 0 paid out. A holding stores no
//! dates: what a release rule still locks is read from the contract, whose declaration never
//! changes.
//!
//! A holder claims what its holding is owed with a contract fee claim of the owner pot: the
//! credits leave the pot for the holder's balance, what was paid out grows by the same amount,
//! and the holding is written settled, or removed when it has no shares left. The pot's last
//! claim at `[32]` is neither read nor written for such a contract: each holder claims for
//! itself, whenever it is owed something. The arithmetic is dpp's
//! (`data_contract::config::fee_shares::accounting`). A contract may declare fee shares from
//! protocol version 16.
//!
//! A holder hands shares on with a transfer, and sells them through an offer: how many of
//! its shares are for sale and the price of each, stored under its id. An offer holds no
//! credits and no shares: the offered shares stay in the seller's holding and keep earning.
//! A purchase settles both holdings, moves the shares, moves the price from the buyer's
//! balance to the seller's, and lowers the offer by what was bought. An offer never covers
//! more shares than its seller has free (what it holds less what its release rule locks): a
//! transfer or a purchase that leaves the seller with fewer lowers the offer to them, and
//! removes it at 0. No other record of the open
//! offers is kept. The arithmetic is dpp's (`data_contract::config::fee_shares::sale`).
//!
//! What was paid out and a holding's settled index are 128 bits wide, where every amount of
//! credits is 64. They count what the pot took in over the contract's whole life, and the same
//! credits come back into a pot as fees after they were claimed, so neither is bounded by the
//! credits that exist: at 64 bits a pot that turned over about 184 million Dash would have
//! stopped paying for good. What is unclaimed and what a holding is owed never exceed the pot
//! and stay credits.
//!
//! Three public queries read them, with proofs: one identity's holding with the pot and what was
//! paid out of it (`contract_fee_share_holding_state_query`), which together say what the holding
//! is owed, the holders of a contract, paged (`contract_fee_share_holders_query`), and its open
//! offers, paged (`contract_fee_share_offers_query`). Both pages come in identity id order, the
//! order of their trees: the offers are kept in no order of their prices.

#[cfg(feature = "server")]
mod add_to_contract_fee_pot;
#[cfg(feature = "server")]
mod add_to_contract_fee_shares_paid_out;
#[cfg(feature = "server")]
mod deduct_from_contract_fee_pot;
#[cfg(feature = "server")]
mod estimated_costs;
#[cfg(feature = "server")]
mod fee_share_offers_estimated_costs;
#[cfg(feature = "server")]
mod fee_shares_estimated_costs;
#[cfg(feature = "server")]
mod fetch_action_fee_multiplier;
#[cfg(feature = "server")]
mod fetch_contract_fee_pot;
#[cfg(feature = "server")]
mod fetch_contract_fee_pot_credits;
#[cfg(feature = "server")]
mod fetch_contract_fee_share_holders;
#[cfg(feature = "server")]
mod fetch_contract_fee_share_holding;
#[cfg(feature = "server")]
mod fetch_contract_fee_share_offer;
#[cfg(feature = "server")]
mod fetch_contract_fee_share_offers;
#[cfg(feature = "server")]
mod fetch_contract_fee_shares_paid_out;
#[cfg(feature = "server")]
mod insert_contract_fee_pot_trees;
#[cfg(feature = "server")]
mod insert_contract_fee_shares;
#[cfg(feature = "server")]
mod prove_contract_fee_pots;
#[cfg(feature = "server")]
mod prove_contract_fee_share_holders;
#[cfg(feature = "server")]
mod prove_contract_fee_share_holding_state;
#[cfg(feature = "server")]
mod prove_contract_fee_share_offers;
mod queries;
#[cfg(feature = "server")]
mod remove_contract_fee_share_holding;
#[cfg(feature = "server")]
mod remove_contract_fee_share_offer;
#[cfg(feature = "server")]
mod set_contract_fee_share_holding;
#[cfg(feature = "server")]
mod set_contract_fee_share_offer;
#[cfg(feature = "server")]
mod set_contract_last_fee_claim;
/// Result types shared by the fetch and verify sides.
pub mod types;

#[cfg(test)]
#[cfg(feature = "server")]
mod fee_share_claim_tests;
#[cfg(test)]
#[cfg(feature = "server")]
mod fee_share_offers_query_tests;
#[cfg(test)]
#[cfg(feature = "server")]
mod fee_share_query_tests;
#[cfg(test)]
#[cfg(feature = "server")]
mod fee_share_sale_tests;
#[cfg(test)]
#[cfg(feature = "server")]
mod fee_share_transfer_tests;
#[cfg(test)]
#[cfg(feature = "server")]
mod fee_shares_tests;
#[cfg(test)]
#[cfg(feature = "server")]
mod tests;
