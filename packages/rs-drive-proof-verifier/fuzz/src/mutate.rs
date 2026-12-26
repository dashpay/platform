//! Mutations of GroveDB proofs that keep them well formed.
//!
//! A proof is a tree of layers, each a Merk proof whose root hash its parent layer commits to.
//! Random byte changes break one of those hashes, so GroveDB refuses nearly all of them before
//! Drive reads a single element. The mutations here edit the decoded proof instead, and most
//! of the time recompute the hashes above the edit, as a node forging a proof would.

use std::collections::BTreeMap;

use dpp::version::LATEST_PLATFORM_VERSION;
use drive::grovedb::operations::proof::{
    AxisDescentProof, GroveDBProof, GroveDBProofV1, LayerProof, ProofBytes,
};
use drive::grovedb::{Element, MerkProofDecoder, MerkProofNode as Node, MerkProofOp as Op};
use drive::grovedb_merk::proofs::tree::{execute_with_options, Tree};
use drive::grovedb_merk::tree::{
    axes_digest, combine_hash, combine_hash_three, kv_digest_to_kv_hash, value_hash, NULL_HASH,
};
use drive::grovedb_merk::CryptoHash;
use drive::grovedb_query::proofs::encode_into;
use libfuzzer_sys::fuzzer_mutate;

/// How many bytes one mutation may add to a value.
const GROWTH: usize = 64;

/// How many bytes of the secondary tree's root hash precede the proof of an indexed tree.
const SECONDARY_ROOT: usize = 32;

/// A SplitMix64 generator: libFuzzer needs a mutation to depend on its seed alone.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }

    fn one_in(&mut self, bound: usize) -> bool {
        self.below(bound) == 0
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        items.get(self.below(items.len()))
    }

    /// A number at or near the edges of the integer types elements hold.
    fn integer(&mut self) -> i64 {
        let edges = [
            0,
            -1,
            1,
            i64::MIN,
            i64::MAX,
            u32::MAX as i64,
            i32::MIN as i64,
        ];
        match self.pick(&edges) {
            Some(edge) if !self.one_in(4) => edge.wrapping_add(self.below(3) as i64 - 1),
            _ => self.next() as i64,
        }
    }
}

fn bincode_config() -> impl dpp::bincode::config::Config {
    dpp::bincode::config::standard()
        .with_big_endian()
        .with_limit::<{ 1 << 20 }>()
}

/// Decodes the root layers of the GroveDB proofs in `bytes`: one, or the two of the answer to
/// `getRecentCompactedAddressBalanceChanges`.
pub fn decode(bytes: &[u8]) -> Option<Vec<LayerProof>> {
    if let Some(layer) = decode_one(bytes) {
        return Some(vec![layer]);
    }
    let ((first, second), size): ((Vec<u8>, Vec<u8>), _) =
        dpp::bincode::decode_from_slice(bytes, bincode_config()).ok()?;
    (size == bytes.len()).then_some(())?;
    Some(vec![decode_one(&first)?, decode_one(&second)?])
}

/// Decodes a proof in the current envelope, the only one clients accept.
fn decode_one(bytes: &[u8]) -> Option<LayerProof> {
    match dpp::bincode::decode_from_slice_untrusted(bytes, bincode_config()) {
        Ok((GroveDBProof::V1(proof), size)) if size == bytes.len() => Some(proof.root_layer),
        _ => None,
    }
}

/// Encodes what [`decode`] decoded.
pub fn encode(proofs: Vec<LayerProof>) -> Vec<u8> {
    let config = dpp::bincode::config::standard().with_big_endian();
    let mut encoded: Vec<_> = proofs
        .into_iter()
        .map(|root_layer| {
            let proof = GroveDBProof::V1(GroveDBProofV1 { root_layer });
            dpp::bincode::encode_to_vec(proof, config).expect("a proof encodes")
        })
        .collect();
    match encoded.len() {
        1 => encoded.remove(0),
        _ => dpp::bincode::encode_to_vec((&encoded[0], &encoded[1]), config)
            .expect("two proofs encode"),
    }
}

/// The root hash the proof rebuilds, when its root layer is a well-formed Merk proof.
pub fn root_hash(root_layer: &LayerProof) -> Option<CryptoHash> {
    merk_root(&operations(root_layer)?)
}

/// Mutates `proof`, taking layers from the `donors`, which prove other things of one state.
pub fn mutate(proof: &[u8], donors: &[LayerProof], max_size: usize, seed: u32) -> Vec<u8> {
    let mut rng = Rng(u64::from(seed));
    let decoded = if rng.one_in(8) { None } else { decode(proof) };
    let Some(mut proofs) = decoded else {
        return mutate_bytes(proof, max_size.saturating_sub(proof.len()));
    };
    let index = rng.below(proofs.len());
    let root = &mut proofs[index];
    for _ in 0..=rng.below(3) {
        if rng.one_in(5) {
            if let Some(donor) = rng.pick(donors) {
                graft(root, donor, &mut rng);
            }
        } else {
            let layer = pick_layer(root, &mut rng);
            mutate_layer(layer, &mut rng);
        }
    }
    if !rng.one_in(4) {
        rehash(root);
    }
    encode(proofs)
}

fn mutate_bytes(bytes: &[u8], growth: usize) -> Vec<u8> {
    let max_size = (bytes.len() + growth).max(1);
    let mut mutated = bytes.to_vec();
    mutated.resize(max_size, 0);
    let size = fuzzer_mutate(&mut mutated, bytes.len(), max_size);
    mutated.truncate(size);
    mutated
}

/// Any layer, or half of the time one at the bottom, which holds the elements Drive decodes.
fn pick_layer<'a>(root: &'a mut LayerProof, rng: &mut Rng) -> &'a mut LayerProof {
    if rng.one_in(2) {
        let index = rng.below(count(root));
        return nth(root, index).expect("the index is below the count");
    }
    let mut layer = root;
    while !layer.lower_layers.is_empty() {
        let index = rng.below(layer.lower_layers.len());
        layer = layer
            .lower_layers
            .values_mut()
            .nth(index)
            .expect("the index is below the length");
    }
    layer
}

fn count(layer: &LayerProof) -> usize {
    1 + layer.lower_layers.values().map(count).sum::<usize>()
}

/// The layer at `index` in depth-first order.
fn nth(layer: &mut LayerProof, mut index: usize) -> Option<&mut LayerProof> {
    if index == 0 {
        return Some(layer);
    }
    index -= 1;
    for lower in layer.lower_layers.values_mut() {
        let size = count(lower);
        if index < size {
            return nth(lower, index);
        }
        index -= size;
    }
    None
}

/// The Merk proof of a layer: the whole of an ordinary one, or the part of an indexed tree's
/// that holds its rows.
fn operations(layer: &LayerProof) -> Option<Vec<Op>> {
    let read = |bytes: &[u8]| MerkProofDecoder::new(bytes).collect::<Result<_, _>>().ok();
    match &layer.merk_proof {
        ProofBytes::Merk(bytes) => read(bytes),
        ProofBytes::CountIndexedTree(bytes) => read(bytes.get(SECONDARY_ROOT..)?),
        ProofBytes::IndexedTreeAxisDescent(bytes) => read(
            &AxisDescentProof::decode_canonical(bytes)
                .ok()?
                .secondary_proof,
        ),
        _ => None,
    }
}

/// Writes back what [`operations`] read.
fn set_operations(layer: &mut LayerProof, operations: &[Op]) {
    let mut encoded = Vec::new();
    encode_into(operations.iter(), &mut encoded);
    match &mut layer.merk_proof {
        ProofBytes::CountIndexedTree(bytes) => {
            bytes.truncate(SECONDARY_ROOT);
            bytes.append(&mut encoded);
        }
        ProofBytes::IndexedTreeAxisDescent(bytes) => {
            let mut descent = AxisDescentProof::decode_canonical(bytes).expect("it was read");
            descent.secondary_proof = encoded;
            *bytes = descent.encode_canonical().expect("a proof encodes");
        }
        layer_proof => *layer_proof = ProofBytes::Merk(encoded),
    }
}

/// What the layer above commits to beside the bytes of the element that holds the tree.
pub enum Roots {
    Tree(CryptoHash),
    /// The primary tree, and the secondary one or the digest of the several there are.
    IndexedTree(CryptoHash, CryptoHash),
}

impl Roots {
    fn of(layer: &LayerProof, operations: &[Op]) -> Option<Self> {
        let root = merk_root(operations)?;
        Some(match &layer.merk_proof {
            ProofBytes::CountIndexedTree(bytes) => {
                Roots::IndexedTree(root, bytes.get(..SECONDARY_ROOT)?.try_into().ok()?)
            }
            ProofBytes::IndexedTreeAxisDescent(bytes) => {
                let descent = AxisDescentProof::decode_canonical(bytes).ok()?;
                let secondary = if descent.target_is_pcpsit {
                    let mut axes = descent.other_axes_root_hashes;
                    axes.push((descent.axis_tag, root));
                    axes.sort_unstable();
                    axes_digest(&axes).value
                } else {
                    root
                };
                Roots::IndexedTree(descent.primary_root_hash, secondary)
            }
            _ => Roots::Tree(root),
        })
    }

    fn commitment(&self, value: &[u8]) -> CryptoHash {
        let value_hash = value_hash(value).value;
        match self {
            Roots::Tree(root) => combine_hash(&value_hash, root).value,
            Roots::IndexedTree(primary, secondary) => {
                combine_hash_three(&value_hash, primary, secondary).value
            }
        }
    }
}

/// Follows the layers `root` and `donor` share down to a random depth and takes the donor's
/// proof of that layer, or some of the layers below it. Both prove the same state, so the
/// hashes still match.
fn graft(root: &mut LayerProof, donor: &LayerProof, rng: &mut Rng) {
    let shared: Vec<_> = root
        .lower_layers
        .keys()
        .filter(|key| donor.lower_layers.contains_key(*key))
        .cloned()
        .collect();
    if let (Some(key), false) = (rng.pick(&shared), rng.one_in(3)) {
        let layer = root.lower_layers.get_mut(key).expect("a shared key");
        return graft(layer, &donor.lower_layers[key], rng);
    }
    if rng.one_in(2) {
        root.merk_proof = donor.merk_proof.clone();
    }
    for (key, layer) in &donor.lower_layers {
        if rng.one_in(2) {
            root.lower_layers.insert(key.clone(), layer.clone());
        }
    }
}

fn mutate_layer(layer: &mut LayerProof, rng: &mut Rng) {
    if rng.one_in(6) {
        return mutate_lower_layers(&mut layer.lower_layers, rng);
    }
    if let Some(mut operations) = operations(layer) {
        if rng.one_in(6) {
            collapse(&mut operations, rng);
        } else if rng.one_in(6) {
            mutate_order(&mut operations, rng);
        } else {
            mutate_node(&mut operations, rng);
        }
        return set_operations(layer, &operations);
    }
    let (ProofBytes::Merk(bytes)
    | ProofBytes::MMR(bytes)
    | ProofBytes::BulkAppendTree(bytes)
    | ProofBytes::DenseTree(bytes)
    | ProofBytes::CommitmentTree(bytes)
    | ProofBytes::CountIndexedTree(bytes)
    | ProofBytes::IndexedTreeTerminal(bytes)
    | ProofBytes::IndexedTreeAxisDescent(bytes)
    | ProofBytes::SumBudgetWindow(bytes)) = &mut layer.merk_proof;
    *bytes = mutate_bytes(bytes, GROWTH);
}

fn mutate_lower_layers(layers: &mut BTreeMap<Vec<u8>, LayerProof>, rng: &mut Rng) {
    let keys: Vec<_> = layers.keys().cloned().collect();
    let Some(key) = rng.pick(&keys).cloned() else {
        return;
    };
    let layer = layers[&key].clone();
    match rng.below(3) {
        0 => {
            layers.remove(&key);
        }
        1 => {
            layers.insert(mutate_bytes(&key, 2), layer);
        }
        _ => {
            let other = rng.pick(&keys).expect("there are keys").clone();
            layers.insert(other, layer);
        }
    }
}

fn mutate_order(operations: &mut Vec<Op>, rng: &mut Rng) {
    if operations.is_empty() {
        return;
    }
    let (from, to) = (rng.below(operations.len()), rng.below(operations.len()));
    match rng.below(5) {
        0 => operations.swap(from, to),
        1 => {
            operations.remove(from);
        }
        2 => operations.insert(to, operations[from].clone()),
        3 => {
            operations[from] =
                [Op::Parent, Op::Child, Op::ParentInverted, Op::ChildInverted][rng.below(4)].clone()
        }
        _ => {
            for operation in operations {
                *operation = match operation.clone() {
                    Op::Push(node) => Op::PushInverted(node),
                    Op::PushInverted(node) => Op::Push(node),
                    Op::Parent => Op::ParentInverted,
                    Op::ParentInverted => Op::Parent,
                    Op::Child => Op::ChildInverted,
                    Op::ChildInverted => Op::Child,
                }
            }
        }
    }
}

/// Replaces a subtree by its hash, which hides its nodes and keeps the root.
fn collapse(operations: &mut Vec<Op>, rng: &mut Rng) {
    fn emit(tree: &Tree, inverted: bool, hidden: &mut usize, operations: &mut Vec<Op>) {
        let push = if inverted { Op::PushInverted } else { Op::Push };
        if *hidden == 0 {
            *hidden = usize::MAX;
            return operations.push(push(Node::Hash(tree.hash().value)));
        }
        *hidden -= 1;
        let (first, second) = if inverted {
            (&tree.right, &tree.left)
        } else {
            (&tree.left, &tree.right)
        };
        if let Some(child) = first {
            emit(&child.tree, inverted, hidden, operations);
        }
        operations.push(push(tree.node.clone()));
        if first.is_some() {
            operations.push(if inverted {
                Op::ParentInverted
            } else {
                Op::Parent
            });
        }
        if let Some(child) = second {
            emit(&child.tree, inverted, hidden, operations);
            operations.push(if inverted {
                Op::ChildInverted
            } else {
                Op::Child
            });
        }
    }
    let pushes = operations
        .iter()
        .filter(|operation| matches!(operation, Op::Push(_) | Op::PushInverted(_)))
        .count();
    let inverted = matches!(operations.first(), Some(Op::PushInverted(_)));
    let mut hidden = rng.below(pushes);
    if let Some(tree) = tree(operations) {
        operations.clear();
        emit(&tree, inverted, &mut hidden, operations);
    }
}

fn tree(operations: &[Op]) -> Option<Tree> {
    execute_with_options(operations.iter().cloned().map(Ok), false, false, |_| Ok(()))
        .value
        .ok()
}

fn merk_root(operations: &[Op]) -> Option<CryptoHash> {
    tree(operations).map(|tree| tree.hash().value)
}

fn mutate_node(operations: &mut [Op], rng: &mut Rng) {
    let values: Vec<_> = operations
        .iter()
        .filter_map(|operation| match operation {
            Op::Push(node) | Op::PushInverted(node) => value_of(node).cloned(),
            _ => None,
        })
        .collect();
    let mut nodes: Vec<_> = operations
        .iter_mut()
        .filter_map(|operation| match operation {
            Op::Push(node) | Op::PushInverted(node) => Some(node),
            _ => None,
        })
        .collect();
    let with_values: Vec<_> = (0..nodes.len())
        .filter(|index| value_of(nodes[*index]).is_some())
        .collect();
    let index = match rng.pick(&with_values) {
        Some(index) if !rng.one_in(4) => *index,
        _ => rng.below(nodes.len()),
    };
    let Some(node) = nodes.get_mut(index) else {
        return;
    };
    match rng.below(8) {
        0 | 1 => **node = other_kind(node, rng),
        2 | 3 => {
            if let Some(key) = key_of(node) {
                *key = if rng.one_in(2) {
                    key[..rng.below(key.len())].to_vec()
                } else {
                    mutate_bytes(key, 2)
                };
            }
        }
        _ => {
            // What the node commits to beside its value: the root of the tree the value holds.
            let child_hash = match &**node {
                Node::KVValueHashFeatureTypeWithChildHash(.., child_hash) => *child_hash,
                _ => NULL_HASH,
            };
            let Some((value, committed)) = value_and_hash_of(node) else {
                return;
            };
            let old_hash = value_hash(value).value;
            *value = match rng.pick(&values) {
                Some(other) if rng.one_in(6) => other.clone(),
                _ => mutate_element(value, rng),
            };
            let new_hash = value_hash(value).value;
            // Leaving the committed hash alone is the forgery the verifier has to notice.
            if let (Some(committed), false) = (committed, rng.one_in(4)) {
                if *committed == old_hash {
                    *committed = new_hash;
                } else if *committed == combine_hash(&old_hash, &child_hash).value {
                    *committed = combine_hash(&new_hash, &child_hash).value;
                }
            }
        }
    }
}

/// `node` disclosing less, or as the kind whose value its hash does not cover.
fn other_kind(node: &Node, rng: &mut Rng) -> Node {
    let (key, value, hash) = match node {
        Node::KV(key, value) => (key, Some(value), value_hash(value).value),
        Node::KVValueHash(key, value, hash)
        | Node::KVValueHashFeatureType(key, value, hash, _)
        | Node::KVValueHashFeatureTypeWithChildHash(key, value, hash, _, _) => {
            (key, Some(value), *hash)
        }
        Node::KVDigest(key, hash) => (key, None, *hash),
        node => return node.clone(),
    };
    match (value, rng.below(4)) {
        (Some(value), 0) => Node::KV(key.clone(), value.clone()),
        (Some(value), 1) => {
            let value = if rng.one_in(2) {
                value.clone()
            } else {
                mutate_element(value, rng)
            };
            Node::KVValueHash(key.clone(), value, hash)
        }
        (_, 2) => Node::KVHash(kv_digest_to_kv_hash(key, &hash).value),
        _ => Node::KVDigest(key.clone(), hash),
    }
}

/// Changes what an element holds, or now and then its encoding.
fn mutate_element(bytes: &[u8], rng: &mut Rng) -> Vec<u8> {
    let grove_version = &LATEST_PLATFORM_VERSION.drive.grove_version;
    let element = match Element::deserialize(bytes, grove_version) {
        Ok(element) if !rng.one_in(4) => element,
        _ => return mutate_bytes(bytes, GROWTH),
    };
    let mutated = match element {
        _ if rng.one_in(4) => other_element(rng),
        Element::Item(value, flags) => Element::Item(mutate_bytes(&value, GROWTH), flags),
        Element::ItemWithSumItem(value, _, flags) if rng.one_in(2) => {
            Element::ItemWithSumItem(value, rng.integer(), flags)
        }
        Element::ItemWithSumItem(value, sum, flags) => {
            Element::ItemWithSumItem(mutate_bytes(&value, GROWTH), sum, flags)
        }
        Element::SumItem(_, flags) => Element::SumItem(rng.integer(), flags),
        Element::SumTree(root, _, flags) => Element::SumTree(root, rng.integer(), flags),
        Element::CountTree(root, _, flags) => Element::CountTree(root, rng.integer() as u64, flags),
        Element::CountSumTree(root, _, _, flags) => {
            Element::CountSumTree(root, rng.integer() as u64, rng.integer(), flags)
        }
        _ => return mutate_bytes(bytes, GROWTH),
    };
    mutated
        .serialize(grove_version)
        .unwrap_or_else(|_| bytes.to_vec())
}

/// An element of a type the query may not expect.
fn other_element(rng: &mut Rng) -> Element {
    match rng.below(5) {
        0 => Element::SumItem(rng.integer(), None),
        1 => Element::ItemWithSumItem(vec![], rng.integer(), None),
        2 => Element::Tree(None, None),
        3 => Element::SumTree(None, rng.integer(), None),
        _ => {
            let bytes = rng.next().to_be_bytes();
            Element::Item(bytes[..rng.below(9)].to_vec(), None)
        }
    }
}

/// Makes every layer commit to the layers below it, returning what the one above `layer` has
/// to commit to. Layers without a Merk proof keep what their parent committed.
pub fn rehash(layer: &mut LayerProof) -> Option<Roots> {
    let roots: Vec<_> = layer
        .lower_layers
        .iter_mut()
        .filter_map(|(key, lower)| Some((key.clone(), rehash(lower)?)))
        .collect();
    let mut operations = operations(layer)?;
    for operation in &mut operations {
        let (Op::Push(node) | Op::PushInverted(node)) = operation else {
            continue;
        };
        let Some((_, roots)) = key_of(node).and_then(|key| roots.iter().find(|(k, _)| k == key))
        else {
            continue;
        };
        if let Some((value, Some(committed))) = value_and_hash_of(node) {
            *committed = roots.commitment(value);
        }
    }
    set_operations(layer, &operations);
    Roots::of(layer, &operations)
}

fn key_of(node: &mut Node) -> Option<&mut Vec<u8>> {
    match node {
        Node::KV(key, ..)
        | Node::KVDigest(key, ..)
        | Node::KVValueHash(key, ..)
        | Node::KVValueHashFeatureType(key, ..)
        | Node::KVValueHashFeatureTypeWithChildHash(key, ..)
        | Node::KVRefValueHash(key, ..)
        | Node::KVCount(key, ..)
        | Node::KVRefValueHashCount(key, ..)
        | Node::KVDigestCount(key, ..)
        | Node::KVSum(key, ..)
        | Node::KVRefValueHashSum(key, ..)
        | Node::KVDigestSum(key, ..)
        | Node::KVCountSum(key, ..)
        | Node::KVRefValueHashCountSum(key, ..)
        | Node::KVDigestCountSum(key, ..)
        | Node::KVBigSum(key, ..)
        | Node::KVRefValueHashBigSum(key, ..)
        | Node::KVDigestBigSum(key, ..)
        | Node::KVCountBigSum(key, ..)
        | Node::KVRefValueHashCountBigSum(key, ..)
        | Node::KVDigestCountBigSum(key, ..) => Some(key),
        _ => None,
    }
}

fn value_of(node: &Node) -> Option<&Vec<u8>> {
    match node {
        Node::KV(_, value)
        | Node::KVValueHash(_, value, _)
        | Node::KVValueHashFeatureType(_, value, ..)
        | Node::KVValueHashFeatureTypeWithChildHash(_, value, ..)
        | Node::KVRefValueHash(_, value, _)
        | Node::KVCount(_, value, _)
        | Node::KVRefValueHashCount(_, value, ..)
        | Node::KVSum(_, value, _)
        | Node::KVRefValueHashSum(_, value, ..)
        | Node::KVCountSum(_, value, ..)
        | Node::KVRefValueHashCountSum(_, value, ..)
        | Node::KVBigSum(_, value, _)
        | Node::KVRefValueHashBigSum(_, value, ..)
        | Node::KVCountBigSum(_, value, ..)
        | Node::KVRefValueHashCountBigSum(_, value, ..) => Some(value),
        _ => None,
    }
}

/// The value of `node`, with the hash the node carries for it beside the value, if it does.
fn value_and_hash_of(node: &mut Node) -> Option<(&mut Vec<u8>, Option<&mut CryptoHash>)> {
    match node {
        Node::KVValueHash(_, value, hash)
        | Node::KVValueHashFeatureType(_, value, hash, _)
        | Node::KVValueHashFeatureTypeWithChildHash(_, value, hash, ..) => {
            Some((value, Some(hash)))
        }
        Node::KV(_, value)
        | Node::KVRefValueHash(_, value, _)
        | Node::KVCount(_, value, _)
        | Node::KVRefValueHashCount(_, value, ..)
        | Node::KVSum(_, value, _)
        | Node::KVRefValueHashSum(_, value, ..)
        | Node::KVCountSum(_, value, ..)
        | Node::KVRefValueHashCountSum(_, value, ..)
        | Node::KVBigSum(_, value, _)
        | Node::KVRefValueHashBigSum(_, value, ..)
        | Node::KVCountBigSum(_, value, ..)
        | Node::KVRefValueHashCountBigSum(_, value, ..) => Some((value, None)),
        _ => None,
    }
}
