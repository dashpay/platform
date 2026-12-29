use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;

use crate::identity::{IdentityPublicKey, KeyCount, KeyID, KeyType, Purpose, SecurityLevel};
use crate::version::PlatformVersion;
use crate::ProtocolError;

use crate::identity::contract_bounds::ContractBounds;
use dashcore::Network;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

pub type UsedKeyMatrix = Vec<bool>;

impl IdentityPublicKey {
    pub fn random_key(id: KeyID, seed: Option<u64>, platform_version: &PlatformVersion) -> Self {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_key_with_rng(id, &mut rng, None, platform_version).unwrap()
    }

    pub fn random_keys(
        first_id: KeyID,
        count: KeyCount,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Vec<Self> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        let end_id = first_id + count;
        (first_id..end_id)
            .map(|key_id| {
                Self::random_key_with_rng(key_id, &mut rng, None, platform_version).unwrap()
            })
            .collect()
    }

    pub fn random_authentication_key(
        key_id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Self {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_authentication_key_with_rng(key_id, &mut rng, None, platform_version).unwrap()
    }

    pub fn random_authentication_keys(
        first_id: KeyID,
        count: KeyCount,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Vec<Self> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        let end_id = first_id + count;
        (first_id..end_id)
            .map(|key_id| {
                Self::random_authentication_key_with_rng(key_id, &mut rng, None, platform_version)
                    .unwrap()
            })
            .collect()
    }

    /// Generates a random authentication key based on the platform version.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `rng`: A mutable reference to a random number generator of type `StdRng`.
    /// * `used_key_matrix`: An optional tuple that contains the count of keys that have already been used
    ///   and a mutable reference to a matrix (or vector) that tracks which keys have been used.
    /// * `platform_version`: The platform version which determines the structure of the identity key.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>`: If successful, returns an instance of `Self`.
    ///   In case of an error, it returns a `ProtocolError`.
    ///
    /// # Errors
    ///
    /// * `ProtocolError::PublicKeyGenerationError`: This error is returned if too many keys have already been created.
    /// * `ProtocolError::UnknownVersionMismatch`: This error is returned if the provided platform version is not recognized.
    ///
    pub fn random_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        used_key_matrix: Option<(KeyCount, &mut UsedKeyMatrix)>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => Ok(IdentityPublicKeyV0::random_authentication_key_with_rng(
                id,
                rng,
                used_key_matrix,
                platform_version,
            )?
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_authentication_key_with_rng".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random authentication key and its corresponding private key based on the platform version.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `seed`: A seed that will create a random number generator `StdRng`.
    /// * `used_key_matrix`: An optional tuple that contains the count of keys that have already been used
    ///   and a mutable reference to a matrix (or vector) that tracks which keys have been used.
    /// * `platform_version`: The platform version which determines the structure of the identity key.
    ///
    /// # Returns
    ///
    /// * `Result<(Self, Vec<u8>), ProtocolError>`: If successful, returns an instance of `Self` and the private key as `Vec<u8>`.
    ///   In case of an error, it returns a `ProtocolError`.
    ///
    /// # Errors
    ///
    /// * `ProtocolError::PublicKeyGenerationError`: This error is returned if too many keys have already been created.
    /// * `ProtocolError::UnknownVersionMismatch`: This error is returned if the provided platform version is not recognized.
    ///
    pub fn random_authentication_key_with_private_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_authentication_key_with_private_key_with_rng(
            id,
            &mut rng,
            None,
            platform_version,
        )
    }

    /// Generates a random authentication key and its corresponding private key based on the platform version.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `rng`: A mutable reference to a random number generator of type `StdRng`.
    /// * `used_key_matrix`: An optional tuple that contains the count of keys that have already been used
    ///   and a mutable reference to a matrix (or vector) that tracks which keys have been used.
    /// * `platform_version`: The platform version which determines the structure of the identity key.
    ///
    /// # Returns
    ///
    /// * `Result<(Self, Vec<u8>), ProtocolError>`: If successful, returns an instance of `Self` and the private key as `Vec<u8>`.
    ///   In case of an error, it returns a `ProtocolError`.
    ///
    /// # Errors
    ///
    /// * `ProtocolError::PublicKeyGenerationError`: This error is returned if too many keys have already been created.
    /// * `ProtocolError::UnknownVersionMismatch`: This error is returned if the provided platform version is not recognized.
    ///
    pub fn random_authentication_key_with_private_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        used_key_matrix: Option<(KeyCount, &mut UsedKeyMatrix)>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => IdentityPublicKeyV0::random_authentication_key_with_private_key_with_rng(
                id,
                rng,
                used_key_matrix,
                platform_version,
            )
            .map(|(key, private_key)| (key.into(), private_key)),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_authentication_key_with_private_key_with_rng"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random key based on the platform version.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `rng`: A mutable reference to a random number generator of type `StdRng`.
    /// * `used_key_matrix`: An optional tuple that contains the count of keys that have already been used
    ///   and a mutable reference to a matrix (or vector) that tracks which keys have been used.
    /// * `platform_version`: The platform version which determines the structure of the identity key.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>`: If successful, returns an instance of `Self`.
    ///   In case of an error, it returns a `ProtocolError`.
    ///
    /// # Errors
    ///
    /// * `ProtocolError::PublicKeyGenerationError`: This error is returned if too many keys have already been created.
    /// * `ProtocolError::UnknownVersionMismatch`: This error is returned if the provided platform version is not recognized.
    ///
    pub fn random_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        used_key_matrix: Option<(KeyCount, &mut UsedKeyMatrix)>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => Ok(IdentityPublicKeyV0::random_key_with_rng(
                id,
                rng,
                used_key_matrix,
                platform_version,
            )?
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_key_with_rng".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random key based on the platform version.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `rng`: A mutable reference to a random number generator of type `StdRng`.
    /// * `used_key_matrix`: An optional tuple that contains the count of keys that have already been used
    ///   and a mutable reference to a matrix (or vector) that tracks which keys have been used.
    /// * `platform_version`: The platform version which determines the structure of the identity key.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>`: If successful, returns an instance of `Self`.
    ///   In case of an error, it returns a `ProtocolError`.
    ///
    /// # Errors
    ///
    /// * `ProtocolError::PublicKeyGenerationError`: This error is returned if too many keys have already been created.
    /// * `ProtocolError::UnknownVersionMismatch`: This error is returned if the provided platform version is not recognized.
    ///
    pub fn random_key_with_known_attributes(
        id: KeyID,
        rng: &mut StdRng,
        purpose: Purpose,
        security_level: SecurityLevel,
        key_type: KeyType,
        contract_bounds: Option<ContractBounds>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => {
                let (key, private_key) = IdentityPublicKeyV0::random_key_with_known_attributes(
                    id,
                    rng,
                    purpose,
                    security_level,
                    key_type,
                    contract_bounds,
                    platform_version,
                )?;
                Ok((key.into(), private_key))
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_key_with_known_attributes".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random ECDSA master authentication public key along with its corresponding private key.
    ///
    /// This method constructs a random ECDSA (using the secp256k1 curve) master authentication public key
    /// and returns both the public key and its corresponding private key.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `rng`: A mutable reference to the random number generator.
    ///
    /// # Returns
    ///
    /// * `(Self, Vec<u8>)`: A tuple where the first element is an instance of the `IdentityPublicKey` struct,
    ///   and the second element is the corresponding private key.
    ///
    pub fn random_ecdsa_master_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => {
                let (key, private_key) =
                    IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
                        id,
                        rng,
                        platform_version,
                    )?;
                Ok((key.into(), private_key))
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    pub fn random_voting_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => {
                let (key, private_key) =
                    IdentityPublicKeyV0::random_voting_key_with_rng(id, rng, platform_version)?;
                Ok((key.into(), private_key))
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_voting_key_with_rng".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random ECDSA master-level authentication public key along with its corresponding private key.
    ///
    /// This method constructs a random ECDSA (using the secp256k1 curve) high-level authentication public key
    /// and returns both the public key and its corresponding private key.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `seed`: A seed that will create a random number generator `StdRng`.
    ///
    /// # Returns
    ///
    /// * `(Self, Vec<u8>)`: A tuple where the first element is an instance of the `IdentityPublicKey` struct,
    ///   and the second element is the corresponding private key.
    ///
    pub fn random_ecdsa_master_authentication_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_ecdsa_master_authentication_key_with_rng(id, &mut rng, platform_version)
    }

    /// Generates a random ECDSA critical-level authentication public key along with its corresponding private key.
    ///
    /// This method constructs a random ECDSA (using the secp256k1 curve) high-level authentication public key
    /// and returns both the public key and its corresponding private key.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `seed`: A seed that will create a random number generator `StdRng`.
    ///
    /// # Returns
    ///
    /// * `(Self, Vec<u8>)`: A tuple where the first element is an instance of the `IdentityPublicKey` struct,
    ///   and the second element is the corresponding private key.
    ///
    pub fn random_ecdsa_critical_level_authentication_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_ecdsa_critical_level_authentication_key_with_rng(
            id,
            &mut rng,
            platform_version,
        )
    }

    /// Generates a random ECDSA high-level authentication public key along with its corresponding private key.
    ///
    /// This method constructs a random ECDSA (using the secp256k1 curve) high-level authentication public key
    /// and returns both the public key and its corresponding private key.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `rng`: A mutable reference to the random number generator.
    ///
    /// # Returns
    ///
    /// * `(Self, Vec<u8>)`: A tuple where the first element is an instance of the `IdentityPublicKey` struct,
    ///   and the second element is the corresponding private key.
    ///
    pub fn random_ecdsa_critical_level_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => {
                let (key, private_key) =
                    IdentityPublicKeyV0::random_ecdsa_critical_level_authentication_key_with_rng(
                        id,
                        rng,
                        platform_version,
                    )?;
                Ok((key.into(), private_key))
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method:
                    "IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng"
                        .to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random ECDSA critical-level authentication key for a masternode owner.
    ///
    /// This function generates a random key that can be used for owner authentication in a masternode context.
    /// The function accepts an optional seed for deterministic key generation, or uses entropy-based randomness if no seed is provided.
    ///
    /// # Parameters
    ///
    /// * `id`: The identifier (`KeyID`) for the masternode owner key.
    /// * `seed`: An optional `u64` value used to seed the random number generator. If `None`, the RNG will be seeded from entropy.
    /// * `platform_version`: A reference to the `PlatformVersion` struct, which is used to determine the correct key structure version.
    ///
    /// # Returns
    ///
    /// Returns a tuple containing the generated `IdentityPublicKey` for the masternode owner and the corresponding private key as a byte vector.
    ///
    /// # Errors
    ///
    /// Returns a `ProtocolError` if the platform version is not supported.
    pub fn random_masternode_owner_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_masternode_owner_key_with_rng(id, &mut rng, platform_version)
    }

    /// Generates a random ECDSA critical-level authentication key for a masternode owner using a custom RNG.
    ///
    /// This function generates a random key using a given random number generator (RNG). This is useful when specific control over the randomness is needed.
    ///
    /// # Parameters
    ///
    /// * `id`: The identifier (`KeyID`) for the masternode owner key.
    /// * `rng`: A mutable reference to a `StdRng` instance used to generate randomness.
    /// * `platform_version`: A reference to the `PlatformVersion` struct, which is used to determine the correct key structure version.
    ///
    /// # Returns
    ///
    /// Returns a tuple containing the generated `IdentityPublicKey` for the masternode owner and the corresponding private key as a byte vector.
    ///
    /// # Errors
    ///
    /// Returns a `ProtocolError` if the platform version is not supported.
    pub fn random_masternode_owner_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => {
                let (key, private_key) =
                    IdentityPublicKeyV0::random_owner_key_with_rng(id, rng, platform_version)?;
                Ok((key.into(), private_key))
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_masternode_owner_key_with_rng".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random ECDSA critical-level transfer key for a masternode.
    ///
    /// This function generates a random key for use in transferring ownership of a masternode. An optional seed can be provided for deterministic key generation, or entropy-based randomness is used if no seed is given.
    ///
    /// # Parameters
    ///
    /// * `id`: The identifier (`KeyID`) for the masternode transfer key.
    /// * `seed`: An optional `u64` value used to seed the random number generator. If `None`, the RNG will be seeded from entropy.
    /// * `platform_version`: A reference to the `PlatformVersion` struct, which is used to determine the correct key structure version.
    ///
    /// # Returns
    ///
    /// Returns a tuple containing the generated `IdentityPublicKey` for the masternode transfer key and the corresponding private key as a byte vector.
    ///
    /// # Errors
    ///
    /// Returns a `ProtocolError` if the platform version is not supported.
    pub fn random_masternode_transfer_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_masternode_transfer_key_with_rng(id, &mut rng, platform_version)
    }

    /// Generates a random ECDSA critical-level transfer key for a masternode using a custom RNG.
    ///
    /// This function generates a random key for masternode transfers using a given random number generator (RNG).
    ///
    /// # Parameters
    ///
    /// * `id`: The identifier (`KeyID`) for the masternode transfer key.
    /// * `rng`: A mutable reference to a `StdRng` instance used to generate randomness.
    /// * `platform_version`: A reference to the `PlatformVersion` struct, which is used to determine the correct key structure version.
    ///
    /// # Returns
    ///
    /// Returns a tuple containing the generated `IdentityPublicKey` for the masternode transfer key and the corresponding private key as a byte vector.
    ///
    /// # Errors
    ///
    /// Returns a `ProtocolError` if the platform version is not supported.
    pub fn random_masternode_transfer_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => {
                let (key, private_key) =
                    IdentityPublicKeyV0::random_masternode_transfer_key_with_rng(
                        id,
                        rng,
                        platform_version,
                    )?;
                Ok((key.into(), private_key))
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_masternode_transfer_key_with_rng".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Generates a random ECDSA high-level authentication public key along with its corresponding private key.
    ///
    /// This method constructs a random ECDSA (using the secp256k1 curve) high-level authentication public key
    /// and returns both the public key and its corresponding private key.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `seed`: A seed that will create a random number generator `StdRng`.
    ///
    /// # Returns
    ///
    /// * `(Self, Vec<u8>)`: A tuple where the first element is an instance of the `IdentityPublicKey` struct,
    ///   and the second element is the corresponding private key.
    ///
    pub fn random_ecdsa_high_level_authentication_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_ecdsa_high_level_authentication_key_with_rng(id, &mut rng, platform_version)
    }

    /// Generates a random ECDSA high-level authentication public key along with its corresponding private key.
    ///
    /// This method constructs a random ECDSA (using the secp256k1 curve) high-level authentication public key
    /// and returns both the public key and its corresponding private key.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `rng`: A mutable reference to the random number generator.
    ///
    /// # Returns
    ///
    /// * `(Self, Vec<u8>)`: A tuple where the first element is an instance of the `IdentityPublicKey` struct,
    ///   and the second element is the corresponding private key.
    ///
    pub fn random_ecdsa_high_level_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => {
                let (key, private_key) =
                    IdentityPublicKeyV0::random_ecdsa_high_level_authentication_key_with_rng(
                        id,
                        rng,
                        platform_version,
                    )?;
                Ok((key.into(), private_key))
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_ecdsa_high_level_authentication_key_with_rng"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Whether `platform_version` refuses a new key of a classical type, one a quantum computer
    /// breaks, outside the exceptions of key structure validation 2 (from protocol version 16).
    /// The `random_addable_*` helpers read it to give a key the version lets a transition add.
    pub fn new_classical_keys_are_refused(platform_version: &PlatformVersion) -> bool {
        platform_version
            .dpp
            .state_transition_method_versions
            .public_key_in_creation_methods
            .validate_identity_public_keys_structure
            >= 2
    }

    /// [`Self::random_key_with_known_attributes`] for a key of any type, its private key being of
    /// the size the type has ([`KeyType::private_key_size`]).
    ///
    /// A private key that is not 32 bytes is expanded from 32 bytes drawn from `rng`, as many as a
    /// post-quantum key of 32 bytes draws, so the type of a key does not change what a caller
    /// draws after it.
    pub fn random_key_with_private_key_bytes(
        id: KeyID,
        rng: &mut StdRng,
        purpose: Purpose,
        security_level: SecurityLevel,
        key_type: KeyType,
        contract_bounds: Option<ContractBounds>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, Vec<u8>), ProtocolError> {
        if key_type.private_key_size() == 32 {
            return Self::random_key_with_known_attributes(
                id,
                rng,
                purpose,
                security_level,
                key_type,
                contract_bounds,
                platform_version,
            )
            .map(|(key, private_key)| (key, private_key.to_vec()));
        }
        // Refused before anything is drawn, as `random_key_with_known_attributes` refuses it.
        let structure_version = platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version;
        if structure_version != 0 {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::random_key_with_private_key_bytes".to_string(),
                known_versions: vec![0],
                received: structure_version,
            });
        }
        let mut seed = [0u8; 32];
        rng.fill(&mut seed);
        let mut key_rng = StdRng::from_seed(seed);
        // Nearly every string of 48 bytes is a P-384 scalar and every seed is a key, so the first
        // draw is a private key. A type that takes none of them gives its own error.
        let mut draws_left = 16;
        let (private_key, data) = loop {
            let mut private_key = vec![0u8; key_type.private_key_size()];
            key_rng.fill(private_key.as_mut_slice());
            draws_left -= 1;
            // Key data is the same on every network.
            match key_type.public_key_data_from_private_key_slice(&private_key, Network::Mainnet) {
                Ok(data) => break (private_key, data),
                Err(error) if draws_left == 0 => return Err(error),
                Err(_) => {}
            }
        };
        let key = IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            contract_bounds,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        };
        Ok((key.into(), private_key))
    }

    /// A random authentication key at `security_level` that a transition may add at
    /// `platform_version`, and its private key: an ECDSA_SECP256K1 key before the version holds
    /// new classical keys to exceptions ([`Self::new_classical_keys_are_refused`]). From it, a
    /// post-quantum key, as a wallet registers: an ML_DSA_65_ECDSA_P384 key at MASTER, whose
    /// private key is 80 bytes, and an ML_DSA_65 key at every other level, whose private key is
    /// its 32 byte seed.
    pub fn random_addable_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        security_level: SecurityLevel,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, Vec<u8>), ProtocolError> {
        let key_type = if !Self::new_classical_keys_are_refused(platform_version) {
            KeyType::ECDSA_SECP256K1
        } else if security_level == SecurityLevel::MASTER {
            KeyType::ML_DSA_65_ECDSA_P384
        } else {
            KeyType::ML_DSA_65
        };
        Self::random_key_with_private_key_bytes(
            id,
            rng,
            Purpose::AUTHENTICATION,
            security_level,
            key_type,
            None,
            platform_version,
        )
    }

    /// [`Self::random_addable_authentication_key_with_rng`] for a MASTER key.
    pub fn random_addable_master_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, Vec<u8>), ProtocolError> {
        Self::random_addable_authentication_key_with_rng(
            id,
            rng,
            SecurityLevel::MASTER,
            platform_version,
        )
    }

    /// [`Self::random_addable_authentication_key_with_rng`] for a CRITICAL key.
    pub fn random_addable_critical_level_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, Vec<u8>), ProtocolError> {
        Self::random_addable_authentication_key_with_rng(
            id,
            rng,
            SecurityLevel::CRITICAL,
            platform_version,
        )
    }

    /// [`Self::random_addable_authentication_key_with_rng`] for a HIGH key.
    pub fn random_addable_high_level_authentication_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, Vec<u8>), ProtocolError> {
        Self::random_addable_authentication_key_with_rng(
            id,
            rng,
            SecurityLevel::HIGH,
            platform_version,
        )
    }

    /// A random MASTER authentication key a transition may add at `platform_version`; see
    /// [`Self::random_addable_authentication_key_with_rng`].
    pub fn random_addable_master_authentication_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, Vec<u8>), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_addable_authentication_key_with_rng(
            id,
            &mut rng,
            SecurityLevel::MASTER,
            platform_version,
        )
    }

    /// A random CRITICAL authentication key a transition may add at `platform_version`; see
    /// [`Self::random_addable_authentication_key_with_rng`].
    pub fn random_addable_critical_level_authentication_key(
        id: KeyID,
        seed: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, Vec<u8>), ProtocolError> {
        let mut rng = match seed {
            None => StdRng::from_entropy(),
            Some(seed_value) => StdRng::seed_from_u64(seed_value),
        };
        Self::random_addable_authentication_key_with_rng(
            id,
            &mut rng,
            SecurityLevel::CRITICAL,
            platform_version,
        )
    }

    /// A random hash key for `purpose` at `security_level` that a transition may add at
    /// `platform_version`: an ECDSA_HASH160 key where that version lets one be added, an
    /// ML_DSA_65_HASH256 key where it does not. Neither carries a proof of possession.
    pub fn random_addable_hash_key_with_rng(
        id: KeyID,
        rng: &mut StdRng,
        purpose: Purpose,
        security_level: SecurityLevel,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, [u8; 32]), ProtocolError> {
        let key_type = if Self::new_classical_keys_are_refused(platform_version) {
            KeyType::ML_DSA_65_HASH256
        } else {
            KeyType::ECDSA_HASH160
        };
        Self::random_key_with_known_attributes(
            id,
            rng,
            purpose,
            security_level,
            key_type,
            None,
            platform_version,
        )
    }

    pub fn random_authentication_keys_with_rng(
        key_count: KeyCount,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Self>, ProtocolError> {
        let mut used_key_matrix = [false; 16].to_vec();
        (0..key_count)
            .map(|i| {
                Self::random_authentication_key_with_rng(
                    i,
                    rng,
                    Some((i, &mut used_key_matrix)),
                    platform_version,
                )
            })
            .collect()
    }

    pub fn random_authentication_keys_with_private_keys_with_rng(
        start_id: KeyID,
        key_count: KeyCount,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<(Self, [u8; 32])>, ProtocolError> {
        (start_id..(start_id + key_count))
            .map(|i| {
                Self::random_authentication_key_with_private_key_with_rng(
                    i,
                    rng,
                    None,
                    platform_version,
                )
            })
            .collect()
    }

    pub fn main_keys_with_random_authentication_keys_with_private_keys_with_rng(
        key_count: KeyCount,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<(Self, [u8; 32])>, ProtocolError> {
        if key_count < 2 {
            return Err(ProtocolError::PublicKeyGenerationError(
                "at least 2 keys must be created".to_string(),
            ));
        }
        //create a master and a high level key
        let mut main_keys = if key_count == 2 {
            vec![
                Self::random_ecdsa_master_authentication_key_with_rng(0, rng, platform_version)?,
                Self::random_ecdsa_high_level_authentication_key_with_rng(
                    1,
                    rng,
                    platform_version,
                )?,
            ]
        } else {
            vec![
                Self::random_ecdsa_master_authentication_key_with_rng(0, rng, platform_version)?,
                Self::random_ecdsa_critical_level_authentication_key_with_rng(
                    1,
                    rng,
                    platform_version,
                )?,
                Self::random_ecdsa_high_level_authentication_key_with_rng(
                    2,
                    rng,
                    platform_version,
                )?,
            ]
        };
        let mut used_key_matrix = [false; 16].to_vec();
        used_key_matrix[0] = true;
        used_key_matrix[1] = true;
        used_key_matrix[2] = true;
        used_key_matrix[4] = true; //also a master key
        used_key_matrix[8] = true; //also a master key
        used_key_matrix[12] = true; //also a master key
        main_keys.extend((3..key_count).map(|i| {
            Self::random_authentication_key_with_private_key_with_rng(
                i,
                rng,
                Some((i, &mut used_key_matrix)),
                platform_version,
            )
            .unwrap()
        }));
        Ok(main_keys)
    }

    pub fn random_unique_keys_with_rng(
        key_count: KeyCount,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Self>, ProtocolError> {
        let mut keys = [false; 64].to_vec();
        (0..key_count)
            .map(|i| Self::random_key_with_rng(i, rng, Some((i, &mut keys)), platform_version))
            .collect()
    }

    pub fn random_keys_with_rng(
        key_count: KeyCount,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Vec<Self> {
        (0..key_count)
            .map(|i| Self::random_key_with_rng(i, rng, None, platform_version).unwrap())
            .collect()
    }
}
