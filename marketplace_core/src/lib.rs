//! # Marketplace Core
//!
//! `marketplace core` is the root package of the Marketplace project. This package initializes the `Core` data structure
//! which manages the state of a marketplace node comprising of the following.
//!
//! ## Live State
//!
//! `Live State` is an in memory data pool - `Mempool` that stores and manages unfinalized Contracts similar
//! to the bitcoin mempool. A `Job Contract` in the `Mempool` can be mutated as the network listens for state change messages
//! from the network, and the storage is temporary.
//!
//! When the network finalizes a `Contract`, it can be put in a block which represents dead storage (unchanging state).
//!
//! ## Dead State
//!
//! `Dead State` is the the data structure that stores and manages finalized Contracts which is the
//! `Block chain`. The data in the `Dead State` is permanent, and cannot be changed.
//!
//! ## Financial State
//!
//! `Financial State` is the state of account balances on the network. This data structure keeps track of
//! the remainder asset of every owner on the network.
//!
//!
//! The `Core` data structure manages state by listening for event messages from peers, and updating the state accordingly.
//!
//! The event messages include the following:
//! `Work Pointer` message
//! `Result Pointer` message
//! `Tx Contract` message
//! `Proposer` message
//! `Validator` message

use std::{
    cmp::Ordering,
    format,
    sync::{Arc, Mutex},
    time::Duration,
    todo, vec,
};

use marketplace_helpers::{
    functions,
    objects::{AgentResult, Epoch, IdHash, EPOCH_DURATION, VOTER_DURATION},
};
use marketplace_ledger::{Balances, Blockchain, Jobs, Mempool};
use marketplace_p2p::{ProtocolMessage, channel::NetworkHandle, message::{NetworkRequest, NetworkResponse}};
use marketplace_primitives::{
    Verify, par_exec::{Contract, JobContract, ResultPtr, TxContract}, sync_final::{
        Block, BlockBody, BlockHeader, Proposal, Validated, blockinfo::BlockInfo, voter::{Voter, validator::ValidatedWR},
    },
};
use marketplace_wallet::{voting, Key, Owner};
use marketplace_worker::Worker;
use tokio::{task::JoinHandle, time};

/// This is the `Core` data structure that manages the state of the Marketplace node.
///
/// The state comprises of the `Mempool` which stores live state, the `Blockchain` which
/// is the dead state, and the `Financial State` .
///
/// The `Core` data structure methods handle incoming messages from the network
/// by validating the messages, and handing them over to the appropiate
/// state data structure (block chain or mempool) to handle.
pub struct Core<B: Balances + Send + Sync> {
    // Blockchain representing dead state
    chain: Arc<Blockchain<B>>,

    // Cache of active jobs
    jobs: Jobs,

    // Mempool containing finalized contracts
    mempool: Mempool,

    // Worker that executes a VDF, and a Job

    // Node authentication
    owner: Owner,

    // Network to broadcast messages
    network: NetworkHandle,

    // Sync final future
    sync_final: Mutex<Option<JoinHandle<()>>>,
}

impl<B: Balances + Send + Sync + 'static> Core<B> {
    /// Initialize a new `Core` object
    /// which comprises of initializing the
    /// `Live`, `Dead`, and Financial states.
    ///
    /// This method also takes as a parameter a worker that implements
    /// the `Worker` trait. This worker executes jobs and whiteroom challenges
    /// on behalf of the nodes.
    ///
    /// The `owner` is used to authenticate a node, and it is used to vote
    /// as proposer or validator of blocks on the network.
    pub fn new(chain: Arc<Blockchain<B>>, owner: Owner, network: NetworkHandle) -> Arc<Self> {
        // Initialize the blockchain as the dead state

        // TODO: Update chain with blocks from network first
        // if the blockchain is not up to date

        // Initialize new mempool to act as live state
        // keeping track of finalized contracts.
        let mempool = Mempool::new();

        // Handle active jobs
        let jobs = Jobs::new();

        // A Worker is also included to execute jobs
        // and solve whiteroom challenges.
        let core = Arc::new(Self {
            chain,
            jobs,
            mempool,
            owner,
            network,
            sync_final: Mutex::new(None),
        });

        let core_clone = Arc::clone(&core);
        let handle = tokio::spawn(async move {
            core_clone.handle_sync_final().await;
        });

        *core.sync_final.lock().unwrap() = Some(handle);

        core
    }

    /// Reset Sync task by replacing it with a fresh task
    /// aborting the old one.
    pub async fn reset_sync(self: Arc<Self>) {
        // Get sync task handle
        let mut handle_guard = self.sync_final.lock().unwrap();

        // Take handle whch should always be Some
        let handle = handle_guard.take().unwrap();
        handle.abort();

        // Assign new version of task
        let core_clone = Arc::clone(&self);

        *handle_guard = Some(tokio::spawn(async move {
            core_clone.handle_sync_final().await;
        }));
    }

    /// Handle `Messages` from the network and update `Core` state based on the type of message.
    ///
    /// The message handler must return an `Error` to indicate an invalid message
    /// so that the caller does not resend the message to it's peers.
    ///
    /// The objects in the `Messages` passed to this function must be verifiable (`Verify` trait)
    pub async fn handle_message(&self, message: ProtocolMessage) -> AgentResult<()> {
        // Handle message type
        match message {
            ProtocolMessage::Job(jobctr) => self.handle_job(jobctr),
            ProtocolMessage::Result(result, key) => self.handle_result_ptr(result, key),
            ProtocolMessage::Tx(txctr) => self.handle_bill(txctr),
            ProtocolMessage::Proposal(proposal) => self.handle_proposal(proposal).await,
            ProtocolMessage::Validator(validated) => self.handle_validated(validated).await,
        }
    }

    /// Handle requests from anywhere
    pub async fn handle_request(&self, req: NetworkRequest, req_id: String) -> AgentResult<()> {
        let res = match req {
            NetworkRequest::GetBlockInfo(index) => {
                if index == 0 {
                    NetworkResponse::NotFound
                } else {
                    NetworkResponse::BlockInfo(
                        self.chain.get_blockinfo_by_index(index).unwrap()
                    )
                }
            },
            NetworkRequest::GetProposal(id) => {
                NetworkResponse::Proposal(
                    self.mempool.get_proposal_by_block_id(id)
                )
            },
        };

        self.network.respond(res, req_id).await.map_err(|err| err.to_string())?;

        Ok(())
    }
}

// Handle network messages
impl<B: Balances + Send + Sync> Core<B> {
    /// ## Work Pointer Handler
    ///
    /// A `Work Pointer` is sent to the network to initialize a `Job` similar to a Job post.
    ///
    /// To handle a `Work Pointer`, this handler does the following:
    ///
    /// - **Verify the `Work Pointer`**
    ///   
    ///   To do this, we ensure the `Block Header` referenced by the `Work Pointer` exists by fetching it from the
    ///   blockchain. If the `Block Header` is more than two epochs old, the `Job` is considerd expired. If the `Block Header`
    ///   does not exist, the handler returns an error that can be handled by the caller.
    ///
    /// - **Initialize a `Job Contract`**
    ///   If the `Work Pointer` is verified, a `Job Contract` is created with the `Work Pointer` as the input
    ///   and an empty output (Where output is the `Whiteroom`). the `Job Contract` is handed over to the
    ///   `Mempool` to be handled.
    ///
    ///   If the `Work Pointer` is expired, the `Job Contract` is stored in the mempool, but never executed.
    ///   The node simply waits on the results of the `Job`. God bless.
    fn handle_job(&self, jobctr: JobContract) -> AgentResult<()> {
        // Fetch blockheader from blockchain
        let blk_hdr = *jobctr.blk_hdr();

        // referenced by workptr
        if !self.chain.is_block(&blk_hdr).unwrap() {
            return Err(format!("Error: Block header does not exist"));
        };

        // Get list of utxos refernced by the job as inputs
        // if any error occurs, the utxo's should be returned to state
        let utxos = self.chain.get_workptr_utxos(&jobctr)?;

        // Store job contract in jobs to be handled
        self.jobs.add_contract(jobctr, utxos);

        // If workptr is recent, execute it with worker
        if self.chain.is_recent(blk_hdr.id()) {
            // TODO: Execute work
        }

        Ok(())
    }

    /// ## Result Pointer Handler
    ///
    /// The `Result Pointer` is sent to the network as a result of a Job.
    ///
    /// To handle the `Result Pointer`, simply hand it over to a mempool handler
    /// that returns an `Error` if any problem occurs. (See Mempool)
    ///
    /// If result pointer, revert job.
    fn handle_result_ptr(&self, result: ResultPtr, key: Key) -> AgentResult<()> {
        // Verify result pointer ownership using key
        let result_owner = result.witness();
        result_owner.unlock(&key, &result.id())?;

        // Get jobctr from Jobs cache
        let job_id = result.work_id();
        let can_consensus;
        let is_consensus;

        // Update job
        // this is put in a new scope due to borrowing rules!
        {
            let mut ref_job = self.jobs.get_mut_job(&job_id)?;
            let (job, _) = ref_job.value_mut();

            // Add result pointer to job
            // and the auth object
            job.add_result(result)?;
            job.add_auth(result_owner, key);

            can_consensus = job.can_consensus();
            is_consensus = job.is_consensus();
        }

        // If job contract has reached consensus, handle consensus
        if is_consensus {
            self.jobs.handle_consensus(job_id);
        }

        // If job cannot reach consensus, withdraw job
        // revert utxo state
        if !can_consensus {
            let (_, utxos) = self
                .jobs
                .take_job(&job_id)
                .expect("Illegal: Contract should still exist");

            self.chain.revert_jobctr_utxos(utxos);
        }

        Ok(())
    }

    // Handle bill
    fn handle_bill(&self, txctr: TxContract) -> AgentResult<()> {
        // Get each transaction inputs from the
        self.chain.get_bill_utxos(&txctr)?;

        // TODO: Add TxContract to chain
        self.chain.add_ctrs(vec![Contract::TX(txctr)]);

        Ok(())
    }

    // TODO: Handle received block
    async fn handle_proposal(
        &self,
        proposal: Proposal,
    ) -> AgentResult<()> {
        // Verify auth
        proposal.verify()?;

        let mempool = &self.mempool;

        // Subusers must be greater than 0
        let subusers = self.verify_voter(proposal.voter())?;

        if subusers > 0 {
            // Proposer should be accepted if it contains the block
            // with the highest new gdc extension to the blockchain
            // Equality of gdc is handled by this method, such that only for
            // proposals containing the same block does the method return Ordering::Equal.
            let Ordering::Greater = mempool.cmp_proposers(proposal.voter()) else {
                // Update subuser count
                mempool.update_subusers(subusers);
                return Ok(());
            };

            // Validate contracts in a proposal block by checking if
            // contracts exists in chain cache, if not the contract updates state,
            // and is added to cache
            self.validate_block(proposal.block())?;

            // Add proposal to mempool and update subusers
            mempool.add_proposal(proposal, subusers).await;

            Ok(())
        } else {
            return Err(format!("Err: Proposal is not valid"));
        }
    }

    // Handle received validator
    async fn handle_validated(
        &self,
        validated: Validated,
    ) -> AgentResult<()> {
        let mempool = &self.mempool;

        // Authenticate validator
        validated.verify()?;

        // Ensure subusers match validated count
        // Subusers must be greater than 0
        let subusers = self.verify_voter(validated.voter())?;

        if subusers > 0 {
            // Add validated to mempool and update subusers
            mempool.add_validator(ValidatedWR {
                validated: validated,
                subusers
            }).await?;

            Ok(())
        } else {
            return Err(format!("Err: Validator is not valid"));
        }
    }

    // TODO: Handle new block header to the state
    // Also update blockchain to accomodate new chosen block
}

// Handle methods for blocks
impl<T: Balances + Send + Sync> Core<T> {
    // compare received block index with node's latest index
    // and handle accordingly
    fn compare_chain(&self, header: &BlockHeader) -> AgentResult<()> {
        let latest_header = self.chain.latest_header().unwrap();
        let chain_tip = latest_header.index() + 1;
        
        // Ensure block references prev header
        match chain_tip.cmp(&header.index()) {
            Ordering::Greater => {
                // If chain tip index header is greater than received block
                // index, then return error
                return Err(format!("Error: Expired Block"));
            }
            Ordering::Less => {
                // TODO: Request missing blocks stream
                // staring from chain tip index
                todo!();

                // After receiving all the blocks
                // compare this block header with the new latest
                // block
                

                // If still more than, return error
            }
            Ordering::Equal => {
                if header.prev() != latest_header.id() {
                    Err(format!(
                        "Err: Invalid blockinfo addition to chain"
                    ))
                } else {
                    Ok(())
                }
            },
        }
    }

    // Validate proposal
    pub fn verify_voter(&self, voter: &impl Voter) -> AgentResult<u64> {
        // Comapre chain first
        self.compare_chain(&voter.header())?;

        // Get subusers and blockheader
        Ok(self.get_subusers(voter)?)
    }

    /// Validate a blockinfo
    pub fn validate_blockinfo(&self, blockinfo: &BlockInfo) -> AgentResult<()> {
        // Verify validators
        for validator in blockinfo.validators().members() {
            let validated = &validator.validated;

            // Verify owner of validated
            validated.verify()?;

            // Verify subusers in validated
            if self.verify_voter(validated.voter())? < 1 {
                return Err(format!(
                    "Err: Invalid validator"
                ))
            };
        }

        // The validators in a blockinfo must reach consensus on a block
        let consensus_header = blockinfo
            .header()
            .ok_or("Error: Blockinfo not in consensus")?;

        // Verify proposal
        if let Some(proposal) = blockinfo.proposal() {
            // Ensure consensus header matches with proposal
            if proposal.block().header().id() != consensus_header.id() {
                return Err(format!(
                    "Err: Blockinfo proposal block must be agreed upon by validators"
                ));
            }

            // Verify owner of proposal
            proposal.verify()?;

            // Validate proposer in proposal
            self.verify_voter(proposal.voter())?;

            // Validate block
            self.validate_block(proposal.block())?;
        } else {
            // If no proposal, expect an empty block to be the header
            let prev_header = self.chain.latest_header().unwrap();

            let expected = Block::empty(&prev_header);

            if expected.header().id() != consensus_header.id() {
                return Err(format!(
                    "Error: A blockinfo with no proposal should agree on an empty block"
                ));
            }
        }

        Ok(())
    }

    /// Validate block, and ensure every contract is valid, and can be gotten from state
    pub fn validate_block(&self, block: &Block) -> AgentResult<()> {
        // Check block index and match against local blockchain
        if self.chain.len() != block.index() {
            return Err(format!("Error: Block index is not the next in chain"));
        }

        for ctr in block.iter() {
            // Verify contract
            ctr.verify()?;

            // If contract exists in cache, the contract
            // is already valid with respect to utxo state.
            // Move on!
            let None = self.chain.cache().get(&ctr.id()) else {
                continue;
            };

            // If contract is a Job Contract, check if it exists in
            // jobs list.
            // If it exists, then add the complete job contract to chain cache, and remove
            // job from joblist
            if let Contract::JOB(jobctr) = ctr {
                let Some(_) = self.jobs.take_job(&jobctr.id()) else {
                    self.chain.add_ctrs(vec![ctr.clone()]);
                    continue;
                };
            }

            // Given that contract has not been found in any local storage
            // we can now add the contract to chain cache after removing it's
            // spent utxo from utxo state
            match ctr {
                Contract::JOB(jobctr) => {
                    // block referenced by workptr should exist
                    if !self.chain.is_block(&jobctr.blk_hdr()).unwrap() {
                        return Err(format!(
                            "Error: Block {} does not exist in Blockchain",
                            functions::from_bytes(&jobctr.blk_hdr().id())
                        ));
                    };

                    // If error removing spent utxos, return Err
                    let _ = self
                        .chain
                        .get_workptr_utxos(jobctr)?;
                }
                Contract::TX(txctr) => {
                    let _ = self.chain.get_bill_utxos(txctr)?;
                }
            }

            // Add ctr to cache after removing utxos
            // from state
            self.chain.add_ctrs(vec![ctr.clone()]);
        }

        Ok(())
    }

    /// Try to generate a new `Block` form a list of finalized `Contracts`
    /// to send to the network
    ///
    /// A `Block` can only be valid to send to the rest of the network
    /// if the current node is chosen as a block proposer
    async fn propose_block(&self) -> Option<Proposal> {
        let block = self.chain.new_block();

        // Attempt proposal to
        // send to the network.
        let proposal = Proposal::new(&self.owner, block);

        // If subusers is greater than 0, node has been chosen to propose
        // block.
        if self.get_subusers(proposal.voter()).ok()? > 0 {
            // Add proposal to mempool
            self.handle_proposal(proposal.clone()).await.unwrap();

            // Return proposal
            Some(proposal)
        } else {
            None
        }
    }

    /// Attempt to vote an a `Block` that has been observed
    /// to be the highest new gdc addition to the chain
    /// by sending it's `BlockHeader` to the network as a finalized `Block`
    async fn finalize_block(&self, proposal_opt: Option<Proposal>) -> Option<Validated> {
        // If there is no proposal, send an empty block header as validator
        let header;

        if let Some(proposal) = proposal_opt {
            // Get header from proposer
            header = *proposal.block().header();
        } else {
            // Build validator using empty block
            let latest_header = self.chain.latest_header().unwrap();

            // Empty block
            let block = Block::new(&latest_header, BlockBody::empty());
            header = *block.header()
        };

        // Build validator using block id (header hash)
        let validated = Validated::new(&self.owner, header);

        // Subusers
        let subusers = self.get_subusers(validated.voter()).ok()?;

        // Get subusers using VRF output from validator
        // If subusers is greater than 0, node has been chosen to vote on
        // block being finalized.
        if subusers > 0 {
            // Add validated to mempool
            self.handle_validated(validated.clone()).await.unwrap();

            // Send validated to network
            Some(validated)
        } else {
            None
        }
    }

    /// Get subusers using VRF ouptput
    fn get_subusers(&self, voter: &impl Voter) -> AgentResult<u64> {
        // User gdc balance
        let user_amount = self.chain.gdc_balance(voter.owner());

        // User total currency
        let total_currency = self
            .chain
            .total_gdc()
            .expect("Error: Could not fetch total goldcoin data from blockchain");

        voting::subusers_count(voter.get_vrf_opt()?, user_amount, total_currency)
    }
}

// Handle async methods that can be spawned as tasks
impl<T: Balances + Send + Sync> Core<T> {
    /// This is the action to be taken every epoch by the marketplace node.
    ///
    /// This method takes a list of finalized `Contracts` from the network
    /// and bundles it into a `Block`.
    ///
    /// The `Block` is then added to the cached blocks in the blockchain
    /// to be proposed.
    ///
    /// This process happens every epoch in a constant loop
    pub fn handle_epoch(&self) {
        // Add ctrs to cache
        self.chain.add_ctrs(self.jobs.get_pending_jobs());
    }

    /// Handle Synchronous finalization
    pub async fn handle_sync_final(&self) {
        let mempool = &self.mempool;
        let prev_header = self.chain.latest_header().unwrap();

        loop {
            // Wait for epoch time
            time::sleep(Duration::from_millis(EPOCH_DURATION)).await;

            // Handle epoch
            self.handle_epoch();

            // Prepare a new block
            if let Some(proposal) = self.propose_block().await {
                // Propose to network
                self.network
                    .broadcast(
                        ProtocolMessage::Proposal(proposal)
                    )
                    .await
                    .expect("Err: Unable to send proposal");
            }

            // If mempool proposers is not full,
            // Wait up to time limit for a full proposal, after grap whatever
            // proposal is available
            let _ = time::timeout(
                Duration::from_millis(VOTER_DURATION),
                mempool.wait_for_full_proposal(),
            )
            .await;

            // Always attempt validation until an agreement
            // has been reached by the network on the block with
            // the highest new gdc.
            let blockinfo = loop {
                if let Some(validated) = self.finalize_block(mempool.get_proposal()).await {
                    // Send validator to network
                    self.network
                        .broadcast(
                            ProtocolMessage::Validator(validated)
                        )
                        .await
                        .expect("Err: Unable to send Validated");
                }

                // Race consensus success against consensus failure, bounded by a timeout limit
                let outcome = time::timeout(Duration::from_millis(VOTER_DURATION), async {
                    tokio::select! {
                        blockinfo = mempool.wait_for_consensus_validated() => Some(blockinfo),
                        _ = mempool.wait_for_failed_consensus_validated() => None,
                    }
                })
                .await;

                // Only break if we didn't time out (Ok) AND consensus succeeded (Some)
                if let Ok(Some(blockinfo)) = outcome {
                    break blockinfo;
                }

                // Clear validator list to start loop again
                mempool.clear_validators();
            };

            // Verify blockinfo (which should not fail) and publish to blockchain
            blockinfo.verify(prev_header).unwrap();
            self.chain.publish_blockinfo(blockinfo).unwrap();

            // clear mempool to start handle_sync again
            mempool.clear().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::{
        fs,
        sync::{mpsc, Arc, Barrier},
        thread,
        time::Duration,
    };

    use marketplace_helpers::objects::{AgentResult, IdHash, WU};
    use marketplace_ledger::{Blockchain, DefaultBalances, State};
    use marketplace_p2p::{
        ProtocolMessage, channel,
        message::{NetworkCommand, NetworkRequest, NetworkResponse},
    };
use marketplace_primitives::sync_final::voter::validator::ValidatedWR;
use marketplace_primitives::{
        par_exec::{
            Bill, Contract, ExecuteTime, JobContract, Tx, TxContract, TxIdentifier, TxOpt,
            TxOptRef, Whiteroom, WorkPtr,
        },
        sync_final::{
            blockinfo::BlockInfo, voter::Voter, Block, BlockBody, BlockHeader, Proposal,
            Validated,
        },
        Verify,
    };
    use marketplace_wallet::Owner;

    use super::Core;

    fn test_db(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "marketplace_core_{name}_{}_{:?}.db",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_file(&path);
        path
    }

    fn core(
        name: &str,
    ) -> (
        std::path::PathBuf,
        tokio::runtime::Runtime,
        Arc<Core<DefaultBalances>>,
    ) {
        let path = test_db(name);
        let chain = Arc::new(Blockchain::init(&path, State::<DefaultBalances>::new()).unwrap());

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime_guard = runtime.enter();
        let (network_handle, _inbound, mut network_channels) = channel::channels(16);
        tokio::spawn(async move {
            while network_channels.outbound.recv().await.is_some() {}
        });
        let core = Core::new(chain, Owner::new_sig(), network_handle);

        (path, runtime, core)
    }

    fn core_with_commands(
        name: &str,
    ) -> (
        std::path::PathBuf,
        tokio::runtime::Runtime,
        Arc<Core<DefaultBalances>>,
        tokio::sync::mpsc::Receiver<NetworkCommand>,
    ) {
        let path = test_db(name);
        let chain = Arc::new(Blockchain::init(&path, State::<DefaultBalances>::new()).unwrap());

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime_guard = runtime.enter();
        let (network_handle, _inbound, network_channels) = channel::channels(16);
        let core = Core::new(chain, Owner::new_sig(), network_handle);

        (path, runtime, core, network_channels.outbound)
    }

    fn core_with_test_genesis(
        name: &str,
        owner: &Owner,
    ) -> (
        std::path::PathBuf,
        tokio::runtime::Runtime,
        Arc<Core<DefaultBalances>>,
    ) {
        let path = test_db(name);
        let genesis = Block::test_genesis(owner);
        let chain = Arc::new(
            Blockchain::test(&path, State::<DefaultBalances>::new(), genesis).unwrap(),
        );

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime_guard = runtime.enter();
        let (network_handle, _inbound, mut network_channels) = channel::channels(16);
        tokio::spawn(async move {
            while network_channels.outbound.recv().await.is_some() {}
        });
        let core = Core::new(chain, owner.clone(), network_handle);

        (path, runtime, core)
    }

    // A block-info query should return a finalized block stored after genesis.
    #[test]
    fn handle_request_returns_stored_blockinfo() {
        let (path, runtime, core, mut commands) = core_with_commands("request_genesis_info");
        let next_block = Block::empty(&core.chain.latest_header().unwrap());
        let info = consensused_blockinfo(&core, *next_block.header(), 1, None);
        core.chain.publish_blockinfo(info).unwrap();
        runtime
            .block_on(core.handle_request(NetworkRequest::GetBlockInfo(1), "stored".into()))
            .unwrap();

        assert!(matches!(
            commands.try_recv(),
            Ok(NetworkCommand::Response {
                req_id,
                res: NetworkResponse::BlockInfo(Some(_)),
            }) if req_id == "stored"
        ));
        fs::remove_file(path).unwrap();
    }

    // A missing block-info index should return an empty result rather than panic.
    #[test]
    fn handle_request_returns_none_for_unknown_blockinfo() {
        let (path, runtime, core, mut commands) = core_with_commands("request_missing_info");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(core.handle_request(
                NetworkRequest::GetBlockInfo(99),
                "missing".into(),
            ))
        }));
        let response = commands.try_recv().ok();
        fs::remove_file(path).unwrap();

        assert!(
            result.is_ok(),
            "requesting a missing block-info index should not panic"
        );
        assert!(matches!(
            response,
            Some(NetworkCommand::Response {
                req_id,
                res: NetworkResponse::BlockInfo(None),
            }) if req_id == "missing"
        ));
    }

    // An unknown proposal ID should be answered with an empty proposal result.
    #[test]
    fn handle_request_returns_none_for_unknown_proposal() {
        let (path, runtime, core, mut commands) = core_with_commands("request_missing_proposal");
        runtime
            .block_on(core.handle_request(
                NetworkRequest::GetProposal([99; 32]),
                "proposal".into(),
            ))
            .unwrap();

        assert!(matches!(
            commands.try_recv(),
            Ok(NetworkCommand::Response {
                req_id,
                res: NetworkResponse::Proposal(None),
            }) if req_id == "proposal"
        ));
        fs::remove_file(path).unwrap();
    }

    fn work_job(owner: &Owner, address: u8) -> JobContract {
        let work = WorkPtr::new(
            [address; 32],
            marketplace_helpers::objects::WorkSize::build(WU::try_from(10_000).unwrap()).unwrap(),
            vec![TxOptRef::new([255; 32], 0)],
            owner.as_wr_lock(),
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        JobContract::new(work)
    }

    fn fund_owner(core: &Core<DefaultBalances>, owner: &Owner, amount: WU) -> TxOptRef {
        let funding_tx = Tx::new(
            0,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(owner.as_lock(), amount)]),
        );
        let reference = TxOptRef::new(funding_tx.id(), 0);
        core.chain.state().put_opts(&funding_tx);
        reference
    }

    fn spending_bill(reference: TxOptRef, owner: &Owner, amount: WU) -> Bill {
        Bill::new(vec![Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![reference]),
            Some(vec![TxOpt::new(owner.as_lock(), amount)]),
        )])
    }

    // Build an authenticated consensus of validators for a specific header.
    // The supplied weight is repeated to reach a deterministic winning vote.
    fn consensused_blockinfo(
        core: &Core<DefaultBalances>,
        header: BlockHeader,
        weight: u64,
        proposal: Option<Proposal>,
    ) -> BlockInfo {
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        let threshold = marketplace_helpers::functions::bft_thresh(25);

        for _ in 0..threshold {
            let owner = Owner::new_sig();
            fund_owner(core, &owner, WU::GDC());
            let validated = Validated::new(&owner, header);
            validators
                .add_member(ValidatedWR {validated, subusers: weight})
                .unwrap();
        }

        BlockInfo::new(proposal, validators)
    }

    // An empty validator set cannot satisfy BlockInfo consensus verification.
    #[test]
    fn validate_blockinfo_rejects_empty_validator_set() {
        let (path, _runtime, core) = core("validate_blockinfo_empty");
        let info = BlockInfo::new(None, Whiteroom::<ValidatedWR, 33>::new());

        assert_eq!(
            core.validate_blockinfo(&info).unwrap_err(),
            "Error: Blockinfo not in consensus",
        );
        fs::remove_file(path).unwrap();
    }

    // A below-threshold validator set must fail after its validator proof is verified.
    #[test]
    fn validate_blockinfo_rejects_below_threshold_consensus() {
        let (path, _runtime, core) = core("validate_blockinfo_below_threshold");
        let header = BlockHeader::new(Block::genesis().header(), &BlockBody::new(Vec::new()));
        let threshold = marketplace_helpers::functions::bft_thresh(25);
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        let owner = Owner::new_sig();
        fund_owner(&core, &owner, WU::GDC());
        let validated = Validated::new(&owner, header);
        validators
            .add_member(ValidatedWR {
                validated,
                subusers: (threshold - 1) as u64,
            })
            .unwrap();
        let info = BlockInfo::new(None, validators);

        assert_eq!(
            core.validate_blockinfo(&info).unwrap_err(),
            "Error: Blockinfo not in consensus",
        );
        fs::remove_file(path).unwrap();
    }

    // A validly authenticated validator with no GDC balance must be rejected.
    #[test]
    fn validate_blockinfo_rejects_validator_without_gdc_balance() {
        let (path, _runtime, core) = core("validate_blockinfo_validator_balance");
        let empty_block = Block::empty(Block::genesis().header());
        let owner = Owner::new_sig();
        let validated = Validated::new(&owner, *empty_block.header());
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        validators
            .add_member(ValidatedWR {
                validated,
                subusers: marketplace_helpers::functions::bft_thresh(25) as u64,
            })
            .unwrap();
        let info = BlockInfo::new(None, validators);

        assert_eq!(
            core.validate_blockinfo(&info).unwrap_err(),
            "Err: Invalid validator",
        );
        fs::remove_file(path).unwrap();
    }

    // A valid empty-block consensus should be accepted without a proposal.
    #[test]
    fn validate_blockinfo_accepts_empty_block_consensus() {
        let (path, _runtime, core) = core("validate_blockinfo_empty_consensus");
        let empty_block = Block::empty(Block::genesis().header());
        let info = consensused_blockinfo(&core, *empty_block.header(), 1, None);

        assert!(core.validate_blockinfo(&info).is_ok());
        fs::remove_file(path).unwrap();
    }

    // A no-proposal BlockInfo must agree on the next empty-block header.
    #[test]
    fn validate_blockinfo_rejects_wrong_no_proposal_header() {
        let (path, _runtime, core) = core("validate_blockinfo_wrong_empty");
        let wrong_block = Block::new(Block::genesis().header(), BlockBody::genesis());
        let info = consensused_blockinfo(&core, *wrong_block.header(), 1, None);

        assert_eq!(
            core.validate_blockinfo(&info).unwrap_err(),
            "Error: A blockinfo with no proposal should agree on an empty block",
        );
        fs::remove_file(path).unwrap();
    }

    // A correctly authenticated proposal should pass blockinfo validation.
    #[test]
    fn validate_blockinfo_accepts_authenticated_proposal() {
        let (path, _runtime, core) = core("validate_blockinfo_proposal_auth");
        let proposed = Block::new(Block::genesis().header(), BlockBody::new(Vec::new()));
        let proposer_owner = Owner::new_sig();
        fund_owner(&core, &proposer_owner, WU::GDC());
        let proposal = Proposal::new(&proposer_owner, proposed);
        assert!(proposal.verify().is_ok());
        let info = consensused_blockinfo(&core, *proposal.block().header(), 1, Some(proposal));

        assert!(core.validate_blockinfo(&info).is_ok());
        fs::remove_file(path).unwrap();
    }

    // A proposal that disagrees with the validator quorum's header must be rejected.
    #[test]
    fn validate_blockinfo_rejects_proposal_disagreeing_with_consensus_header() {
        let (path, _runtime, core) = core("validate_blockinfo_valid_proposal");
        let proposed = Block::new(Block::genesis().header(), BlockBody::new(Vec::new()));
        let proposer_owner = Owner::new_sig();
        fund_owner(&core, &proposer_owner, WU::GDC());
        let proposal = Proposal::new(&proposer_owner, proposed);
        let other_block = Block::new(Block::genesis().header(), BlockBody::genesis());
        let info = consensused_blockinfo(&core, *other_block.header(), 1, Some(proposal));

        assert_eq!(
            core.validate_blockinfo(&info).unwrap_err(),
            "Err: Blockinfo proposal block must be agreed upon by validators",
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_block_validates_and_does_not_mutate_state() {
        let (path, _runtime, core) = core("validate_empty");
        let block = Block::new(Block::genesis().header(), BlockBody::new(Vec::new()));

        assert!(core.validate_block(&block).is_ok());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_transaction_contract_is_rejected_by_validate_block() {
        let (path, _runtime, core) = core("validate_invalid_tx");
        let owner = Owner::new_sig();
        let tx = Tx::new(
            1,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(
                owner.as_lock(),
                WU::try_from(1_000).unwrap(),
            )]),
        );
        let tx_contract = TxContract::new(Bill::new(vec![tx]));
        let block = Block::new(
            Block::genesis().header(),
            BlockBody::new(vec![Contract::TX(tx_contract)]),
        );

        assert!(core.validate_block(&block).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn equal_chain_header_is_accepted() {
        let (path, _runtime, core) = core("compare_equal");
        let header = BlockHeader::new(Block::genesis().header(), &BlockBody::new(Vec::new()));

        assert!(core.compare_chain(&header).is_ok());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn expired_chain_header_is_rejected() {
        let (path, _runtime, core) = core("compare_expired");

        let err = core.compare_chain(Block::genesis().header()).unwrap_err();
        assert_eq!(err, "Error: Expired Block");
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[should_panic]
    fn missing_blocks_todo_still_panic_until_implemented() {
        let (path, _runtime, core) = core("compare_missing");
        let future_header = Block::new(Block::genesis().header(), BlockBody::new(Vec::new()));
        let another_future_header =
            BlockHeader::new(&future_header.header(), &BlockBody::new(Vec::new()));

        let _ = core.compare_chain(&another_future_header);
        fs::remove_file(path).unwrap();
    }

    // The typed transaction message variant must dispatch to the bill handler.
    #[test]
    fn transaction_message_dispatches_to_bill_handler() {
        let (path, runtime, core) = core("transaction_message");
        let owner = Owner::new_sig();
        let amount = WU::try_from(1_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let bill = spending_bill(reference, &owner, amount);
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&bill.id()));
        let tx_contract = TxContract::new_with_auth(bill.clone(), auth);
        let message = ProtocolMessage::Tx(tx_contract);

        let result = runtime.block_on(core.handle_message(message));

        assert!(result.is_ok());
        assert!(core.chain.cache().contains_key(&bill.id()));
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), WU::default());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn handle_epoch_moves_pending_jobs_to_chain_cache() {
        let (path, _runtime, core) = core("handle_epoch");
        let owner = Owner::new_sig();
        let job = work_job(&owner, 23);
        let id = job.id();

        core.jobs.add_contract(job, Vec::new());
        core.jobs.handle_consensus(id);
        core.handle_epoch();

        assert!(core.jobs.get_job(&id).is_err());
        assert!(core.chain.take_ctr(id).is_some());
        fs::remove_file(path).unwrap();
    }

    // A valid funded bill should reserve its referenced UTXO and add the
    // corresponding transaction contract to the blockchain cache.
    #[test]
    fn handle_bill_adds_transaction_contract_to_cache() -> AgentResult<()> {
        let (path, _runtime, core) = core("handle_bill");
        let owner = Owner::new_sig();
        let amount = WU::try_from(25_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let bill = spending_bill(reference, &owner, amount);
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&bill.id()));
        let tx_contract = TxContract::new_with_auth(bill, auth);

        let contract_id = tx_contract.id();
        core.handle_bill(tx_contract)?;

        assert!(core.chain.take_ctr(contract_id).is_some());
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), WU::default());

        fs::remove_file(path).unwrap();
        Ok(())
    }

    // A handled bill must preserve every referenced input if the bill creates
    // more coin value than it spends.
    #[test]
    fn handle_bill_rejects_inflated_output_and_preserves_utxo() {
        let (path, _runtime, core) = core("handle_bill_inflated");
        let owner = Owner::new_sig();
        let input_amount = WU::try_from(10_000).unwrap();
        let input_reference = fund_owner(&core, &owner, input_amount);
        let bill = Bill::new(vec![Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![input_reference]),
            Some(vec![TxOpt::new(
                owner.as_lock(),
                WU::try_from(25_000).unwrap(),
            )]),
        )]);
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&bill.id()));
        let tx_contract = TxContract::new_with_auth(bill, auth);

        assert!(core.handle_bill(tx_contract).is_err());
        assert!(core.chain.cache().is_empty());
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), input_amount);

        fs::remove_file(path).unwrap();
    }

    // Work Pointer handling should accept a job only when the requested work
    // size exactly matches the total referenced input value.
    #[test]
    fn handle_job_accepts_exactly_backed_work_pointer() {
        let (path, _runtime, core) = core("handle_job_exact");
        let owner = Owner::new_sig();
        let amount = WU::try_from(10_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let work = WorkPtr::new(
            [71; 32],
            marketplace_helpers::objects::WorkSize::build(amount).unwrap(),
            vec![reference],
            owner.as_lock(),
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&work.id()));
        let job_contract = JobContract::new_with_auth(work, auth);
        let job_id = job_contract.id();

        assert!(core.handle_job(job_contract).is_ok());
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), WU::default());
        assert!(core.jobs.get_job(&job_id).is_ok());

        fs::remove_file(path).unwrap();
    }

    // A Work Pointer requesting more value than its inputs contain must be
    // rejected and must restore the referenced UTXOs to the financial state.
    #[test]
    fn handle_job_rejects_unbacked_work_and_preserves_utxos() {
        let (path, _runtime, core) = core("handle_job_unbacked");
        let owner = Owner::new_sig();
        let input_amount = WU::try_from(10_000).unwrap();
        let reference = fund_owner(&core, &owner, input_amount);
        let work = WorkPtr::new(
            [72; 32],
            marketplace_helpers::objects::WorkSize::build(
                WU::try_from(25_000).unwrap(),
            )
            .unwrap(),
            vec![reference],
            owner.as_lock(),
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&work.id()));
        let job_contract = JobContract::new_with_auth(work, auth);
        let job_id = job_contract.id();

        assert!(core.handle_job(job_contract).is_err());
        assert!(core.jobs.get_job(&job_id).is_err());
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), input_amount);

        fs::remove_file(path).unwrap();
    }

    // The Work Pointer header is an essential reference. A header not present
    // in the blockchain must prevent job creation and must not reserve UTXOs.
    #[test]
    fn handle_job_rejects_missing_block_header() {
        let (path, _runtime, core) = core("handle_job_missing_header");
        let owner = Owner::new_sig();
        let input_amount = WU::try_from(10_000).unwrap();
        let reference = fund_owner(&core, &owner, input_amount);
        let missing_header =
            BlockHeader::new(Block::genesis().header(), &BlockBody::new(Vec::new()));
        let work = WorkPtr::new(
            [73; 32],
            marketplace_helpers::objects::WorkSize::build(input_amount).unwrap(),
            vec![reference],
            owner.as_lock(),
            missing_header,
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&work.id()));
        let job_contract = JobContract::new_with_auth(work, auth);
        let job_id = job_contract.id();

        assert!(core.handle_job(job_contract).is_err());
        assert!(core.jobs.get_job(&job_id).is_err());
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), input_amount);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn no_proposal_or_validator_is_returned_without_selection() {
        let (path, runtime, core) = core("selection_none");
        let (no_validator, no_proposer) = runtime.block_on(async {
            (
                core.finalize_block(None).await.is_none(),
                core.propose_block().await.is_none(),
            )
        });

        assert!(no_validator);
        assert!(no_proposer);
        fs::remove_file(path).unwrap();
    }

    // An owner funded with the entire test-genesis GDC supply can generate a quorum of subusers.
    #[test]
    fn full_gdc_owner_can_generate_enough_subusers_for_consensus() {
        let owner = Owner::new_sig();
        let (path, _runtime, core) = core_with_test_genesis("full_gdc_subusers", &owner);
        let total_gdc = core.chain.total_gdc().unwrap();

        assert_eq!(
            total_gdc,
            WU::GDC(),
            "test genesis funds the owner but reports no GDC in its header"
        );
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), total_gdc);

        let genesis = Block::test_genesis(&owner);
        let threshold = marketplace_helpers::functions::bft_thresh(25) as u64;
        let mut max_subusers = 0;
        for address in 0u8..8 {
            let transaction = Tx::new(
                1,
                TxIdentifier::COIN,
                None,
                Some(vec![TxOpt::new(
                    owner.as_lock(),
                    WU::try_from(u128::from(address) + 1).unwrap(),
                )]),
            );
            let previous_block = Block::new(
                genesis.header(),
                BlockBody::new(vec![Contract::TX(TxContract::new(Bill::new(vec![
                    transaction,
                ])))]),
            );
            let candidate = Block::empty(previous_block.header());
            let proposal = Proposal::new(&owner, candidate);

            max_subusers = max_subusers.max(core.get_subusers(proposal.voter()).unwrap());
        }

        assert!(
            max_subusers >= threshold,
            "full GDC owner generated {max_subusers} subusers, below consensus threshold {threshold}"
        );
        fs::remove_file(path).unwrap();
    }

    // The local proposer should authenticate its proposal before placing it in the mempool.
    #[test]
    fn handle_proposal_adds_authenticated_proposal_to_mempool() {
        let (path, runtime, core) = core("handle_proposal");
        let owner = Owner::new_sig();
        fund_owner(&core, &owner, WU::GDC());
        let block = Block::new(Block::genesis().header(), BlockBody::empty());
        let proposal = Proposal::new(&owner, block);

        assert_eq!(runtime.block_on(core.handle_proposal(proposal)), Ok(()));
        assert_eq!(
            core.mempool
                .get_proposal()
                .map(|stored| stored.block().index()),
            Some(1)
        );
        fs::remove_file(path).unwrap();
    }

    // Core's spawned finalization loop should advance a fully funded test chain through six epochs.
    #[test]
    fn sync_final_task_advances_full_gdc_chain_through_index_six() {
        let threshold = marketplace_helpers::functions::bft_thresh(25) as u64;
        let owner = (0..2048)
            .find_map(|_| {
                let owner = Owner::new_sig();
                let genesis = Block::test_genesis(&owner);
                let mut previous_header = *genesis.header();

                for _ in 0..6 {
                    let block = Block::empty(&previous_header);
                    let proposal = Proposal::new(&owner, block.clone());
                    let proposal_vrf = proposal.voter().get_vrf_opt().ok()?;
                    let proposal_subusers = marketplace_wallet::voting::subusers_count(
                        proposal_vrf,
                        WU::GDC(),
                        WU::GDC(),
                    )
                    .ok()?;
                    if proposal_subusers < 25 {
                        return None;
                    }

                    let validated = Validated::new(&owner, *block.header());
                    let validator_vrf = validated.voter().get_vrf_opt().ok()?;
                    let validator_subusers = marketplace_wallet::voting::subusers_count(
                        validator_vrf,
                        WU::GDC(),
                        WU::GDC(),
                    )
                    .ok()?;
                    if validator_subusers < threshold {
                        return None;
                    }

                    previous_header = *block.header();
                }

                Some(owner)
            })
            .expect("could not find a full-GDC owner selected for six consecutive rounds");
        let (path, runtime, core) = core_with_test_genesis("sync_final_index_six", &owner);

        assert_eq!(core.chain.gdc_balance(owner.as_lock()), WU::GDC());

        let reached_six = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                while core.chain.latest_header().unwrap().index() < 6 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_ok()
        });

        let reached_index = core.chain.latest_header().unwrap().index();
        let task = core.sync_final.lock().unwrap().take().unwrap();
        task.abort();
        runtime.block_on(async {
            let _ = task.await;
        });
        fs::remove_file(path).unwrap();

        assert_eq!(
            (reached_six, reached_index),
            (true, 6),
            "background finalization task advanced the chain only to index {reached_index}"
        );
    }

    #[test]
    fn concurrent_core_operations_make_progress_without_deadlock() {
        let (path, _runtime, core) = core("concurrency");
        let core = Arc::new(core);
        let workers = 8;
        let barrier = Arc::new(Barrier::new(workers + 1));
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::new();

        for worker in 0..workers {
            let core = Arc::clone(&core);
            let barrier = Arc::clone(&barrier);
            let sender = sender.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                for iteration in 0..100 {
                    let block = Block::new(Block::genesis().header(), BlockBody::new(Vec::new()));
                    let _ = core.validate_block(&block);
                    core.handle_epoch();
                    let _ = futures::executor::block_on(core.finalize_block(None));
                    let _ = (worker, iteration);
                }
                sender.send(()).unwrap();
            }));
        }
        drop(sender);

        barrier.wait();
        for _ in 0..workers {
            receiver
                .recv_timeout(Duration::from_secs(20))
                .expect("concurrent Core operations deadlocked");
        }
        for handle in handles {
            handle.join().expect("concurrent Core worker panicked");
        }

        fs::remove_file(path).unwrap();
    }

    // A bill reserves UTXOs before its contract enters the shared cache.
    // Concurrent attempts to spend the same UTXO must have one winner and
    // must not produce duplicate cached transaction contracts.
    #[test]
    fn concurrent_bills_cannot_spend_the_same_utxo() {
        let (path, _runtime, core) = core("concurrent_bill_double_spend");
        let owner = Owner::new_sig();
        let amount = WU::try_from(25_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let bill = spending_bill(reference, &owner, amount);
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&bill.id()));
        let tx_contract = Arc::new(TxContract::new_with_auth(bill, auth));

        let workers = 2;
        let barrier = Arc::new(Barrier::new(workers + 1));
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::new();

        for _ in 0..workers {
            let core = Arc::clone(&core);
            let tx_contract = Arc::clone(&tx_contract);
            let barrier = Arc::clone(&barrier);
            let sender = sender.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                sender
                    .send(core.handle_bill(tx_contract.as_ref().clone()).is_ok())
                    .unwrap();
            }));
        }
        drop(sender);

        barrier.wait();
        let results: Vec<_> = (0..workers)
            .map(|_| {
                receiver
                    .recv_timeout(Duration::from_secs(5))
                    .expect("concurrent bill handlers deadlocked")
            })
            .collect();
        for handle in handles {
            handle.join().expect("bill handler panicked");
        }

        assert_eq!(results.iter().filter(|result| **result).count(), 1);
        assert_eq!(results.iter().filter(|result| !**result).count(), 1);
        assert!(core.chain.cache().contains_key(&tx_contract.id()));
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), WU::default());

        fs::remove_file(path).unwrap();
    }

    // If a later transaction in a bill fails after an earlier transaction has
    // reserved an input, that earlier reservation must be rolled back.
    #[test]
    fn failed_multi_transaction_bill_rolls_back_prior_utxo_reservations() {
        let (path, _runtime, core) = core("bill_reservation_rollback");
        let owner = Owner::new_sig();
        let amount = WU::try_from(25_000).unwrap();
        let valid_reference = fund_owner(&core, &owner, amount);
        let missing_reference = TxOptRef::new([99; 32], 0);
        let invalid_bill = Bill::new(vec![
            Tx::new(
                1,
                TxIdentifier::COIN,
                Some(vec![valid_reference]),
                Some(vec![TxOpt::new(owner.as_lock(), amount)]),
            ),
            Tx::new(
                1,
                TxIdentifier::COIN,
                Some(vec![missing_reference]),
                Some(vec![TxOpt::new(owner.as_lock(), amount)]),
            ),
        ]);
        let mut invalid_auth = HashMap::new();
        invalid_auth.insert(owner.as_lock().id(), owner.sign(&invalid_bill.id()));
        let invalid_contract = TxContract::new_with_auth(invalid_bill, invalid_auth);

        assert!(core.handle_bill(invalid_contract).is_err());
        assert!(core.chain.cache().is_empty());
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), amount);

        let valid_bill = spending_bill(valid_reference, &owner, amount);
        let mut valid_auth = HashMap::new();
        valid_auth.insert(owner.as_lock().id(), owner.sign(&valid_bill.id()));
        let valid_contract = TxContract::new_with_auth(valid_bill, valid_auth);
        let valid_contract_id = valid_contract.id();

        core.handle_bill(valid_contract)
            .expect("rolled-back UTXO should be spendable");
        assert_eq!(core.chain.gdc_balance(owner.as_lock()), WU::default());
        assert!(core.chain.cache().contains_key(&valid_contract_id));

        fs::remove_file(path).unwrap();
    }
}
