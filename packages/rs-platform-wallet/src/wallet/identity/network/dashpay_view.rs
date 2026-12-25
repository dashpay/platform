//! Zero-cost DashPay namespace over [`IdentityWallet`].

use std::ops::Deref;

use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};

use super::identity_handle::IdentityWallet;

/// Borrowing namespace for the DashPay-contract operations of an
/// [`IdentityWallet`]. Obtain via [`IdentityWallet::dashpay`].
pub struct DashPayView<'a, B: TransactionBroadcaster + ?Sized = SpvBroadcaster>(
    &'a IdentityWallet<B>,
);

impl<B: TransactionBroadcaster + ?Sized> Clone for DashPayView<'_, B> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<B: TransactionBroadcaster + ?Sized> Copy for DashPayView<'_, B> {}

impl<B: TransactionBroadcaster + ?Sized> Deref for DashPayView<'_, B> {
    type Target = IdentityWallet<B>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// The DashPay-contract operations of this wallet handle: contact
    /// requests, contacts, contactInfo, payments, and profiles.
    pub fn dashpay(&self) -> DashPayView<'_, B> {
        DashPayView(self)
    }
}
