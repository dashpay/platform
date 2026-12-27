use crate::version::fee::random_draw::FeeRandomDrawVersion;

/// Introduced with protocol version 17 (5.3), the first version whose documents draw values at
/// random; every fee schedule references it, and none before 17 reads it. Both amounts are
/// provisional.
///
/// Processor time is priced at 1,000 credits a microsecond, the rate of the signature schedule:
/// an ECDSA_SECP256K1 check costs 15,000 credits and takes 14 to 16 microseconds.
///
/// A unit of draw work, a value or an entry it takes in an index, runs about a million
/// instructions. It took 77 to 212 microseconds on a Zen 5 core, the most with 20,000 documents
/// stored, and is priced at 250: 250,000 credits.
///
/// A seed holds the next block back until the quorum has made it: 0.23 seconds in the median and
/// 0.33 at most with 100 members, and up to 0.42 with 33 of them silent. These delays come from a
/// simulation, no network of that size has measured them. The last one at the same rate,
/// rounded up, is 425,000,000 credits (0.00425 DASH). That is a floor: it prices one processor
/// for that time, while the whole chain waits.
pub const FEE_RANDOM_DRAW_VERSION1: FeeRandomDrawVersion = FeeRandomDrawVersion {
    draw_processing_per_work: 250_000,
    seed_price: 425_000_000,
};
