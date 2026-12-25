//! Add `private_contact_requests_v2.entry_salt`: the clear salt of the entry a
//! DashPay contact request through a key exchange came in, 16 bytes its writer
//! chose.
//!
//! Both parties of an exchange can write a request in either direction, and
//! the salt is what a wallet may tell its own by after a restore. A request
//! stored before this column has none; its entry is read again for it from
//! `bucket` and `position`.
//!
//! Purely additive.

pub fn migration() -> String {
    "\
ALTER TABLE private_contact_requests_v2 ADD COLUMN entry_salt BLOB
    CHECK (entry_salt IS NULL OR (typeof(entry_salt) = 'blob' AND length(entry_salt) = 16));
"
    .to_string()
}
