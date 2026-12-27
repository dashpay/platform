use crate::identity::IdentityPublicKey;
use crate::state_transition::StateTransitionSigningOptions;
use crate::tokens::token_payment_info::TokenPaymentInfo;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

mod v0;

impl TokenPaymentInfo {
    /// Checks that `identity_public_key` may sign a document action paid with this payment info.
    /// Consensus decides it from the key stored in state; asking here saves the round trip, as
    /// the other checks of a signing key do.
    ///
    /// # Parameters
    ///
    /// - `data_contract_id`: the contract of the document acted on.
    /// - `identity_public_key`: the key the document action is about to be signed with.
    /// - `options`: `allow_signing_with_any_security_level` leaves the security level out.
    /// - `platform_version`: the version of the network the action is signed for. Before
    ///   protocol version 16 a payment asks nothing of the key beyond what the document asks.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the key may sign, or the error the network would refuse the action with. A
    /// key bound to a contract group is left to the network, which reads the memberships.
    pub fn verify_signing_key(
        &self,
        data_contract_id: Identifier,
        identity_public_key: &IdentityPublicKey,
        options: StateTransitionSigningOptions,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        match platform_version
            .dpp
            .state_transition_method_versions
            .verify_token_payment_signing_key
        {
            None => Ok(()),
            Some(0) => self.verify_signing_key_v0(data_contract_id, identity_public_key, options),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "TokenPaymentInfo::verify_signing_key".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::codes::ErrorWithCode;
    use crate::identity::contract_bounds::ContractBounds;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::{Purpose, SecurityLevel};
    use crate::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use crate::tokens::token_payment_info::v1::{TokenPaymentInfoV1, TokenShieldedPayment};

    const DOCUMENTS: Identifier = Identifier::new([1; 32]);
    const ISSUER: Identifier = Identifier::new([2; 32]);

    fn payment(payment_token_contract_id: Option<Identifier>) -> TokenPaymentInfoV0 {
        TokenPaymentInfoV0 {
            payment_token_contract_id,
            token_contract_position: 3,
            ..Default::default()
        }
    }

    fn shielded(payment_token_contract_id: Option<Identifier>) -> TokenPaymentInfo {
        TokenPaymentInfoV1::from_v0(
            payment(payment_token_contract_id),
            TokenShieldedPayment {
                amount: 1,
                actions: vec![],
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
            },
        )
        .into()
    }

    fn key(security_level: SecurityLevel, bounds: Option<ContractBounds>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 7,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds: bounds,
            ..Default::default()
        }
        .into()
    }

    /// The code the check refuses `key` with, or `None` when the key may sign
    fn refusal(
        payment: &TokenPaymentInfo,
        key: &IdentityPublicKey,
        options: StateTransitionSigningOptions,
        platform_version: &PlatformVersion,
    ) -> Option<u32> {
        match payment.verify_signing_key(DOCUMENTS, key, options, platform_version) {
            Ok(()) => None,
            Err(ProtocolError::InvalidSignaturePublicKeySecurityLevelError(error)) => {
                assert_eq!(
                    error.allowed_key_security_levels(),
                    vec![SecurityLevel::CRITICAL]
                );
                Some(20004)
            }
            Err(ProtocolError::ConsensusError(error)) => Some(error.code()),
            Err(error) => panic!("unexpected {error:?}"),
        }
    }

    #[test]
    fn should_name_the_token_only_when_the_balance_pays_in_another_contracts_token() {
        let from_balance = |contract_id| TokenPaymentInfo::from(payment(contract_id));
        assert_eq!(
            from_balance(Some(ISSUER)).external_token_payment(DOCUMENTS),
            Some((ISSUER, 3))
        );
        assert_eq!(from_balance(None).external_token_payment(DOCUMENTS), None);
        // The network refuses to be told so (40117), but the token is no other contract's.
        assert_eq!(
            from_balance(Some(DOCUMENTS)).external_token_payment(DOCUMENTS),
            None
        );
        assert_eq!(
            shielded(Some(ISSUER)).external_token_payment(DOCUMENTS),
            None
        );
        assert_eq!(shielded(None).external_token_payment(DOCUMENTS), None);
    }

    #[test]
    fn should_hold_the_key_to_a_transfer_of_another_contracts_token_from_protocol_version_16() {
        let external: TokenPaymentInfo = payment(Some(ISSUER)).into();
        let documents = Some(ContractBounds::SingleContract { id: DOCUMENTS });
        let note = Some(ContractBounds::SingleContractDocumentType {
            id: DOCUMENTS,
            document_type_name: "note".to_string(),
        });
        let issuer = Some(ContractBounds::SingleContract { id: ISSUER });
        let group = Some(ContractBounds::ContractGroup { id: DOCUMENTS });
        // The refusal, and the one left once the option lifts the security level
        for (level, bounds, expected, at_any_level) in [
            (SecurityLevel::MASTER, None, None, None),
            (SecurityLevel::CRITICAL, None, None, None),
            (SecurityLevel::HIGH, None, Some(20004), None),
            (SecurityLevel::MEDIUM, None, Some(20004), None),
            (
                SecurityLevel::HIGH,
                documents.clone(),
                Some(20004),
                Some(20014),
            ),
            (SecurityLevel::CRITICAL, documents, Some(20014), Some(20014)),
            (SecurityLevel::CRITICAL, note, Some(20014), Some(20014)),
            (SecurityLevel::CRITICAL, issuer, None, None),
            // Only the network can tell what a group holds.
            (SecurityLevel::CRITICAL, group, None, None),
        ] {
            let key = key(level, bounds);
            let default = StateTransitionSigningOptions::default();
            let latest = PlatformVersion::latest();
            assert_eq!(
                refusal(&external, &key, default, latest),
                expected,
                "{key:?}"
            );
            let before = PlatformVersion::get(15).expect("version");
            assert_eq!(refusal(&external, &key, default, before), None, "{key:?}");
            for exempt in [
                payment(None).into(),
                payment(Some(DOCUMENTS)).into(),
                shielded(Some(ISSUER)),
            ] {
                assert_eq!(refusal(&exempt, &key, default, latest), None, "{key:?}");
            }
            let any_level = StateTransitionSigningOptions {
                allow_signing_with_any_security_level: true,
                ..Default::default()
            };
            assert_eq!(
                refusal(&external, &key, any_level, latest),
                at_any_level,
                "{key:?}"
            );
        }
    }
}
