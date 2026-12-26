//! What contracts publish for readers outside of Platform, and how a block commits to it.
//!
//! The result of a transition holds the root of the messages its contracts published. The header
//! of the block commits to the results and the quorum signs the header, all with SHA-256, so
//! another chain can check a message without reading the state of Platform.

use platform_value::Identifier;
use sha2::{Digest, Sha256};
use std::iter;

/// What the data of a result starts with when a root follows. Anything else that may come to be there
/// has to start with another byte.
const MESSAGES: u8 = 1;
const LEAF: [u8; 1] = [0];
const NODE: [u8; 1] = [1];

/// A message, and the contract whose code published it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractMessage {
    /// The contract.
    pub contract_id: Identifier,
    /// The message.
    pub message: Vec<u8>,
}

impl ContractMessage {
    fn hash(&self) -> [u8; 32] {
        Sha256::new()
            .chain_update(LEAF)
            .chain_update(self.contract_id.as_slice())
            .chain_update(&self.message)
            .finalize()
            .into()
    }
}

/// The root of the messages of one transition, in the order they were published. `None` if there
/// are none.
///
/// It is the Merkle tree of RFC 6962, as in the headers of Tenderdash.
pub fn messages_root(messages: &[ContractMessage]) -> Option<[u8; 32]> {
    match messages {
        [] => None,
        [message] => Some(message.hash()),
        messages => {
            let (left, right) = messages.split_at(messages.len().next_power_of_two() / 2);
            let node = Sha256::new()
                .chain_update(NODE)
                .chain_update(messages_root(left)?)
                .chain_update(messages_root(right)?);
            Some(node.finalize().into())
        }
    }
}

/// How many bytes each hash takes in that [`messages_root`] makes for one more message after
/// `messages_before` others. A tree has one node less than it has leaves.
pub fn hashed_lengths(message_bytes: usize, messages_before: usize) -> impl Iterator<Item = usize> {
    let leaf = LEAF.len() + size_of::<Identifier>() + message_bytes;
    let node = NODE.len() + 2 * size_of::<[u8; 32]>();
    iter::once(leaf).chain((messages_before > 0).then_some(node))
}

/// What the result of a transition holds, which its block commits to: the root of the messages after
/// a byte that says so, or nothing.
pub fn result_data(messages_root: Option<[u8; 32]>) -> Vec<u8> {
    messages_root.map_or_else(Vec::new, |root| [&[MESSAGES][..], &root].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(contract: u8, message: &[u8]) -> ContractMessage {
        ContractMessage {
            contract_id: Identifier::new([contract; 32]),
            message: message.to_vec(),
        }
    }

    fn node(left: [u8; 32], right: [u8; 32]) -> [u8; 32] {
        Sha256::digest([&NODE[..], &left, &right].concat()).into()
    }

    #[test]
    fn should_commit_to_the_messages_in_their_order() {
        let [a, b, c] = [message(1, b"a"), message(1, b"b"), message(2, b"b")];
        assert_eq!(messages_root(&[]), None);

        let leaf = Sha256::digest([&LEAF[..], &[1; 32], b"a"].concat());
        assert_eq!(messages_root(std::slice::from_ref(&a)), Some(leaf.into()));
        assert_ne!(b.hash(), c.hash(), "the contract is part of the message");

        let pair = node(a.hash(), b.hash());
        assert_eq!(messages_root(&[a.clone(), b.clone()]), Some(pair));
        assert_eq!(
            messages_root(&[a.clone(), b.clone(), c.clone()]),
            Some(node(pair, c.hash()))
        );
        let five = [a.clone(), b, c, a.clone(), a.clone()];
        let four = messages_root(&five[..4]).expect("expected a root");
        assert_eq!(messages_root(&five), Some(node(four, a.hash())));

        assert_eq!(result_data(Some(four)), [&[1][..], &four].concat());
        assert!(result_data(None).is_empty());
    }

    #[test]
    fn should_count_the_hashes_of_every_leaf_and_node() {
        let hashed = |lengths: &[usize]| -> Vec<usize> {
            let messages = lengths.iter().enumerate();
            messages
                .flat_map(|(before, bytes)| hashed_lengths(*bytes, before))
                .collect()
        };
        assert_eq!(hashed(&[32]), [65]);
        assert_eq!(hashed(&[0, 31, 1_024]), [33, 64, 65, 1_057, 65]);
        assert_eq!(hashed(&[32; 16]).len(), 16 + 15);
    }
}
