mod proposed;
mod validated;

use crate::{Balances, Blockchain};

pub use self::proposed::ProposedBlock;
pub use self::validated::ValidatorCache;

use marketplace_wallet::voting::EXPECTED_VOTERS;
pub use parking_lot::{MappedMutexGuard, Mutex, MutexGuard};

use std::{cmp::Ordering, println};
use tokio::sync::{Notify, RwLock, RwLockReadGuard};

use marketplace_primitives::{
    par_exec::Whiteroom, sync_final::{Block, BlockHeader, Proposal, Proposer, blockinfo::BlockInfo, voter::validator::ValidatedWR},
};

use marketplace_helpers::{
    functions, objects::{AgentResult, ID, IdHash},
};

// MAX whiteroom members for validators
const WHITEROOM_MAX: usize = functions::max_wr_size_from_expected(EXPECTED_VOTERS);

/// Contains
struct SyncLists {
    // Handle proposal
    proposed: ProposedBlock,

    validators: ValidatorCache
}

impl SyncLists {
    fn new() -> Self {
        Self {
            proposed: ProposedBlock::new(),
            validators: ValidatorCache::new(),
        }
    }

    fn update_validator_round(&mut self) {
        self.validators.update_round();
    }
}

struct NotifyObject {
    // Notify object to notify when proposal is full
    proposer_notify: Notify,

    // Notify object to notify when validator has reach consensus
    validator_notify: Notify,

    // Notify when validator cannot reach consensus
    validator_not_notify: Notify,
}

impl NotifyObject {
    fn new() -> Self {
        Self {
            proposer_notify: Notify::new(),
            validator_notify: Notify::new(),
            validator_not_notify: Notify::new(),
        }
    }
}

pub struct Mempool {
    // Object to notify synclist copletion
    notify: RwLock<Option<NotifyObject>>,

    // Sync final lists
    sync_lists: Mutex<Option<SyncLists>>,
}

impl Mempool {
    pub fn new() -> Self {
        Self {
            notify: RwLock::new(Some(NotifyObject::new())),
            sync_lists: Mutex::new(Some(SyncLists::new())),
        }
    }

    /// Lock sync lists to be able to access
    fn sync_lists(&self) -> MappedMutexGuard<'_, SyncLists> {
        MutexGuard::map(self.sync_lists.lock(), |list_opt| {
            list_opt.as_mut().unwrap()
        })
    }

    /// Acces notify as read only
    async fn notify(&self) -> RwLockReadGuard<'_, NotifyObject> {
        let guard = self.notify.read().await;

        RwLockReadGuard::map(guard, |notify_opt| notify_opt.as_ref().unwrap())
    }

    /// Clear Mempool sync lists entries
    pub async fn clear(&self) {
        {
            let mut list_opt = self.sync_lists.lock();

            // Add new synclists
            let _ = list_opt.take();
            *list_opt = Some(SyncLists::new());
        }

        let mut notify_opt = self.notify.write().await;

        // Add new notify
        let _ = notify_opt.take();
        *notify_opt = Some(NotifyObject::new());
    }

    /// Clear only validator sync list
    pub fn reset_validators(&self) {
        self.sync_lists().update_validator_round();
    }
}

// Async methods
// some check for full proposal or validator list
impl Mempool {
    /// If proposal list is full, get the proposal
    /// to be validated
    pub async fn wait_for_full_proposal(&self) {
        self.notify().await.proposer_notify.notified().await
    }

    /// If validated list has reached consensus, get blockinfo
    pub async fn wait_for_consensus_validated(&self) {
        self.notify().await.validator_notify.notified().await
    }

    /// If validated, do something real.
    pub async fn wait_for_failed_consensus_validated(&self) {
        self.notify().await.validator_not_notify.notified().await;
    }

    /// Get block info from a list of validators.
    /// If the mempool does not contain the chosen block
    /// fetch it from the network by request.
    pub fn get_blockinfo<B: Balances>(
        &self, 
        prev_header: BlockHeader, 
        chain: &Blockchain<B>
    ) -> BlockInfo {
        // Validators
        let validators = self.get_validators();

        // Get winning block id
        // Validators must be in consensus
        let block_id = *validators.winning_vote().unwrap().0;

        // Block agreed upon by validators must exist
        let block = if block_id == [0u8; 32] {
            Block::empty(&prev_header)
        } else {
            chain.get_cached_block(block_id).unwrap()
        };

        BlockInfo::new(
            block, 
            validators
        )
    }
}

// Getter methods 
impl Mempool {
    /// Check if proposal is full
    pub fn is_full_proposals(&self) -> bool {
        self.sync_lists().proposed.is_full()
    }

    // Get winner proposal
    pub fn get_winner_proposal(&self) -> Option<Proposal> {
        self.sync_lists().proposed.winner_proposal().cloned()
    }

    /// Compare proposers to find which one is to be proposed
    pub fn cmp_proposers(&self, proposer: &Proposer) -> Ordering {
        self.sync_lists().proposed.cmp_block_gdc(proposer)
    }

    /// Check if validator whiteroom is full
    pub fn is_consensus_validators(&self) -> bool {
        self.sync_lists().validators.is_consensus()
    }

    /// Get block info to put in blockchain
    pub fn get_validators(&self) -> Whiteroom<ValidatedWR, WHITEROOM_MAX> {
        self.sync_lists().validators.validators().clone()
    }

    pub fn validator_round(&self) -> usize {
        self.sync_lists().validators.round()
    }
}

// Setter methods
impl Mempool {
    /// Add a proposal to the MempoolState and update total subusers count
    pub async fn add_proposal(&self, proposal: &Proposal, subusers: u64) {
        let is_full = {
            let proposed = &mut self.sync_lists().proposed;

            proposed.add_proposal(proposal, subusers);

            proposed.is_full()
        };

        // Check if proposal is full
        if is_full {
            println!("Proposal Consensus Reached\n");

            self.notify().await.proposer_notify.notify_one();
        }
    }

     // Add winner header to mempool
    pub async fn add_winning_proposal(&self, proposal: Proposal, subusers: u64) {
        self.add_proposal(&proposal, subusers).await;

        self.sync_lists().proposed.update_winner(proposal);
    }

    // Update proposal count
    pub fn update_subusers(&self, subusers: u64) {
        self.sync_lists().proposed.update_subusers(subusers);
    }

    /// Add validator to mempool
    pub async fn add_validator(&self, validator: ValidatedWR) -> AgentResult<()> {
        let (is_consensus, can_consensus) = {
            let validators = &mut self.sync_lists().validators;

            validators.add_validator(validator)?;

            (validators.is_consensus(), validators.can_consensus())
        };

        // Check if validators has reached consensus
        if is_consensus {
            println!("Validator Consensus Reached\n");

            self.notify().await.validator_notify.notify_one();
        }

        // Check if validators can reach consensus
        if !can_consensus {
            self.notify().await.validator_not_notify.notify_one();
        }
        Ok(())
    }

    /// Update validator round by adding 1 to it
    pub fn update_validator_round(&self) {
        self.sync_lists().validators.update_round();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        fs,
        path::PathBuf,
        pin::Pin,
        sync::{Arc, Barrier, mpsc},
        task::{Context, Poll, Wake, Waker},
        thread,
        time::Duration,
    };

    use marketplace_helpers::objects::IdHash;
use marketplace_primitives::{
    Verify,
        sync_final::{Block, BlockBody, BlockHeader, Proposal, Validated, voter::validator::ValidatedWR},
    };
    use marketplace_wallet::Owner;
    use marketplace_wallet::voting::EXPECTED_VOTERS;
    use tokio::time::timeout;

    use crate::{Blockchain, DefaultBalances};

    use super::Mempool;

    fn test_db(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "marketplace_ledger_mempool_{name}_{}.db",
            std::process::id(),
        ));
        let _ = fs::remove_file(&path);
        path
    }

    fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
        struct NoopWake;
        impl Wake for NoopWake {
            fn wake(self: Arc<Self>) {}
        }

        let waker = Waker::from(Arc::new(NoopWake));
        let mut context = Context::from_waker(&waker);
        future.poll(&mut context)
    }

    fn proposal() -> Proposal {
        let owner = Owner::new_sig();
        let header = *Block::genesis().header();
        Proposal::new(&owner, header, &header.prev())
    }

    fn validated_for(proposal: &Proposal) -> ValidatedWR {
        let owner = Owner::new_sig();
        let seed = proposal.header().prev();
        let validated = Validated::new(&owner, Some(proposal.clone()), &seed, 0);
        ValidatedWR {
            validated,
            subusers: 1
        }
    }

    // Consensus on no proposal should produce an empty block extending the supplied header.
    #[tokio::test]
    async fn get_blockinfo_builds_empty_block_for_consensus_without_proposal() {
        let mempool = Mempool::new();
        let path = test_db("empty_consensus");
        let chain = Blockchain::<DefaultBalances>::init(&path).unwrap();
        let previous_header = chain.latest_header();
        let owner = Owner::new_sig();
        let threshold = marketplace_helpers::functions::bft_thresh(EXPECTED_VOTERS) as u64;
        let validated = Validated::new(&owner, None, &previous_header.id(), 0);

        mempool
            .add_validator(ValidatedWR {
                validated,
                subusers: threshold,
            })
            .await
            .expect("validator should be accepted");

        let blockinfo = mempool.get_blockinfo(previous_header, &chain);
        assert!(blockinfo.block().is_empty());
        assert_eq!(blockinfo.header().prev(), previous_header.id());
        assert!(blockinfo.validators().is_consensus());
        assert!(blockinfo.verify().is_ok());

        drop(chain);
        fs::remove_file(path).unwrap();
    }

    // Consensus on a proposed block should retrieve that block from the blockchain cache.
    #[tokio::test]
    async fn get_blockinfo_uses_cached_consensus_block() {
        let mempool = Mempool::new();
        let path = test_db("cached_consensus");
        let chain = Blockchain::<DefaultBalances>::init(&path).unwrap();
        let previous_header = chain.latest_header();
        let block = Block::empty(&previous_header);
        let owner = Owner::new_sig();
        let proposal = Proposal::new(&owner, *block.header(), &previous_header.id());
        let validated = Validated::new(
            &owner,
            Some(proposal),
            &previous_header.id(),
            0,
        );
        let threshold = marketplace_helpers::functions::bft_thresh(EXPECTED_VOTERS) as u64;

        chain.add_cached_block(block.clone());
        mempool
            .add_validator(ValidatedWR {
                validated,
                subusers: threshold,
            })
            .await
            .expect("validator should be accepted");

        let blockinfo = mempool.get_blockinfo(previous_header, &chain);
        assert_eq!(blockinfo.block().id(), block.id());
        assert_eq!(blockinfo.header().prev(), previous_header.id());
        assert!(blockinfo.validators().is_consensus());
        assert!(blockinfo.verify().is_ok());

        drop(chain);
        fs::remove_file(path).unwrap();
    }

    // A new mempool should contain no proposal to finalize.
    #[test]
    fn new_mempool_has_no_proposal() {
        let mempool = Mempool::new();

        assert!(mempool.get_winner_proposal().is_none());
    }

    // Adding a proposal should make it available for finalization.
    #[tokio::test]
    async fn added_proposal_can_be_retrieved() {
        let mempool = Mempool::new();

        mempool.add_winning_proposal(proposal(), 2).await;

        assert!(mempool.get_winner_proposal().is_some());
    }

    // Clearing the mempool should remove its current proposal and validator votes.
    #[tokio::test]
    async fn clear_removes_the_current_proposal() {
        let mempool = Mempool::new();
        mempool.add_winning_proposal(proposal(), 2).await;

        mempool.clear().await;

        assert!(mempool.get_winner_proposal().is_none());
        assert!(mempool.get_validators().members().next().is_none());
        assert!(!mempool.is_full_proposals());
    }

    // Proposal subusers should determine when proposal collection is full.
    #[tokio::test]
    async fn proposal_becomes_full_at_expected_voter_count() {
        let mempool = Mempool::new();

        mempool
            .add_proposal(&proposal(), EXPECTED_VOTERS as u64)
            .await;

        assert!(mempool.is_full_proposals());
    }

    // Updating subusers should make a partially populated proposal full.
    #[tokio::test]
    async fn update_subusers_completes_partial_proposal() {
        let mempool = Mempool::new();

        mempool.add_proposal(&proposal(), 1).await;
        mempool.update_subusers(EXPECTED_VOTERS as u64 - 1);

        assert!(mempool.is_full_proposals());
    }

    // Full proposal notification should wake a waiting task.
    #[tokio::test]
    async fn full_proposal_waiter_is_notified() {
        let mempool = Arc::new(Mempool::new());
        let waiter = Arc::clone(&mempool);

        let waiting = tokio::spawn(async move {
            waiter.wait_for_full_proposal().await;
        });

        mempool
            .add_proposal(&proposal(), EXPECTED_VOTERS as u64)
            .await;

        timeout(Duration::from_secs(2), waiting)
            .await
            .expect("proposal notification deadlocked")
            .expect("proposal waiter panicked");
    }

    // Adding a full proposal must release the sync-list lock before waiting
    // for notification access, so synchronous readers can still make progress.
    #[tokio::test]
    async fn add_proposal_releases_sync_lock_before_notification_wait() {
        let mempool = Arc::new(Mempool::new());
        let notification_guard = mempool.notify.write().await;
        let proposal = proposal();
        let mut adding = Box::pin(mempool.add_proposal(&proposal, EXPECTED_VOTERS as u64));

        // Poll once so the addition reaches its notification wait while the
        // write lock deliberately prevents it from acquiring a read lock.
        assert!(poll_once(adding.as_mut()).is_pending());

        let probe_mempool = Arc::clone(&mempool);
        let mut probe = tokio::task::spawn_blocking(move || {
            probe_mempool.is_full_proposals()
        });
        let probe_progress = timeout(Duration::from_millis(250), &mut probe).await;
        let probe_timed_out = probe_progress.is_err();

        drop(notification_guard);
        assert!(matches!(poll_once(adding.as_mut()), Poll::Ready(())));

        let proposal_exists = match probe_progress {
            Ok(result) => result.expect("proposal getter panicked"),
            Err(_) => probe.await.expect("proposal getter panicked"),
        };
        assert!(
            !probe_timed_out,
            "proposal addition held the sync-list lock while awaiting notification access"
        );
        assert!(proposal_exists);
    }

    // A proposal should be replaceable through the normal getter and tally API.
    #[tokio::test]
    async fn latest_added_proposal_is_retrieved() {
        let mempool = Mempool::new();
        let first_owner = Owner::new_sig();
        let second_owner = Owner::new_sig();
        let header = *Block::genesis().header();
        let seed = header.prev();
        let first = Proposal::new(&first_owner, header, &seed);
        let second = Proposal::new(&second_owner, header, &seed);
        let second_pk = second_owner.pk().to_vec();

        mempool.add_winning_proposal(first, 1).await;
        mempool.add_winning_proposal(second, 1).await;

        let retrieved = mempool
            .get_winner_proposal()
            .expect("proposal should exist");
        assert_eq!(retrieved.voter().pk(), second_pk);
        assert_eq!(retrieved.header().id(), header.id());
        assert_eq!(
            mempool.cmp_proposers(retrieved.voter()),
            std::cmp::Ordering::Equal,
        );
    }

    // Clearing validators should remove votes regardless of which proposal they support.
    #[tokio::test]
    async fn clear_validators_removes_all_votes() {
        let mempool = Mempool::new();
        let owner = Owner::new_sig();

        let retained_proposal = proposal();
        mempool
            .add_winning_proposal(retained_proposal.clone(), 1)
            .await;
        mempool
            .add_validator(validated_for(&retained_proposal))
            .await
            .expect("retained validator should be accepted");

        let next_header = BlockHeader::new(Block::genesis().header(), &BlockBody::new(Vec::new()));
        let mismatched_proposal = Proposal::new(&owner, next_header, &next_header.prev());
        mempool
            .add_validator(validated_for(&mismatched_proposal))
            .await
            .expect("mismatched validator should be accepted");

        mempool.reset_validators();

        let validators = mempool.get_validators();
        assert_eq!(validators.len(), 0);
        assert!(validators.members().next().is_none());
    }

    // Duplicate validators should be rejected without deadlock or a second insertion.
    #[tokio::test]
    async fn duplicate_validator_is_rejected() {
        let mempool = Mempool::new();
        let proposal = proposal();
        let validated = validated_for(&proposal);

        mempool
            .add_validator(validated.clone())
            .await
            .expect("first validator should be accepted");

        let duplicate = mempool.add_validator(validated).await;

        assert!(duplicate.is_err());
        assert_eq!(mempool.get_validators().len(), 1);
    }

    // Adding the validator that reaches consensus must release the sync-list
    // lock before awaiting notification access, leaving synchronous readers
    // able to inspect the validator set.
    #[tokio::test]
    async fn add_validator_releases_sync_lock_before_notification_wait() {
        let mempool = Arc::new(Mempool::new());
        let proposal = proposal();
        let threshold = marketplace_helpers::functions::bft_thresh(EXPECTED_VOTERS);

        for _ in 0..threshold - 1 {
            mempool
                .add_validator(validated_for(&proposal))
                .await
                .expect("validator should be accepted before consensus");
        }

        let notification_guard = mempool.notify.write().await;
        let mut adding = Box::pin(mempool.add_validator(validated_for(&proposal)));

        // Poll once to reach the consensus notification wait while the write
        // lock prevents notification access.
        assert!(poll_once(adding.as_mut()).is_pending());

        let probe_mempool = Arc::clone(&mempool);
        let mut probe =
            tokio::task::spawn_blocking(move || probe_mempool.get_validators().len());
        let probe_progress = timeout(Duration::from_millis(250), &mut probe).await;
        let probe_timed_out = probe_progress.is_err();

        drop(notification_guard);
        assert!(matches!(poll_once(adding.as_mut()), Poll::Ready(Ok(()))));

        let validator_count = match probe_progress {
            Ok(result) => result.expect("validator getter panicked"),
            Err(_) => probe.await.expect("validator getter panicked"),
        };
        assert!(
            !probe_timed_out,
            "validator addition held the sync-list lock while awaiting notification access"
        );
        assert_eq!(validator_count, threshold);
    }

    // Concurrent proposals and clears must finish and must not leave the mempool
    // mutex or notification lock in an inaccessible state.
    #[tokio::test]
    async fn concurrent_operations_make_progress_without_deadlock() {
        let mempool = Arc::new(Mempool::new());
        let workers = 16;
        let start = Arc::new(Barrier::new(workers + 1));
        let mut tasks = Vec::new();
        let (sender, receiver) = mpsc::channel();

        for _ in 0..workers {
            let mempool = Arc::clone(&mempool);
            let start = Arc::clone(&start);
            let sender = sender.clone();
            tasks.push(thread::spawn(move || {
                let runtime =
                    tokio::runtime::Builder::new_current_thread()
                        .build()
                        .expect("failed to create Tokio runtime");

                start.wait();
                runtime.block_on(async {
                    let new_proposal = proposal();
                    let validator_votes =
                        marketplace_helpers::functions::bft_thresh(EXPECTED_VOTERS) as u64;

                    for _ in 0..3 {
                        // Full proposals and consensus-reaching validators both
                        // exercise the notification-lock path while clears race.
                        mempool
                            .add_winning_proposal(
                                new_proposal.clone(),
                                EXPECTED_VOTERS as u64,
                            )
                            .await;
                        let _ = mempool.get_winner_proposal();
                        mempool.update_subusers(1);
                        let _ = mempool.cmp_proposers(new_proposal.voter());

                        let validator_owner = Owner::new_sig();
                        let seed = new_proposal.header().prev();
                        let validated = Validated::new(
                            &validator_owner,
                            Some(new_proposal.clone()),
                            &seed,
                            0
                        );
                        
                        mempool
                            .add_validator(ValidatedWR {
                                    validated,
                                    subusers: validator_votes
                                }
                            )
                            .await
                            .expect("consensus validator should be accepted");

                        let _ = mempool.get_validators();
                        mempool.clear().await;
                    }
                });

                sender.send(()).expect("concurrency test receiver dropped");
            }));
        }
        drop(sender);

        start.wait();
        for _ in 0..workers {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("concurrent mempool operations deadlocked");
        }
        for task in tasks {
            task.join().expect("concurrent mempool task panicked");
        }

        mempool.clear().await;
        assert!(mempool.get_winner_proposal().is_none());
        assert!(mempool.get_validators().members().next().is_none());
    }
}
