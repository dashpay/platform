use super::*;
use crate::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;

fn joined() -> StateTransitionInForm {
    let raw = split(&transfer());
    StateTransitionInForm::new(decoded(&raw).transition, raw.form())
}

#[test]
fn should_give_the_transition_to_send_only_when_its_signature_is_inside() {
    let raw = split(&transfer());
    let transition = joined();
    assert_eq!(transition.form(), StateTransitionForm::Split);
    assert_eq!(transition.signed_inside(), None);
    // What its own bytes would give: not the id of what is sent.
    assert_ne!(transition.transition().transaction_id().unwrap(), raw.id());

    let legacy = StateTransitionInForm::new(transfer(), StateTransitionForm::Legacy);
    assert_eq!(legacy.signed_inside(), Some(&transfer()));
}

#[test]
fn should_be_signed_inside_once_its_signature_is_replaced() {
    let mut transition = joined();
    assert!(transition.update(|transition| transition.set_signature(vec![9; 65].into())));
    assert_eq!(transition.form(), StateTransitionForm::Legacy);
    assert!(transition.signed_inside().is_some());
}

#[test]
fn should_keep_its_form_when_its_signature_is_not_replaced() {
    let mut transition = joined();
    let signature = transition.transition().signature().unwrap().clone();
    assert!(transition.update(|transition| transition.set_signature(signature)));
    assert_eq!(transition.signed_inside(), None);
    transition.update(|transition| transition.set_user_fee_increase(3));
    assert_eq!(transition.transition().user_fee_increase(), 3);
    assert_eq!(transition.signed_inside(), None);

    // Authorized by its inputs, it has no signature field to set.
    let mut transition = StateTransitionInForm::new(
        StateTransition::AddressFundsTransfer(AddressFundsTransferTransitionV0::default().into()),
        StateTransitionForm::Split,
    );
    assert!(!transition.update(|transition| transition.set_signature(vec![9; 65].into())));
    assert_eq!(transition.signed_inside(), None);
}
