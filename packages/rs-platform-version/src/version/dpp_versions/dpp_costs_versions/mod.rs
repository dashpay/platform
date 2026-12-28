use versioned_feature_core::FeatureVersion;

pub mod v1;

#[derive(Clone, Debug, Default)]
pub struct DPPCostsVersions {
    pub signature_verify: FeatureVersion,
    /// The cost of checking the proof of possession of a key being added to an identity
    /// (`KeyType::proof_of_possession_verify_cost`). Generation 0 charges what
    /// `signature_verify` charges for the key type, as before the two were told apart, except
    /// for an ML_DSA_65_HASH256 or ML_DSA_65_ECDSA_P384_HASH256 key, which is added without a
    /// signature and is charged nothing. No key of those types exists before protocol version
    /// 16, so generation 0 gives every earlier version the charge it had.
    pub proof_of_possession_verify: FeatureVersion,
}
