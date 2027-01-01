use super::types::{DecodedStateTransition, RawStateTransition, SplitStateTransition};
use crate::serialization::Signable;
use crate::state_transition::StateTransition;
use crate::util::hash::hash_double;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Bytes32;

impl RawStateTransition {
    /// The tag Platform adds to the asset lock of this identity create
    /// (`AssetLockValueGettersV0::used_tags_ref`) when a block refuses it and charges the lock,
    /// or `None` for any other transition.
    ///
    /// The tag is the double SHA-256 of the signable bytes of a legacy transaction, or of the
    /// signed part of a split one. The message the asset lock's key signs in the split form also
    /// has the slot index ([`slot_message`](super::slot_message)); the tag does not cover
    /// it. The tag differs between the two forms of one registration, so compute it from the bytes
    /// that were broadcast. It covers no signature, so a pruned transaction has the tag of the
    /// complete one.
    ///
    /// The node computes its tags on its own and does not call this, so `rs-drive-abci` tests
    /// compare the two:
    /// `should_store_the_signed_part_tag_on_a_paid_identity_create_and_refuse_its_replay` for the
    /// split form and
    /// `should_create_the_identity_re_signed_with_a_higher_user_fee_increase_after_a_charged_failure`
    /// for the legacy form. The other transitions funded by an asset lock have no such test, so
    /// they get no tag here.
    pub fn asset_lock_usage_tag(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Bytes32>, ProtocolError> {
        let tag = match self.decode(None, platform_version)? {
            DecodedStateTransition::Legacy(transition @ StateTransition::IdentityCreate(_)) => {
                hash_double(transition.signable_bytes()?)
            }
            DecodedStateTransition::Split(SplitStateTransition::V0(split))
                if matches!(split.transition, StateTransition::IdentityCreate(_)) =>
            {
                hash_double(split.signed_part)
            }
            DecodedStateTransition::Legacy(_)
            | DecodedStateTransition::Split(SplitStateTransition::V0(_)) => return Ok(None),
        };
        Ok(Some(Bytes32::new(tag)))
    }
}
