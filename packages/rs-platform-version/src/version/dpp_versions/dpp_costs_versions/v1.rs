use crate::version::dpp_versions::dpp_costs_versions::DPPCostsVersions;

pub const DPP_COSTS_VERSIONS_V1: DPPCostsVersions = DPPCostsVersions {
    signature_verify: 0,
    // In place: every protocol version selects this table. Generation 0 charges the proof of
    // possession of an added key what `signature_verify` charges for its key type, which is
    // what protocol versions 1 to 15 charged before the selector existed. It differs only for
    // an ML_DSA_65_HASH256 or ML_DSA_65_ECDSA_P384_HASH256 key, and no key of those types exists
    // before protocol version 16.
    proof_of_possession_verify: 0,
};
