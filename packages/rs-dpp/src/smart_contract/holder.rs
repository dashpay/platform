use super::derived_id;
use dashvm_abi::MAIN_BUCKET;
use platform_value::Identifier;

const HOLDER_DOMAIN: &[u8] = b"dash platform contract token holder";

/// The id a contract's bucket holds tokens under, in the same ledger identities hold theirs in.
///
/// The main bucket holds them under the contract's own id, so a wallet that knows the contract
/// knows where its tokens are. Any other bucket has an id of its own.
pub fn token_holder_id(contract_id: Identifier, bucket: &str) -> Identifier {
    if bucket == MAIN_BUCKET {
        contract_id
    } else {
        derived_id(HOLDER_DOMAIN, &[contract_id.as_slice(), bucket.as_bytes()]).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_hold_the_tokens_of_each_bucket_under_an_id_of_its_own() {
        let contract_id = Identifier::new([7; 32]);
        let other_contract_id = Identifier::new([8; 32]);

        assert_eq!(token_holder_id(contract_id, MAIN_BUCKET), contract_id);
        let fees = token_holder_id(contract_id, "fees");
        assert_ne!(fees, contract_id);
        assert_ne!(fees, token_holder_id(contract_id, "fee"));
        assert_ne!(fees, token_holder_id(other_contract_id, "fees"));
    }
}
