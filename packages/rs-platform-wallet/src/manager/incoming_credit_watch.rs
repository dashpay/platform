//! Records the credit transfers other parties make to the wallets' identities, from the state
//! transition stream's identity recipient filter.
//!
//! This part holds the watch's decisions: [`machine`], a pure state machine over the stream's
//! events and the stores' answers. The driver that runs it over the SDK and the wallets comes
//! with the next part.
//!
//! # Resume heights and gaps
//!
//! The rule: every height below an identity's persisted resume height is covered either by
//! durable rows or by a durable gap ([`IncomingCreditGap`](crate::changeset::IncomingCreditGap)),
//! as far as the stream's sources were honest: a node can leave a match out and no proof shows
//! it, so completeness needs every height scanned by at least one honest node.
//! A transfer whose sender the wallets owned when it was due to be written has no row.
//! See [`machine`] for how each state is kept per wallet generation, written through one
//! ordered queue per generation, and moved when the nodes cannot serve a start.

// Used by the driver of the next part; tested here.
#[allow(dead_code)]
mod machine;
