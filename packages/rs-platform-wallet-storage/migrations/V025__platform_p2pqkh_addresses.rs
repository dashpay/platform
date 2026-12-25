//! Add the `platform_p2pqkh_addresses` table (the post-quantum `P2pqkh`
//! platform addresses a wallet owns).
//!
//! One row per derived address, keyed by where its key is derived: the
//! platform payment account, the key class, the key type and the index,
//! every one a hardened level of the path. `address` is the 32 byte hash.
//!
//! Every level of that path is hardened, so no extended public key derives
//! such an address: it takes key material a stored wallet does not hold.
//! The row is therefore what lets the wallet show the address and record
//! its balance. The address is kept even when it holds nothing: without the row
//! it could not be derived again until the wallet is unlocked.
//!
//! `balance`, `nonce` and `as_of_height` are what Platform is proven to hold
//! for the address, as in `platform_addresses`. All three are NULL until a
//! proof has spoken for the address, which is how a load tells an address
//! no proof has spoken for from one proven to hold nothing.
//!
//! `used` says the address is known to have held credits at some time. It is
//! only ever set: an address that was paid and then emptied reads, in the
//! three columns above, like one that was never paid, and the wallet must
//! not offer it again nor forget how far its addresses are in use.
//!
//! A table of its own rather than more rows of `platform_addresses`: that
//! table's `address` is a 20 byte HASH160 and its `address_index` an index
//! of the account's BIP32 pool, and a row here needs the key class and the
//! key type besides.
//!
//! Purely additive: an upgraded database starts with no such address.

pub fn migration() -> String {
    "\
CREATE TABLE platform_p2pqkh_addresses (
    wallet_id BLOB NOT NULL,
    account_index INTEGER NOT NULL,
    key_class INTEGER NOT NULL,
    key_type INTEGER NOT NULL,
    address_index INTEGER NOT NULL,
    address BLOB NOT NULL CHECK (typeof(address) = 'blob' AND length(address) = 32),
    balance INTEGER,
    nonce INTEGER,
    as_of_height INTEGER,
    used INTEGER NOT NULL DEFAULT 0 CHECK (used IN (0, 1)),
    PRIMARY KEY (wallet_id, account_index, key_class, key_type, address_index),
    UNIQUE (wallet_id, address),
    CHECK ((balance IS NULL) = (nonce IS NULL) AND (balance IS NULL) = (as_of_height IS NULL)),
    FOREIGN KEY (wallet_id) REFERENCES wallets(wallet_id) ON DELETE CASCADE
);
"
    .to_string()
}
