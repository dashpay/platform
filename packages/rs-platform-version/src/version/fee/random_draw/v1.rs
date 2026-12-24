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
/// A seed holds the next block back by an estimated 0.5 to 0.8 seconds. Forcing that on a block
/// costs what ordinary transitions filling 0.8 seconds of it would pay: 800,000 microseconds at
/// 1,000 credits, 800,000,000 credits (0.008 DASH).
pub const FEE_RANDOM_DRAW_VERSION1: FeeRandomDrawVersion = FeeRandomDrawVersion {
    draw_processing_per_work: 250_000,
    seed_price: 800_000_000,
};
