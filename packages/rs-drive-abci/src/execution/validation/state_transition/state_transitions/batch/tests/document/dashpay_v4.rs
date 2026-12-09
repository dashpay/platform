//! The Platform address a DashPay profile publishes from protocol version 16
//! (DashPay v4), where no state transition credits a `P2pkh` or a `P2sh` Platform
//! address any more.
//!
//! - `platformPaymentAddress` is 33 bytes, a post-quantum address in storage form:
//!   type byte 0x02 (`P2pqkh`) or 0x03 (`P2pqsh`), then the 32-byte hash. Another
//!   type byte is refused by the `platformPaymentAddressType` rule (10422), and a
//!   value of another size by the property's schema (10101).
//! - `legacyPlatformPaymentAddress` is the 21-byte address of the two earlier
//!   types, at the position DashPay v3 has it under the name
//!   `platformPaymentAddress`: a profile stored before protocol version 16 reads
//!   back with it, and the `legacyPlatformPaymentAddressAbsent` rule refuses a
//!   create or a replace that carries it (10422).
//! - The address is optional: a profile is created without it, and a replace adds
//!   it, changes it and removes it.

use super::dashpay_v3::dashpay_v3_tests::{paid_error, Fixture};
use super::*;

mod dashpay_v4_tests {
    use super::*;
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::basic::BasicError;

    /// A post-quantum Platform address in storage form whose type byte is `type_byte`.
    fn platform_address(type_byte: u8) -> Value {
        let mut address = vec![type_byte];
        address.extend([7u8; 32]);
        Value::Bytes(address)
    }

    /// An address of 21 bytes, a type byte and a 20-byte hash: the form of a Core address, and
    /// of a Platform address of one of the two earlier types, as DashPay v3 stores it.
    fn address_of_21_bytes(type_byte: u8) -> Value {
        let mut address = vec![type_byte];
        address.extend([7u8; 20]);
        Value::Bytes(address)
    }

    fn is_broken_rule(error: &ConsensusError, rule: &str) -> bool {
        matches!(
            error,
            ConsensusError::BasicError(BasicError::DocumentPropertyConstraintViolatedError(e))
                if e.document_type_name() == "profile" && e.constraint() == rule
        )
    }

    /// The two type bytes the rule admits are the storage type bytes of the two address types
    /// a state transition credits from protocol version 16.
    #[test]
    fn should_admit_the_storage_form_of_the_two_post_quantum_address_types() {
        assert_eq!(
            Value::Bytes(PlatformAddress::P2pqkh([7; 32]).to_bytes()),
            platform_address(2)
        );
        assert_eq!(
            Value::Bytes(PlatformAddress::P2pqsh([7; 32]).to_bytes()),
            platform_address(3)
        );
    }

    #[tokio::test]
    async fn should_create_and_replace_a_profile_with_a_post_quantum_platform_address() {
        let fixture = Fixture::latest();
        assert!(fixture.platform_version.protocol_version >= 16);

        let (mut document, entropy) = fixture.profile(2);
        document.set("platformPaymentAddress", platform_address(2));
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, 2)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a profile with a P2pqkh address"
        );

        document.increment_revision().expect("expected a revision");
        document.set("platformPaymentAddress", platform_address(3));
        assert_matches!(
            fixture.replace("profile", document.clone(), 3).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a replace changing the address to a P2pqsh one"
        );

        document.increment_revision().expect("expected a revision");
        document
            .remove("platformPaymentAddress")
            .expect("expected the profile to have the address");
        assert_matches!(
            fixture.replace("profile", document.clone(), 4).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a replace removing the address"
        );

        document.increment_revision().expect("expected a revision");
        document.set("platformPaymentAddress", platform_address(2));
        assert_matches!(
            fixture.replace("profile", document, 5).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a replace adding the address again"
        );
    }

    #[tokio::test]
    async fn should_create_a_profile_without_a_platform_address() {
        let fixture = Fixture::latest();
        let (mut document, entropy) = fixture.profile(2);
        document
            .remove("platformPaymentAddress")
            .expect("expected the profile to have the address");
        assert_matches!(
            fixture.create("profile", document, entropy, 2).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// 0x00 and 0x01 are the types that can no longer be credited, 0x04 is no address type,
    /// and a byte left out of a rule reads as 0: the rule holds only for 2 and 3.
    #[tokio::test]
    async fn should_refuse_a_platform_address_of_another_type_on_create_and_replace() {
        const OTHER_TYPES: [u8; 4] = [0x00, 0x01, 0x04, 0xff];
        let fixture = Fixture::latest();

        // a refused write is paid for and uses its nonce, so each write takes the next one
        let mut nonce = 2;
        for type_byte in OTHER_TYPES {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set("platformPaymentAddress", platform_address(type_byte));
            let error = paid_error(fixture.create("profile", document, entropy, nonce).await);
            assert!(
                is_broken_rule(&error, "platformPaymentAddressType"),
                "a create with type byte {type_byte:#04x}: {error:?}"
            );
            nonce += 1;
        }

        let (mut document, entropy) = fixture.profile(nonce);
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, nonce)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        for type_byte in OTHER_TYPES {
            nonce += 1;
            document.set("platformPaymentAddress", platform_address(type_byte));
            let error = paid_error(fixture.replace("profile", document.clone(), nonce).await);
            assert!(
                is_broken_rule(&error, "platformPaymentAddressType"),
                "a replace with type byte {type_byte:#04x}: {error:?}"
            );
        }
    }

    /// The Core address is as DashPay v3 has it: 21 bytes whose type byte is 0x00 or 0x01, and
    /// optional. The type bytes of the post-quantum Platform addresses are not Core's.
    #[tokio::test]
    async fn should_hold_the_core_payment_address_to_its_two_types_as_before() {
        let fixture = Fixture::latest();

        let mut nonce = 2;
        for type_byte in [0x02, 0x03, 0xff] {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set("corePaymentAddress", address_of_21_bytes(type_byte));
            let error = paid_error(fixture.create("profile", document, entropy, nonce).await);
            assert!(
                is_broken_rule(&error, "corePaymentAddressType"),
                "a create with Core type byte {type_byte:#04x}: {error:?}"
            );
            nonce += 1;
        }

        let (mut document, entropy) = fixture.profile(nonce);
        document.set("corePaymentAddress", address_of_21_bytes(0x00));
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, nonce)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        document.set("corePaymentAddress", address_of_21_bytes(0x01));
        assert_matches!(
            fixture
                .replace("profile", document.clone(), nonce + 1)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        document
            .remove("corePaymentAddress")
            .expect("expected the profile to have the Core address");
        assert_matches!(
            fixture.replace("profile", document, nonce + 2).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// The 21 bytes DashPay v3 takes under this name are not the size of the property.
    #[tokio::test]
    async fn should_refuse_a_platform_address_of_the_earlier_size() {
        let fixture = Fixture::latest();
        for (nonce, type_byte) in (2..).zip([0x01, 0x02]) {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set("platformPaymentAddress", address_of_21_bytes(type_byte));
            assert_matches!(
                paid_error(fixture.create("profile", document, entropy, nonce).await),
                ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                "21 bytes with type byte {type_byte:#04x}"
            );
        }
    }

    /// The address of the two earlier types is read from the profiles stored before protocol
    /// version 16 and never written again, whatever its type byte, next to a post-quantum
    /// address or by itself.
    #[tokio::test]
    async fn should_refuse_a_profile_that_carries_the_legacy_platform_address() {
        let fixture = Fixture::latest();

        let mut nonce = 2;
        for (type_byte, with_post_quantum_address) in
            [(0x00, true), (0x01, true), (0x01, false), (0x02, true)]
        {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set(
                "legacyPlatformPaymentAddress",
                address_of_21_bytes(type_byte),
            );
            if !with_post_quantum_address {
                document
                    .remove("platformPaymentAddress")
                    .expect("expected the profile to have the address");
            }
            let error = paid_error(fixture.create("profile", document, entropy, nonce).await);
            assert!(
                is_broken_rule(&error, "legacyPlatformPaymentAddressAbsent"),
                "a create with a legacy address of type byte {type_byte:#04x}: {error:?}"
            );
            nonce += 1;
        }

        let (mut document, entropy) = fixture.profile(nonce);
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, nonce)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        document.set("legacyPlatformPaymentAddress", address_of_21_bytes(0x01));
        let error = paid_error(fixture.replace("profile", document, nonce + 1).await);
        assert!(
            is_broken_rule(&error, "legacyPlatformPaymentAddressAbsent"),
            "{error:?}"
        );
    }
}
