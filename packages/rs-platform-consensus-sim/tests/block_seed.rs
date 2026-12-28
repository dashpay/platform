//! The seed of a block, held against the test vectors that all implementations share.

use platform_consensus::{
    block_seed_sign_item, BlockId, BlockSeed, Bls, PartSetHeader, SignatureScheme, Validator,
    ValidatorSet, VALIDATOR_POWER,
};
use serde_json::Value;

fn vectors() -> Vec<Value> {
    let file: Value = serde_json::from_str(include_str!("fixtures/seed-v1.json")).expect("JSON");
    file["vectors"].as_array().expect("some vectors").clone()
}

fn bytes(value: &Value) -> Vec<u8> {
    hex::decode(value.as_str().expect("a text")).expect("hexadecimal digits")
}

fn array<const N: usize>(value: &Value) -> [u8; N] {
    bytes(value).try_into().expect("another length")
}

fn validators(vector: &Value) -> ValidatorSet {
    let shares = vector["shares"].as_array().expect("some shares");
    let member = |share: &Value| Validator {
        pro_tx_hash: array(&share["pro_tx_hash"]),
        public_key: Some(bytes(&share["public_key"])),
        voting_power: VALIDATOR_POWER,
        node_address: String::new(),
        only_votes: false,
    };
    ValidatorSet {
        validators: shares.iter().map(member).collect(),
        threshold_public_key: bytes(&vector["quorum_public_key"]),
        quorum_hash: array(&vector["quorum_hash"]),
        quorum_type: vector["quorum_type"].as_u64().expect("a type") as u8,
        voting_power_threshold: 0,
        has_public_keys: true,
    }
}

#[test]
fn should_sign_and_recover_what_every_implementation_does() {
    let vectors = vectors();
    assert_eq!(vectors.len(), 3);
    for vector in &vectors {
        let name = vector["name"].as_str().expect("a name");
        let chain_id = vector["chain_id"].as_str().expect("a name");
        let height = vector["height"].as_i64().expect("a height");
        let validators = validators(vector);
        let item = block_seed_sign_item(chain_id, height, &array(&vector["block_id_hash"]));
        assert_eq!(item.request_id, array(&vector["request_id"]), "{name}");
        let sign_hash = validators.sign_hash(&item);
        assert_eq!(sign_hash, array(&vector["sign_hash"]), "{name}");
        let shares: Vec<([u8; 32], [u8; 96])> = vector["shares"]
            .as_array()
            .expect("some shares")
            .iter()
            .map(|share| (array(&share["pro_tx_hash"]), array(&share["signature"])))
            .collect();
        for (member, (_, signature)) in validators.validators.iter().zip(&shares) {
            let key = member.public_key.as_deref().expect("a key");
            assert!(Bls.verify(key, &sign_hash, signature), "{name}");
        }
        let seed: [u8; 96] = array(&vector["seed"]);
        let threshold = vector["threshold"].as_u64().expect("a number") as usize;
        // Whichever members sign, the seed is the same.
        for start in 0..shares.len() {
            let some: Vec<_> = (0..threshold)
                .map(|offset| shares[(start + offset) % shares.len()])
                .collect();
            assert_eq!(Bls.recover_signature(&some), Ok(seed), "{name}");
        }
        let key = &validators.threshold_public_key;
        assert!(Bls.verify(key, &sign_hash, &seed), "{name}");
        for refused in vector["refused_seeds"].as_array().expect("some seeds") {
            assert!(!Bls.verify(key, &sign_hash, &bytes(refused)), "{name}");
        }

        let Some(block_hash) = vector.get("block_hash") else {
            continue;
        };
        let block_id = BlockId {
            hash: bytes(block_hash),
            part_set_header: PartSetHeader {
                total: vector["parts_total"].as_u64().expect("a number") as u32,
                hash: bytes(&vector["parts_hash"]),
            },
            // The seed does not depend on it.
            state_id: vec![9; 32],
        };
        assert_eq!(BlockSeed::sign_item(chain_id, height, &block_id), item);
        let recover =
            |shares| BlockSeed::recover(&Bls, chain_id, height, &block_id, &validators, shares);
        let expected = BlockSeed {
            height,
            signature: seed,
        };
        assert_eq!(recover(&shares[..threshold]), Ok(expected.clone()));
        assert!(recover(&shares[..threshold - 1]).is_err());
        // A share of another member gives a signature, but not the seed.
        let mut mixed = shares[..threshold].to_vec();
        mixed[0].1 = shares[1].1;
        let of_mixed = Bls.recover_signature(&mixed);
        assert!(of_mixed.is_ok_and(|signature| signature != seed), "{name}");
        assert!(recover(&mixed).is_err());
        let another = BlockSeed {
            height: height + 1,
            ..expected.clone()
        };
        let verify = |seed: &BlockSeed| seed.verify(&Bls, chain_id, &block_id, &validators);
        assert_eq!(verify(&expected), Ok(()));
        assert!(verify(&another).is_err());
    }
}
