// An ML_DSA_65_HASH256 identity key (FIPS 204, ML-DSA-65). The private key is the 32 byte
// seed of 0x2a bytes; the key data is the SHA-256 of the 1,952 byte public key that seed
// expands into (dpp's `KeyType::ML_DSA_65_HASH256.public_key_data_from_private_key_data`).
export const mlDsa65Hash256SeedHex = '2a'.repeat(32);
export const mlDsa65Hash256KeyDataHex = 'b7acce2ddb11f8cc1aa46e2bafac6eacfa2b732ef192bd636ad8d3a56d649c66';
