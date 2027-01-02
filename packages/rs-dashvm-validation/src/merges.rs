//! What a function does at the places where its control flow meets, which no instruction says.

use wasmparser::Operator;

const WORD_BITS: u32 = u64::BITS;

/// A place where control flow meets.
pub(crate) struct Meeting {
    /// Which segment of the function starts there, counted from the first.
    pub(crate) segment: usize,
    /// How many values each way there may bring.
    pub(crate) values: u64,
    /// How much code the longest way there passes over, in the units it costs to load.
    pub(crate) skipped: u64,
}

/// Finds those places while the instructions of a function go by.
///
/// Where control flow meets, a local may have another value for every way there if something set it
/// in the block that ends there, or in the loop that starts there. The machine code moves each such
/// value on each way, so a few instructions can stand for a lot of it. What a jump leads to may also
/// be in no cache of the processor if it is far away. The end of the function is no such place: a
/// jump there leads back to the caller, which the price of the call covers.
pub(crate) struct Merges {
    /// The blocks that have not ended, the function being the outermost.
    blocks: Vec<Block>,
    /// Which locals each of them sets, as so many words for each.
    set: Vec<u64>,
    words: usize,
    values: u64,
    values_once: u64,
}

struct Block {
    /// How many ways lead to where it meets.
    ways: u64,
    /// The first segment of a loop, which starts where it meets.
    start_of_loop: Option<usize>,
    /// Where the longest way there starts, or for a loop ends.
    far_end: Option<u64>,
}

impl Block {
    fn skipped(&self, place: u64) -> u64 {
        self.far_end.map_or(0, |far_end| place - far_end)
    }
}

impl Merges {
    pub(crate) fn new(locals: u32) -> Self {
        let words = locals.div_ceil(WORD_BITS) as usize;
        Self {
            blocks: vec![Block {
                ways: 1,
                start_of_loop: None,
                far_end: None,
            }],
            set: vec![0; words],
            words,
            values: 0,
            values_once: 0,
        }
    }

    /// # Parameters
    /// - `next_segment`: which segment what follows the instruction belongs to.
    /// - `place`: what the function up to and with the instruction costs to load.
    ///
    /// # Returns
    /// Where the block meets that the instruction ends, if more than one way leads there, or where
    /// the other half of an `if` starts.
    pub(crate) fn pass(
        &mut self,
        operator: &Operator,
        next_segment: usize,
        place: u64,
    ) -> Option<Meeting> {
        match operator {
            Operator::Block { .. } => self.enter(1, None, None),
            Operator::Loop { .. } => self.enter(1, Some(next_segment), Some(place)),
            // It is left from its end, and from its other half or from where it starts.
            Operator::If { .. } => self.enter(2, None, Some(place)),
            Operator::Else => {
                return self.blocks.last().map(|block| Meeting {
                    segment: next_segment,
                    values: 0,
                    skipped: block.skipped(place),
                });
            }
            Operator::Br { relative_depth } | Operator::BrIf { relative_depth } => {
                self.branch(*relative_depth, place);
            }
            Operator::BrTable { targets } => {
                targets
                    .targets()
                    .flatten()
                    .for_each(|depth| self.branch(depth, place));
                self.branch(targets.default(), place);
            }
            Operator::LocalSet { local_index } | Operator::LocalTee { local_index } => {
                let start = self.set.len() - self.words;
                let word = start + (local_index / WORD_BITS) as usize;
                if let Some(word) = self.set.get_mut(word) {
                    *word |= 1 << (local_index % WORD_BITS);
                }
            }
            Operator::End => return self.leave(next_segment, place),
            _ => {}
        }
        None
    }

    /// How many values all ways to all of these places bring.
    pub(crate) fn values(&self) -> u64 {
        self.values
    }

    /// The same, a value counted once for a place however many ways lead there.
    pub(crate) fn values_once(&self) -> u64 {
        self.values_once
    }

    fn enter(&mut self, ways: u64, start_of_loop: Option<usize>, far_end: Option<u64>) {
        self.blocks.push(Block {
            ways,
            start_of_loop,
            far_end,
        });
        self.set.resize(self.set.len() + self.words, 0);
    }

    fn branch(&mut self, depth: u32, place: u64) {
        let block = self.blocks.len().checked_sub(depth as usize + 1);
        if let Some(block) = block.and_then(|block| self.blocks.get_mut(block)) {
            block.ways += 1;
            block.far_end.get_or_insert(place);
        }
    }

    fn leave(&mut self, next_segment: usize, place: u64) -> Option<Meeting> {
        let block = self.blocks.pop()?;
        let set = self.set.split_off(self.set.len() - self.words);
        let mut values = 1;
        // Nothing reads a local after the function.
        if !self.blocks.is_empty() {
            values += set
                .iter()
                .map(|word| u64::from(word.count_ones()))
                .sum::<u64>();
            let outer = self.set.len() - self.words;
            for (outer, inner) in self.set[outer..].iter_mut().zip(set) {
                *outer |= inner;
            }
        }
        (block.ways > 1).then(|| {
            self.values += values * block.ways;
            self.values_once += values;
            Meeting {
                segment: block.start_of_loop.unwrap_or(next_segment),
                values,
                skipped: block.skipped(place),
            }
        })
    }
}
