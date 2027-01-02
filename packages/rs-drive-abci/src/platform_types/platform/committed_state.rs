use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use std::sync::atomic::Ordering;
use std::thread::sleep;
use std::time::Duration;

/// How often a read runs at most when blocks are committed while it runs.
const MAX_READS: usize = 3;

/// How long a read waits for the platform state and the committed Drive state to be of the same
/// block.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CommittedStateWait {
    /// The time between two looks.
    pub(crate) interval: Duration,
    /// How many times it waits, over all its runs.
    pub(crate) max_waits: usize,
}

/// Why nothing was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StateNotCommitted {
    /// The platform state and the committed Drive state stayed at different blocks.
    Apart {
        /// The height of the platform state.
        state_block_height: u64,
        /// The height of the committed Drive state.
        committed_block_height: u64,
    },
    /// A block was committed during each run.
    KeepsChanging,
}

impl<C> Platform<C> {
    /// Runs `read` with a platform state that is of the same block as what it reads from Drive.
    ///
    /// Finalizing a block publishes the platform state, commits Drive, and then sets
    /// `committed_block_height_guard`. So `read` starts once the guard names the block of the
    /// platform state, and runs again when there is another platform state afterwards.
    pub(crate) fn read_committed_state<T>(
        &self,
        wait: CommittedStateWait,
        read: impl FnMut(&PlatformState) -> T,
    ) -> Result<T, StateNotCommitted> {
        self.read_committed_state_with_pauses(wait.max_waits, || sleep(wait.interval), read)
    }

    fn read_committed_state_with_pauses<T>(
        &self,
        max_pauses: usize,
        mut pause: impl FnMut(),
        mut read: impl FnMut(&PlatformState) -> T,
    ) -> Result<T, StateNotCommitted> {
        let committed_height = || self.committed_block_height_guard.load(Ordering::Acquire);
        let mut pauses = 0;
        for _ in 0..MAX_READS {
            // The loaded state may be the outdated one, so it is loaded again after each wait
            let state = loop {
                let state = self.state.load();
                let state_block_height = state.last_committed_block_height();
                let committed_block_height = committed_height();
                if state_block_height == committed_block_height {
                    break state;
                }
                if pauses >= max_pauses {
                    return Err(StateNotCommitted::Apart {
                        state_block_height,
                        committed_block_height,
                    });
                }
                pauses += 1;
                pause();
            };
            let result = read(&state);
            let state_after = self.state.load();
            if state_after.last_committed_block_height() == state.last_committed_block_height() {
                return Ok(result);
            }
        }
        Err(StateNotCommitted::KeepsChanging)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
    use std::sync::Arc;

    const WAIT: CommittedStateWait = CommittedStateWait {
        interval: Duration::from_millis(1),
        max_waits: 3,
    };

    fn publish_state<C>(platform: &Platform<C>, height: u64) {
        let mut state = PlatformState::clone(&platform.state.load());
        let block = ExtendedBlockInfoV0 {
            basic_info: BlockInfo {
                height,
                ..Default::default()
            },
            app_hash: [0; 32],
            quorum_hash: [0; 32],
            block_id_hash: [0; 32],
            proposer_pro_tx_hash: [0; 32],
            signature: [0; 96],
            round: 0,
        };
        state.set_last_committed_block_info(Some(block.into()));
        platform.state.store(Arc::new(state));
    }

    fn commit<C>(platform: &Platform<C>, height: u64) {
        platform
            .committed_block_height_guard
            .store(height, Ordering::Relaxed);
    }

    #[test]
    fn should_read_nothing_while_the_state_is_ahead_of_the_commit() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        publish_state(&platform, 1);

        let read = platform.read_committed_state(WAIT, |_| panic!("the block is not committed"));

        assert_eq!(
            read,
            Err::<(), _>(StateNotCommitted::Apart {
                state_block_height: 1,
                committed_block_height: 0,
            })
        );
    }

    #[test]
    fn should_read_once_the_block_is_committed() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        publish_state(&platform, 1);
        let mut pauses = 0;
        let mut heights = Vec::new();

        let read = platform.read_committed_state_with_pauses(
            3,
            || {
                pauses += 1;
                if pauses == 2 {
                    commit(&platform, 1);
                }
            },
            |state| heights.push(state.last_committed_block_height()),
        );

        assert_eq!(read, Ok(()));
        assert_eq!((pauses, heights), (2, vec![1]));
    }

    #[test]
    fn should_read_again_when_a_block_is_committed_meanwhile() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let mut heights = Vec::new();

        let read = platform.read_committed_state(WAIT, |state| {
            heights.push(state.last_committed_block_height());
            if heights.len() == 1 {
                publish_state(&platform, 1);
                commit(&platform, 1);
            }
            state.last_committed_block_height()
        });

        assert_eq!(read, Ok(1));
        assert_eq!(heights, [0, 1]);
    }

    #[test]
    fn should_not_take_what_was_read_while_a_block_is_being_committed() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let mut reads = 0;

        let read = platform.read_committed_state(WAIT, |_| {
            reads += 1;
            publish_state(&platform, 1);
        });

        assert_eq!(
            read,
            Err(StateNotCommitted::Apart {
                state_block_height: 1,
                committed_block_height: 0,
            })
        );
        assert_eq!(reads, 1);
    }

    #[test]
    fn should_give_up_when_a_block_is_committed_during_each_read() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let mut reads = 0;

        let read = platform.read_committed_state(WAIT, |state| {
            reads += 1;
            let next = state.last_committed_block_height() + 1;
            publish_state(&platform, next);
            commit(&platform, next);
        });

        assert_eq!(read, Err(StateNotCommitted::KeepsChanging));
        assert_eq!(reads, MAX_READS);
    }
}
