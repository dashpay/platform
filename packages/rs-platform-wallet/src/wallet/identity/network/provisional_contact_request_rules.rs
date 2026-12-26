//! What a DashPay contact request through a key exchange (`privateContactRequestV2`, protocol
//! version 16) does where the rule every wallet has to follow is not decided yet. Each function
//! names the decision it waits on, and is told what an answer to it could need, so a decision
//! changes them and their tests. Both wait on D-73. Which of two requests of one sender wins goes
//! with it too, and stands elsewhere (`freshness`).
//!
//! What a request holds is decided: its account reference and salt
//! (`platform_encryption::ContactRequestV2Keys`) and its Core addresses
//! (`dpp::identity::dashpay_address_roots`).

/// The two kinds of contact request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestKind {
    /// DashPay's older types: a `contactRequest` document, or a `privateContactRequest`.
    Older,
    /// A `privateContactRequestV2`.
    ThroughKeyExchange,
}

/// PROVISIONAL, waits on decision D-73: the kind the next request to a contact is of.
/// `older_works` is whether DashPay takes an older type and both identities hold the keys for it,
/// `exchange_works` whether both hold the keys for a key exchange, and `exchange_used` whether a
/// request through one went between them, in either direction.
///
/// An older type wherever one works, as only those give a key Dash Core can pay. Two identities
/// that used a key exchange stay with it.
pub(super) fn provisional_request_kind(
    older_works: bool,
    _exchange_works: bool,
    exchange_used: bool,
) -> RequestKind {
    if older_works && !exchange_used {
        RequestKind::Older
    } else {
        RequestKind::ThroughKeyExchange
    }
}

/// PROVISIONAL, waits on decision D-73: whether a request of an older type to a contact is refused
/// because one through a key exchange was `sent` to them.
///
/// It is: that one ranks above every older request of the same sender (`freshness`), so an older
/// one sent after it would be paid for and ignored.
pub(super) fn provisional_refuses_older_request(sent: bool) -> bool {
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_go_the_older_way_only_where_it_works_and_no_key_exchange_was_used() {
        use RequestKind::{Older, ThroughKeyExchange};
        for (older_works, exchange_used, kind) in [
            (true, false, Older),
            (false, false, ThroughKeyExchange),
            (true, true, ThroughKeyExchange),
        ] {
            for exchange_works in [false, true] {
                assert_eq!(
                    provisional_request_kind(older_works, exchange_works, exchange_used),
                    kind
                );
            }
        }
        assert!(provisional_refuses_older_request(true));
        assert!(!provisional_refuses_older_request(false));
    }
}
