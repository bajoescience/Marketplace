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
    cmp::Ordering, eprintln, format, panic, println, sync::{Arc, Mutex}, time::Duration, vec,
};

use async_recursion::async_recursion;
use marketplace_helpers::{functions, objects::{AgentResult, EPOCH_DURATION, Epoch, ID, IdHash, VOTER_DURATION}};
use marketplace_ledger::{Balances, Blockchain, Jobs, Mempool};
use marketplace_p2p::{ProtocolMessage, channel::NetworkHandle, message::{NetworkRequest, NetworkResponse}};
use marketplace_primitives::{
    par_exec::{Contract, JobContract, ResultPtr, TxContract}, sync_final::{
        BlockHeader, Proposal, Validated,  voter::{validator::ValidatedWR},
    },
};
use marketplace_wallet::{Key, Owner};
use marketplace_worker::{channel::WorkerHandle};
use tokio::{sync::{RwLock, RwLockReadGuard, RwLockWriteGuard}, task::JoinHandle, time};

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
    chain: Arc<RwLock<Blockchain<B>>>,

    // Cache of active jobs
    jobs: Arc<Jobs>,

    // Mempool containing finalized contracts
    mempool: Mempool,

    // Node authentication
    owner: Owner,

    // Network to broadcast messages
    network: NetworkHandle,

    // Worker that executes a VDF, and a Job
    worker: Option<WorkerHandle>,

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
    pub fn new(
        chain: Arc<RwLock<Blockchain<B>>>, 
        owner: Owner, 
        network: NetworkHandle,
        worker: Option<WorkerHandle>,
    ) -> Arc<Self> {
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
            worker,
            sync_final: Mutex::new(None),
        });

        let core_clone = Arc::clone(&core);
        let handle = tokio::spawn(async move {
            core_clone.handle_sync_final().await;
        });

        *core.sync_final.lock().unwrap() = Some(handle);

        core
    }

    // Read from chain
    async fn read_from_chain(&self) -> RwLockReadGuard<'_, Blockchain<B>> {
        self.chain
            .read()
            .await
    }

    // Write to chain
    async fn write_to_chain(&self) -> RwLockWriteGuard<'_, Blockchain<B>> {
        self.chain
            .write()
            .await
    }

    /// Reset Sync task by replacing it with a fresh task
    /// aborting the old one.
    fn reset_sync(self: &Arc<Self>) {
        // Get sync task handle
        let mut handle_guard = self.sync_final.lock().unwrap();

        // Take handle whch should always be Some
        let old_handle = handle_guard.take().unwrap();
        old_handle.abort();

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
    pub async fn handle_message(self: &Arc<Self>, message: ProtocolMessage, sender_id: Vec<u8>) -> AgentResult<()> {
        // Handle message type
        match message {
            ProtocolMessage::Job(jobctr) => self.handle_job(jobctr).await,
            ProtocolMessage::Result(result, key) => self.handle_result_ptr(result, key).await,
            ProtocolMessage::Tx(txctr) => self.handle_txctr(txctr).await,
            ProtocolMessage::Proposal(proposal) => {
                println!("Received Proposal for block index {} \n", proposal.header().index());

                self.handle_proposal(proposal, Some(sender_id), None).await
            },
            ProtocolMessage::Validator(validated) => {
                println!(
                    "Received Validator for block index {} \n", 
                    functions::from_bytes(&validated.id())
                );

                self.handle_validated(validated, Some(sender_id)).await
            },
        }
    }

    /// Handle requests from the network
    pub async fn handle_request(&self, req: NetworkRequest, req_id: String) -> AgentResult<()> {
        let res = match req {
            NetworkRequest::GetBlockInfo(index) => {
                if index == 0 {
                    NetworkResponse::BadRequest
                } else {
                    if let Some(blockinfo) = {
                        self
                            .read_from_chain()
                            .await
                            .get_blockinfo_by_index(index)
                            .unwrap()
                    } {
                        NetworkResponse::BlockInfo(
                            blockinfo
                        )
                    } else {
                        NetworkResponse::NotFound
                    }
                }
            },
            NetworkRequest::GetBlock(id) => {
                match self.read_from_chain()
                    .await
                    .get_cached_block(id) 
                {
                    Some(block) => {
                        NetworkResponse::Block(block)
                    },
                    None => NetworkResponse::NotFound
                }
            },
            NetworkRequest::GetBlockHeader(index) => {
                match self.read_from_chain()
                    .await
                    .get_header_by_index(index)
                    .unwrap()
                {
                    Some(header) => {
                        NetworkResponse::BlockHeader(header)
                    },
                    None => NetworkResponse::NotFound
                }
            },
            NetworkRequest::GetLatestBlockHeader => {
                NetworkResponse::BlockHeader(self.latest_header().await)
            }
        };

        self.network.respond(res, req_id).await.map_err(|err| err.to_string())?;

        Ok(())
    }

    // Publish ResultPtr Received from the Worker
    pub async fn publish_resultpr(self: &Arc<Self>, result: ResultPtr, key: Key) -> AgentResult<()> {
        self.handle_result_ptr(result.clone(), key.clone()).await?;

        // Send Results
        self.network.broadcast(
            ProtocolMessage::Result(result, key)
        ).await
        .expect("Error: Unable to send ResultPtr to network");

        Ok(())
    }
}

// Handle network messages
impl<B: Balances + Send + Sync + 'static> Core<B> {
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
    async fn handle_job(&self, jobctr: JobContract) -> AgentResult<()> {
        // Fetch blockheader from blockchain
        let blk_hdr = *jobctr.blk_hdr();

        // referenced by workptr
        let is_block = {
            self
                .read_from_chain()
                .await
                .is_block(&blk_hdr)
                .unwrap()
        };

        if !is_block {
            return Err(format!("Error: Block header does not exist"));
        };

        // Get list of utxos refernced by the job as inputs
        // if any error occurs, the utxo's should be returned to state
        let utxos = {
            self.read_from_chain().await
                .state()
                .get_workptr_utxos(&jobctr)?
        };

        // If workptr is recent, execute it with worker
        let is_recent = {
            self.read_from_chain().await.is_recent(blk_hdr.id())
        };

        if is_recent {
            // TODO: Execute work
            if let Some(workhandle) = &self.worker {
                workhandle
                    .send_job(jobctr.clone())
                    .await
                    .map_err(|err| err.to_string())?;
            }
        }

        // Store job contract in jobs to be handled
        self.jobs.add_contract(jobctr, utxos).await;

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
    async fn handle_result_ptr(&self, result: ResultPtr, key: Key) -> AgentResult<()> {
        // Verify result pointer ownership using key
        let result_owner = result.witness();
        result_owner.unlock(&key, &result.id())?;

        // Get jobctr from Jobs cache
        let job_id = result.work_id();

        // Update job
        // this is put in a new scope due to borrowing rules!
        let (can_consensus, is_consensus) = {
            let mut ref_job = self.jobs.get_mut_job(&job_id)?;
            let (job, _) = ref_job.value_mut();

            // Add result pointer to job
            // and the auth object
            job.add_result(result)?;
            job.add_auth(result_owner, key);

            (job.can_consensus(), job.is_consensus())
        };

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

            {
                self.read_from_chain().await
                    .state()
                    .revert_jobctr_utxos(utxos);
            }
        }

        Ok(())
    }

    // Handle bill
    async fn handle_txctr(&self, txctr: TxContract) -> AgentResult<()> {
        let chain = self.read_from_chain().await;

        // Get each transaction inputs from the
        chain
            .state()
            .get_txctr_utxos(&txctr)?;

        // Add TxContract to chain
        chain.add_ctrs(vec![Contract::TX(txctr)]);

        Ok(())
    }
    
    // Handle received proposal
    /// Compare proposal with current winning proposal and add block if necessary
    /// The sender id accepts an option because the current node may publish a proposal,
    /// but given that it is the source of it's own block it must manually add the block
    /// to the mempool so that it already exists, and the panic is not triggered trying to
    /// fetch the block. 
    /// 
    /// All other situations must present a peer
    async fn handle_proposal(
        self: &Arc<Self>,
        proposal: Proposal,
        sender_id: Option<Vec<u8>>,
        subusers: Option<u64>,
    ) -> AgentResult<()> {
        // Update mempool
        let mempool = &self.mempool;

        // Check if block proposed by proposal extends chain
        if proposal.header().prev() != self.latest_header().await.id() {
            self.decide_chain( 
                sender_id.clone()
                    .expect("Sender id should exist to decide chain to peer"),
                &proposal.header()
            ).await?;
        }

        // Subusers must be greater than 0
        let subusers = match subusers {
            Some(s) => s,
            None => {
                self.read_from_chain()
                    .await
                    .validate_proposal(&proposal)?
            }
        };

        // The new winner block is the one
        // with the highest new gdc extension to the blockchain
        // Equality of gdc is handled by this method, such that only for
        // proposals containing the same block does the method return Ordering::Equal.
        // which means we never have to worry about the block already existing
        if let Ordering::Greater = mempool.cmp_proposers(proposal.voter()) {
            let block_id = proposal.header().id();

            // We check blocks because a block could have been added to the cache
            // without comparing proposers first
            // If the block is not already in chain cache, we Fetch block from network
            self.request_block(
                block_id, 
                sender_id
            ).await?; 

            // Add as winner
            mempool.add_winning_proposal(proposal, subusers).await;
        } else {
            // Add proposal to mempool and update subusers
            mempool.add_proposal(&proposal, subusers).await;
        };

        Ok(())
    }

    // Handle received validator
    /// The sender id accepts an option because the current node may publish a validator,
    /// but given that it already has the proposal and block, the panic is not triggered trying to
    /// fetch the block. 
    /// 
    async fn handle_validated(
        self: &Arc<Self>,
        validated: Validated,
        sender_id: Option<Vec<u8>>
    ) -> AgentResult<()> {
        // Authenticate validator
        // Subusers returned is greater than 0
        // check validate_validators
        let (proposal_subusers, validator_subusers) = {
            self.read_from_chain()
            .await
            .validate_validators(&validated)?
        };

        self.update_mempool_with_validator(
            validated, 
            sender_id, 
            proposal_subusers, 
            validator_subusers
        ).await
    }
}

// Compare Blockchain methods
impl<B: Balances + Send + Sync + 'static> Core<B> {
    // Compare challenger block and own block at same index
    // in both chains
    async fn is_same_block_in_index(
        &self, 
        chain: &Blockchain<B>, 
        peer: Vec<u8>,
        index: Epoch
    ) -> AgentResult<bool> {
        let NetworkResponse::BlockHeader(challenger_hdr) = self.network.request(
            peer, 
            NetworkRequest::GetBlockHeader(index)
        ).await? else {
            return Err(format!(
                "Err Adopt Chain: Invalid Network Response"
            ));
        };

        let Some(own_header) = chain.get_header_by_index(index).unwrap() else {
            return Ok(false)
        };

        Ok(challenger_hdr == own_header)
    }
    // Recursive method for getting
    // where chains share a common block ancestor
    #[async_recursion]
    async fn get_common_chain_ancestor(
        &self,
        chain: &Blockchain<B>,
        peer: Vec<u8>,
        first_index: Epoch,
        last_index: Epoch 
    ) -> AgentResult<Epoch> {
        // BASE CASE
        if first_index == last_index {
            // If index is 0, then return error
            // Because the chain diverges at genesis block
            if first_index == 0 {
                panic!("Err Adopt Chain: Chain diverged at genesis cannot be adopted")
            }
            return Ok(first_index + 1)
        }

        // index is gotten by getting midpoint between 
        // init and last index
        let index = first_index + ((last_index - first_index) / 2);

        // Get challenger header at index and compare with own header
        // If both headers agree, check upper middle of chain
        // else check lower part of chain
        if self.is_same_block_in_index(chain, peer.clone(), index).await? {
            // Peek into next index if both chains diverge so we can
            // break recursion early and return divergence index
            if !self.is_same_block_in_index(chain, peer.clone(), index + 1).await? {
                return Ok(index + 1);
            }

            self.get_common_chain_ancestor(chain, peer, index, last_index).await
        } else {
            self.get_common_chain_ancestor(chain, peer, first_index, index).await
        }
    }

    // Adopt a challengers chain
    // by recursively checking where both chain agree
    // and building from there
    async fn adopt_chain(
        &self,
        chain: &Blockchain<B>, 
        peer: Vec<u8>,
        last_index: Epoch,
    ) -> AgentResult<()> {
        // Store new chain blocks
        let mut new_chain = Vec::new();

        // Get index where both chains diverge
        let diverged_index = self.get_common_chain_ancestor(
            chain, 
            peer.clone(), 
            0, 
            last_index
        ).await?;

        // Alt state to update as we receive blocks
        let mut state = chain.new_state(diverged_index)?;

        // Initialize previous header to update state
        let mut prev_header = chain.get_header_by_index(diverged_index - 1)
            .unwrap()
            .ok_or("Err Replace BlockChain: Block at index not found")?;

        // Fetch blocks from divergence to the last index
        for index in diverged_index..=last_index {
            // Request blockinfo for index
            let res = self
                .network
                .request(
                    peer.clone(), 
                    NetworkRequest::GetBlockInfo(index)
                ).await?;

            let NetworkResponse::BlockInfo(blockinfo) = res else {
                return Err(format!(
                    "Err Adopt Chain: Blockinfo not found or invalid response"
                ));
            };

            chain.validate_blockinfo(&blockinfo)?;

            let block = blockinfo.block();

            // Update state with block
            chain.update_state_with_arbitrary_block(
                block, 
                &prev_header, 
                &mut state
            )?;

            prev_header = *block.header();

            // Add blockinfo to new chain vector
            new_chain.push((index, blockinfo));
        }

        // Add blocks to db
        // Clear any remaining redundant blocks in chain
        chain.replace_chain(state, new_chain)?;

        Ok(())
    }

    /// Compare two blockchains, by chain worth then chain length, then block hash.
    /// This compares the current own chain, and the challenger chain
    /// the peer `sender_id` is the owner of the challenger chain
    /// 
    fn compare_chain(
        &self, 
        own_latest_hdr: BlockHeader,
        challenger_latest_hdr: BlockHeader
    ) -> Ordering {
        // First compare chains by worth
        let ordering = own_latest_hdr.worth().partial_cmp(&challenger_latest_hdr.worth()).unwrap();

        let Ordering::Equal = ordering else {
            return ordering;
        };

        // Compare chains by length
        let ordering = own_latest_hdr.index().partial_cmp(&challenger_latest_hdr.index()).unwrap();

        let Ordering::Equal = ordering else {
            return ordering;
        };

        // Compare chains by last block hash
        // which is basically the chain hash
        // the chain with the higher hash is chosen
        own_latest_hdr.id().partial_cmp(&challenger_latest_hdr.id()).unwrap()
    }

    async fn decide_chain(
        self: &Arc<Self>, 
        sender_id: Vec<u8>,
        proposal_header: &BlockHeader,
    ) -> AgentResult<()> {
        // We must lock down blockchain to ensure that no other 
        // method can change the database while this method is comparing and 
        // adding blocks
        let chain = self.write_to_chain().await;

        // First check if both genesis blocks are the same
        // which should be rejected immediately
        let NetworkResponse::BlockHeader(challenger_genesis) = self.network.request(
            sender_id.clone(), 
            NetworkRequest::GetBlockHeader(0)
        ).await? else {
            return Err(format!(
                "Err Compare Chain: Invalid Network Response"
            ));
        };

        let own_genesis = *chain.genesis_block().unwrap().header();

        if challenger_genesis != own_genesis {
            return Err(format!("Err Adopt Chain: Chain diverged at genesis cannot be adopted"));
        }


        // Compare chains
        let NetworkResponse::BlockHeader(challenger_latest_hdr) = self.network.request(
            sender_id.clone(), 
            NetworkRequest::GetLatestBlockHeader
        ).await? else {
            return Err(format!(
                "Err Compare Chain: Invalid Network Response"
            ));
        };

        let own_latest_header = chain.latest_header();

        // Compare the two chains
        // the chosen chain is kept
        // and the othe chain is regarded as "false"
        match self.compare_chain(own_latest_header, challenger_latest_hdr) {
            // Own > Challenger
            Ordering::Greater => return Err(format!("Err Finalize Chain: False chain")),

            // Own < Challenger
            Ordering::Less => {
                let last_index = challenger_latest_hdr.index();

                self.adopt_chain(
                    &chain, 
                    sender_id,
                    last_index
                ).await?;

                // Reset sync finalization task
                self.reset_sync();

                // After receiving all the blocks
                // compare the block header with the new latest
                // block if the proposal block references last block in the chain
                chain.is_next(proposal_header)
            },

            Ordering::Equal => {
                // Both ae the same chain
                // but seem diffeent
                return Err(format!(
                    "Err Finalize Chain: Could not select chain, old chain is kept"
                ))
            },
        }
    }
}

// Handle methods for blocks
impl<B: Balances + Send + Sync + 'static> Core<B> {
    // Fetch block from network
    async fn request_block(&self, block_id: ID, peer: Option<Vec<u8>>) -> AgentResult<()> {
        // We mut hold the lock to chain so that if another node request the same block
        // we can deliver only after adding the block to cache.
        let chain = self.write_to_chain().await;

        // If chain already owns block, return
        if chain.is_cached_block(block_id) {
            return Ok(());
        }

        let res = self.network.request(
            peer.expect("Peer must exist to fetch block"), 
            NetworkRequest::GetBlock(block_id)
        ).await?;

        let NetworkResponse::Block(block) = res else {
            return Err(format!(
                "Err Mempool update: Block not found or invalid response"
            ));
        };

        // Validate contracts in a proposal block by checking if
        // contracts exists in chain cache, if not the contract updates state,
        // and is added to cache
        chain.validate_block(&block, &self.jobs)?;
        chain.add_cached_block(block);

        Ok(())
    }

    // update mempool with validator
    async fn update_mempool_with_validator(
        self: &Arc<Self>, 
        validated: Validated,
        sender_id: Option<Vec<u8>>,
        proposal_subusers: Option<u64>,
        validator_subusers: u64
    ) -> AgentResult<()> {
        let mempool = &self.mempool;

        // Get proposal and update mempool
        if let Some(proposal) = validated.voter().proposal() {
            // Add block to mempool if it exists
            let block_id = proposal.header().id();

            // The sender id should exist if
            // validated is sent from peer
            // if the validated is sourced from itself, the 
            // block must be added to the mempool
            self.request_block(
                block_id, 
                sender_id.clone()
            ).await?;

            // Proposal subusers mut exist if the proposal exists
            let proposal_subusers = proposal_subusers.unwrap();

            // Validate the proposal and add to mempool if it is not already
            // there
            self.handle_proposal(
                proposal.clone(), 
                sender_id,
                Some(proposal_subusers)
            ).await?;
        }

        // Add validated to mempool and update subusers
        mempool.add_validator(ValidatedWR {
            validated: validated,
            subusers: validator_subusers
        }).await
    }

    async fn latest_header(&self) -> BlockHeader {
        self.read_from_chain().await.latest_header()   
    }

    /// Try to generate a new `Block` form a list of finalized `Contracts`
    /// to send to the network
    ///
    /// A `Block` can only be valid to send to the rest of the network
    /// if the current node is chosen as a block proposer
    async fn propose_block(self: &Arc<Self>) -> AgentResult<Proposal> {
        let block = {
            self.read_from_chain().await.new_block(&self.owner)
        };

        // Seed the proposal to create voter using the latest
        // block id in the chain
        let seed = self.latest_header().await.id();

        // Attempt proposal to
        // send to the network.
        let proposal = Proposal::new(&self.owner, *block.header(), &seed);

        // If subusers is greater than 0, node has been chosen to propose
        // block
        let subusers = {
            let chain = self.read_from_chain().await;

            // This method only returns Some value when subusers is greater than 0
            let subusers = chain.validate_proposal(&proposal)?;

            // Add block to chain cache
            chain.add_cached_block(block);

            subusers
        };

        // Add proposal to mempool
        self.handle_proposal(proposal.clone(), None, Some(subusers)).await?;

        println!(
            "Sending Proposal {} with subusers {}",
            functions::from_bytes(&proposal.id()),
            subusers
        );

        // Return proposal
        Ok(proposal)
    }

    /// Attempt to vote an a `Block` that has been observed
    /// to be the highest new gdc addition to the chain
    /// by sending it's `BlockHeader` to the network as a finalized `Block`
    async fn finalize_block(self: &Arc<Self>, proposal_opt: Option<Proposal>) -> AgentResult<Validated> {
        // Seed the proposal to create voter using the latest
        // block id in the chain
        let seed = self.latest_header().await.id();

        let round = self.mempool.validator_round();

        // Build validator using block id (header hash)
        let validated = Validated::new(&self.owner, proposal_opt, &seed, round);

        // Get Subusers
        // User total currency
        let (proposal_subusers, validator_subusers) = {
            self.read_from_chain()
                .await
                .validate_validators(&validated)?
        };

        // Get subusers using VRF output from validator
        // If subusers is greater than 0, node has been chosen to vote on
        // block being finalized.
        // Add validated to mempool
        self.update_mempool_with_validator(
            validated.clone(), 
            None,
            proposal_subusers,
            validator_subusers
        ).await?;

        println!(
            "Sending Validator {} with subusers {}",
            functions::from_bytes(&validated.id()),
            validator_subusers
        );

        // Send validated to network
        Ok(validated)
    }
}

// Handle async methods that can be spawned as tasks
impl<T: Balances + Send + Sync + 'static> Core<T> {
    /// This is the action to be taken every epoch by the marketplace node.
    ///
    /// This method takes a list of finalized `Contracts` from the network
    /// and bundles it into a `Block`.
    ///
    /// The `Block` is then added to the cached blocks in the blockchain
    /// to be proposed.
    ///
    /// This process happens every epoch in a constant loop
    async fn handle_epoch(&self) {
        let jobs = self.jobs.take_pending_jobs();

        // Add ctrs to cache
        self.read_from_chain().await.add_ctrs(jobs);
    }

    /// Handle Synchronous finalization
    async fn handle_sync_final(self: &Arc<Self>) {
        let mempool = &self.mempool;

        loop {
            // Wait for epoch time
            time::sleep(Duration::from_millis(EPOCH_DURATION)).await;

            // Get latest block header in chain which will be the 
            // previous header of the last block
            let prev_header = self.latest_header().await;

            // Handle epoch
            self.handle_epoch().await;
            println!("Assembling Block {} \n", prev_header.index() + 1);

            // Prepare a new block
            match self.propose_block().await {
                Ok(proposal) => {
                    // Propose to network
                    self.network
                        .broadcast(
                            ProtocolMessage::Proposal(proposal)
                        )
                        .await
                        .expect("Err: Unable to send proposal");
                },
                Err(e) => eprintln!("{}", e)
            }

            // If mempool proposers is not full,
            // Wait up to time limit for a full proposal, after grap whatever
            // proposal is available
            println!("Waiting for Proposal Consensus\n");

            let _ = time::timeout(
                Duration::from_millis(VOTER_DURATION),
                mempool.wait_for_full_proposal(),
            )
            .await;

            // Always attempt validation until an agreement
            // has been reached by the network on the block with
            // the highest new gdc.
            let blockinfo = loop {
                match self.finalize_block(mempool.get_winner_proposal()).await {
                    Ok(validated) => {
                        // Send validator to network
                        self.network
                            .broadcast(
                                ProtocolMessage::Validator(validated)
                            )
                            .await
                            .expect("Err: Unable to send Validated");

                        println!("Sent Block Validation\n")
                    },
                    Err(e) => eprintln!("{}", e)
                }

                // Race consensus success against consensus failure, bounded by a timeout limit
                println!("Waiting for Validator Consensus\n");

                let outcome = time::timeout(Duration::from_millis(VOTER_DURATION), async {
                    tokio::select! {
                        _ = mempool.wait_for_consensus_validated() => true,
                        _ = mempool.wait_for_failed_consensus_validated() => false,
                    }
                })
                .await;

                // Only break if we didn't time out (Ok) AND consensus succeeded (true)
                if let Ok(true) = outcome {
                    let chain = self.read_from_chain().await;

                    // Return block info
                    break mempool.get_blockinfo(prev_header, &chain)
                } else {
                    println!("Validator Consensus not Reached\n")
                }

                // Clear validator list to start loop again
                mempool.reset_validators();
            };

            // Publish blockinfo to blockchain (Which should not fail)
            {
                let chain = self.write_to_chain().await;

                println!(
                    "Adding new block with header {:?} to Blockchain\n", 
                    functions::from_bytes(&blockinfo.header().id())
                );

                chain
                    .publish_blockinfo(blockinfo, &self.jobs)
                    .unwrap();
            }

            // Clear mempool to start handle_sync again
            mempool.clear().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cmp::Ordering,
        collections::HashMap,
        fs,
        sync::{mpsc, Arc, Barrier},
        thread,
        time::Duration,
    };

    use marketplace_helpers::objects::{AgentResult, IdHash, WU};
    use marketplace_ledger::{Blockchain, DefaultBalances};
    use marketplace_p2p::{
        ProtocolMessage, channel,
        message::{NetworkCommand, NetworkRequest, NetworkResponse},
    };
    use marketplace_primitives::{par_exec::WorkIpt, sync_final::voter::validator::ValidatedWR};
    use marketplace_primitives::{
        par_exec::{
            Bill, Bills, Contract, ExecuteTime, JobContract, Tx, TxContract, TxIdentifier, TxOpt,
            TxOptRef, Whiteroom, WorkPtr, work::WorkPtrIpts,
        },
        sync_final::{
            blockinfo::BlockInfo, voter::Voter, Block, BlockBody, BlockHeader, Proposal,
            Validated,
        },
    };
    use marketplace_wallet::{Owner};
    use tokio::sync::RwLock;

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

    fn tx_contract_from_bill(bill: Bill, owner: &Owner) -> TxContract {
        let mut bills = Bills::new();
        bills.add_bill(bill.get_tid(), bill);
        let mut contract = TxContract::new_with_auth(bills, HashMap::new());
        let contract_id = contract.id();
        contract.add_auth(owner.as_lock(), owner.sign(&contract_id));
        contract
    }

    fn core(
        name: &str,
    ) -> (
        std::path::PathBuf,
        tokio::runtime::Runtime,
        Arc<Core<DefaultBalances>>,
    ) {
        let path = test_db(name);
        let chain = Arc::new(RwLock::new(
            Blockchain::init(&path).unwrap(),
        ));

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime_guard = runtime.enter();
        let (network_handle, _inbound, mut network_channels) = channel::channels(16);
        tokio::spawn(async move {
            while network_channels.outbound.recv().await.is_some() {}
        });
        let core = Core::new(chain, Owner::new_sig(), network_handle, None);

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
        let chain = Arc::new(RwLock::new(
            Blockchain::init(&path).unwrap(),
        ));

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime_guard = runtime.enter();
        let (network_handle, _inbound, network_channels) = channel::channels(16);
        let core = Core::new(chain, Owner::new_sig(), network_handle, None);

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
        let chain = Arc::new(RwLock::new(
            Blockchain::test(&path, genesis).unwrap(),
        ));

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime_guard = runtime.enter();
        let (network_handle, _inbound, mut network_channels) = channel::channels(16);
        tokio::spawn(async move {
            while network_channels.outbound.recv().await.is_some() {}
        });
        let core = Core::new(chain, owner.clone(), network_handle, None);

        (path, runtime, core)
    }

    fn with_chain<R>(
        core: &Core<DefaultBalances>,
        f: impl FnOnce(&Blockchain<DefaultBalances>) -> R,
    ) -> R {
        let chain = core.chain.blocking_read();
        f(&chain)
    }

    fn with_chain_write<R>(
        core: &Core<DefaultBalances>,
        f: impl FnOnce(&Blockchain<DefaultBalances>) -> R,
    ) -> R {
        let chain = core.chain.blocking_write();
        f(&chain)
    }

    fn validate_block(core: &Core<DefaultBalances>, block: &Block) -> AgentResult<()> {
        let chain = core.chain.blocking_write();
        chain.validate_block(block, &core.jobs)
    }

    // A block-info query should return a finalized block stored after genesis.
    #[test]
    fn handle_request_returns_stored_blockinfo() {
        let (path, runtime, core, mut commands) = core_with_commands("request_genesis_info");
        let next_block = with_chain(&core, |chain| Block::empty(&chain.latest_header()));
        let info = consensused_blockinfo(&core, next_block, 0, None);
        with_chain_write(&core, |chain| chain.publish_blockinfo(info, &core.jobs)).unwrap();
        runtime
            .block_on(core.handle_request(NetworkRequest::GetBlockInfo(1), "stored".into()))
            .unwrap();

        assert!(matches!(
            commands.try_recv(),
            Ok(NetworkCommand::Response {
                req_id,
                res: NetworkResponse::BlockInfo(_),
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
                res: NetworkResponse::NotFound,
            }) if req_id == "missing"
        ));
    }

    // An unknown block ID should be answered with an empty block result.
    #[test]
    fn handle_request_returns_none_for_unknown_block() {
        let (path, runtime, core, mut commands) = core_with_commands("request_missing_block");
        runtime
            .block_on(core.handle_request(
                NetworkRequest::GetBlock([99; 32]),
                "block".into(),
            ))
            .unwrap();

        assert!(matches!(
            commands.try_recv(),
            Ok(NetworkCommand::Response {
                req_id,
                res: NetworkResponse::NotFound,
            }) if req_id == "block"
        ));
        fs::remove_file(path).unwrap();
    }

    // A block request should return a block previously received into the chain cache.
    #[test]
    fn handle_request_returns_cached_block() {
        let (path, runtime, core, mut commands) = core_with_commands("request_cached_block");
        let block = with_chain(&core, |chain| {
            let block = Block::empty(&chain.latest_header());
            chain.add_cached_block(block.clone());
            block
        });

        runtime
            .block_on(core.handle_request(
                NetworkRequest::GetBlock(block.id()),
                "cached".into(),
            ))
            .unwrap();

        assert!(matches!(
            commands.try_recv(),
            Ok(NetworkCommand::Response {
                req_id,
                res: NetworkResponse::Block(returned),
            }) if req_id == "cached" && returned.id() == block.id()
        ));
        fs::remove_file(path).unwrap();
    }

    fn work_job(owner: &Owner, address: u8) -> JobContract {
        let gas = marketplace_helpers::objects::WorkSize::build(WU::try_from(10_000).unwrap()).unwrap();
        let work_ipt = WorkIpt {
            ipt: vec![0],
            gas,
            stall: [address; 32],
        };

        let work = WorkPtr::new(
            work_ipt,
            WorkPtrIpts {
                utxos: vec![TxOptRef::new([255; 32], 0)],
                size: marketplace_helpers::objects::WorkSize::build(
                    WU::try_from(10_000).unwrap(),
                )
                .unwrap(),
            },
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
        let bill = Bill::new(vec![funding_tx], TxIdentifier::COIN);
        with_chain_write(core, |chain| chain.state().put_bill_opts(&bill));
        reference
    }

    // Fund an owner as a voter rather than only as a transaction-lock owner.
    fn fund_voter(core: &Core<DefaultBalances>, owner: &Owner, amount: WU) {
        let funding_tx = Tx::new(
            0,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(owner.as_voter_lock(), amount)]),
        );
        with_chain_write(core, |chain| {
            let bill = Bill::new(vec![funding_tx], TxIdentifier::COIN);
            chain.state().put_bill_opts(&bill);
        });
    }

    fn spending_bill(reference: TxOptRef, owner: &Owner, amount: WU) -> Bill {
        Bill::new(vec![Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![reference]),
            Some(vec![TxOpt::new(owner.as_lock(), amount)]),
        )], TxIdentifier::COIN)
    }

    // Build an authenticated consensus for a specific header using one funded voter.
    fn consensused_blockinfo(
        core: &Core<DefaultBalances>,
        block: Block,
        weight: u64,
        proposal: Option<Proposal>,
    ) -> BlockInfo {
        let seed = block.header().prev();
        consensused_blockinfo_with_seed(core, block, weight, proposal, &seed)
    }

    fn consensused_blockinfo_with_seed(
        core: &Core<DefaultBalances>,
        block: Block,
        weight: u64,
        proposal: Option<Proposal>,
        seed: &[u8],
    ) -> BlockInfo {
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        let threshold = marketplace_helpers::functions::bft_thresh(25) as u64;
        let candidate_stake =
            WU::try_from(WU::GDC().inner().saturating_mul(3)).unwrap();

        // Search live candidate voters, funding only when the prospective final voter
        // total gives the voter enough subusers to contribute to the quorum.
        for _ in 0..256 {
            if validators.len() as u64 >= threshold {
                break;
            }

            let owner = Owner::new_sig();
            let validated = Validated::new(&owner, proposal.clone(), seed, 0);
            let prospective_total =
                with_chain(core, |chain| chain.voter_total() + candidate_stake);
            let actual_subusers =
                marketplace_wallet::voting::subusers_count(
                    validated.voter().get_vrf_opt(seed).unwrap(),
                    candidate_stake,
                    prospective_total,
                )
                .unwrap();
            let declared_subusers = if weight == 0 {
                actual_subusers
            } else {
                weight
            };
            if actual_subusers >= threshold {
                fund_voter(core, &owner, candidate_stake);
                let live_subusers =
                    with_chain(core, |chain| chain.get_subusers(validated.voter()).unwrap());
                assert_eq!(live_subusers, actual_subusers);
                validators
                    .add_member(ValidatedWR {
                        validated,
                        subusers: declared_subusers,
                    })
                    .unwrap();
            }
        }

        assert!(
            validators.len() as u64 >= threshold,
            "could not construct live-validator quorum"
        );
        BlockInfo::new(block, validators)
    }

    // Consensus from proposal-less validators must produce a BlockInfo containing
    // the empty block that extends the header captured by the sync-final loop.
    #[test]
    fn sync_final_builds_empty_blockinfo_without_validator_proposals() {
        let (path, runtime, core) = core("sync_final_empty_blockinfo");
        let previous_header = with_chain(&core, |chain| chain.latest_header());
        let threshold = marketplace_helpers::functions::bft_thresh(25);

        let blockinfo = runtime.block_on(async {
            for _ in 0..threshold {
                let owner = Owner::new_sig();
                let seed = previous_header.id();
                let validated = Validated::new(&owner, None, &seed, 0);
                core.mempool
                    .add_validator(ValidatedWR {
                        validated,
                        subusers: 1,
                    })
                    .await
                    .expect("distinct proposal-less validators should be accepted");
            }

            core.mempool.wait_for_consensus_validated().await;
            let chain = core.chain.read().await;
            core.mempool.get_blockinfo(previous_header, &chain)
        });

        assert!(blockinfo.block().is_empty());
        assert_eq!(blockinfo.header().prev(), previous_header.id());
        assert_eq!(blockinfo.header().index(), previous_header.index() + 1);
        assert!(
            blockinfo
                .validators()
                .members()
                .all(|member| member.validated.voter().proposal().is_none()),
            "the consensus block should be derived from proposal-less validators"
        );

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_block_validates_and_does_not_mutate_state() {
        let (path, _runtime, core) = core("validate_empty");
        let block = Block::new(Block::genesis().header(), BlockBody::new(Vec::new()));

        assert!(validate_block(&core, &block).is_ok());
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
        let mut tx_contract = TxContract::new();
        tx_contract.add_bill(TxIdentifier::COIN, Bill::new(vec![tx], TxIdentifier::COIN));
        let block = Block::new(
            Block::genesis().header(),
            BlockBody::new(vec![Contract::TX(tx_contract)]),
        );

        assert!(validate_block(&core, &block).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn equal_chain_header_is_accepted() {
        let (path, _runtime, core) = core("compare_equal");
        let header = BlockHeader::new(Block::genesis().header(), &BlockBody::new(Vec::new()));

        assert_eq!(core.compare_chain(header, header), Ordering::Equal);
        fs::remove_file(path).unwrap();
    }

    // Concurrent calls to the pure chain-ranking operation must return the same result.
    #[test]
    fn concurrent_equal_chain_comparisons_make_progress() {
        let (path, _runtime, core) = core("compare_concurrent_equal");
        let header = BlockHeader::new(Block::genesis().header(), &BlockBody::new(Vec::new()));
        let core = Arc::new(core);
        let barrier = Arc::new(Barrier::new(3));
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::new();

        for _ in 0..2 {
            let core = Arc::clone(&core);
            let barrier = Arc::clone(&barrier);
            let sender = sender.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                sender.send(core.compare_chain(header, header)).unwrap();
            }));
        }
        drop(sender);
        barrier.wait();

        for _ in 0..2 {
            assert_eq!(
                receiver.recv_timeout(Duration::from_secs(2)),
                Ok(Ordering::Equal),
                "concurrent chain comparisons did not make progress"
            );
        }
        for handle in handles {
            handle.join().expect("chain comparison worker panicked");
        }
        fs::remove_file(path).unwrap();
    }

    // A longer chain wins when both tips have generated the same worth.
    #[test]
    fn compare_chain_prefers_longer_tip_when_worth_is_equal() {
        let (path, _runtime, core) = core("compare_longer_tip");
        let genesis = Block::genesis();
        let next = Block::empty(genesis.header());

        assert_eq!(
            genesis.header().worth(),
            next.header().worth()
        );
        assert_eq!(
            core.compare_chain(*next.header(), *genesis.header()),
            Ordering::Greater
        );
        fs::remove_file(path).unwrap();
    }

    // If worth and height tie, the block hash provides a stable final ordering.
    #[test]
    fn compare_chain_uses_hash_as_final_tiebreaker() {
        let (path, _runtime, core) = core("compare_hash_tiebreak");
        let first = BlockHeader::new(Block::genesis().header(), &BlockBody::empty());
        let mut second_bytes = first.serialize();
        *second_bytes.last_mut().expect("header serialization is nonempty") ^= 1;
        let second = BlockHeader::from_bytes(&second_bytes).unwrap();

        assert_eq!(first.index(), second.index());
        assert_eq!(first.worth(), second.worth());
        assert_ne!(first.id(), second.id());
        assert_eq!(
            core.compare_chain(first, second),
            first.id().cmp(&second.id())
        );
        fs::remove_file(path).unwrap();
    }

    // Generated worth takes priority over chain length when comparing tips.
    #[test]
    fn compare_chain_prefers_worth_before_length() {
        let (path, _runtime, core) = core("compare_worth_priority");
        let genesis = Block::genesis();
        let short_low = BlockHeader::new(genesis.header(), &BlockBody::empty());
        let long_low = BlockHeader::new(&short_low, &BlockBody::empty());
        let mut high_worth_bytes = short_low.serialize();
        // Empty-body headers encode index, absent merkle root, and parent before worth.
        let mut encoded_worth = [0; 16];
        encoded_worth[0] = 1;
        high_worth_bytes[41..57].copy_from_slice(&encoded_worth);
        let short_high = BlockHeader::from_bytes(&high_worth_bytes).unwrap();

        assert!(short_high.worth() > long_low.worth());
        assert!(short_high.index() < long_low.index());
        assert_eq!(
            core.compare_chain(short_high, long_low),
            Ordering::Greater
        );
        fs::remove_file(path).unwrap();
    }

    // Chain adoption must reject a peer block-info that is not backed by consensus
    // and leave the local tip unchanged.
    #[test]
    fn adopt_chain_rejects_blockinfo_without_consensus() {
        let (path, runtime, core, mut commands) = core_with_commands("adopt_invalid_blockinfo");
        let genesis_header = with_chain(&core, |chain| chain.latest_header());
        let local_block = Block::empty(&genesis_header);
        let local_info = consensused_blockinfo(&core, local_block.clone(), 0, None);
        with_chain_write(&core, |chain| chain.publish_blockinfo(local_info, &core.jobs))
            .unwrap();

        let invalid_block = Block::new(&genesis_header, BlockBody::genesis());
        let invalid_header = *invalid_block.header();
        let invalid_info = BlockInfo::new(
            invalid_block,
            Whiteroom::<ValidatedWR, 33>::new(),
        );
        let adopt_core = Arc::clone(&core);

        let result = runtime.block_on(async {
            let adopt_task = tokio::spawn(async move {
                let chain = adopt_core.chain.write().await;
                adopt_core.adopt_chain(&chain, vec![7, 8, 9], 1).await
            });

            for (index, expected_header) in [
                (0, genesis_header),
                (1, invalid_header),
            ] {
                let Some(NetworkCommand::Request {
                    peer,
                    request: NetworkRequest::GetBlockHeader(requested_index),
                    reply,
                }) = tokio::time::timeout(Duration::from_secs(2), commands.recv())
                    .await
                    .expect("adoption timed out waiting for a peer header")
                else {
                    std::panic!("adoption did not request peer header {index}");
                };
                assert_eq!(peer, vec![7, 8, 9]);
                assert_eq!(requested_index, index);
                reply
                    .send(NetworkResponse::BlockHeader(expected_header))
                    .unwrap();
            }

            let Some(NetworkCommand::Request {
                request: NetworkRequest::GetBlockInfo(1),
                reply,
                ..
            }) = tokio::time::timeout(Duration::from_secs(2), commands.recv())
                .await
                .expect("adoption timed out waiting for block info")
            else {
                std::panic!("adoption did not request block info at the divergence");
            };
            reply.send(NetworkResponse::BlockInfo(invalid_info)).unwrap();

            tokio::time::timeout(Duration::from_secs(2), adopt_task)
                .await
                .expect("adoption did not finish after invalid block info")
                .expect("adoption task panicked")
        });

        assert!(result.is_err());
        assert_eq!(
            with_chain(&core, |chain| chain.latest_header().id()),
            local_block.id(),
            "an invalid peer block-info must not change the local tip"
        );
        fs::remove_file(path).unwrap();
    }

    // A valid peer fork should graft at the shared genesis and retain
    // the state represented by that common ancestor.
    #[test]
    fn adopt_chain_grafts_valid_extension_and_preserves_genesis_state() {
        let path = test_db("adopt_valid_extension");
        let owner = Owner::new_sig();
        let chain = Arc::new(RwLock::new(
            Blockchain::test(&path, Block::test_genesis(&owner)).unwrap(),
        ));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _runtime_guard = runtime.enter();
        let (network_handle, _inbound, network_channels) = channel::channels(16);
        let mut commands = network_channels.outbound;
        let core = Core::new(chain, owner.clone(), network_handle, None);
        let genesis_header = with_chain(&core, |chain| chain.latest_header());
        let local_block = Block::empty(&genesis_header);
        let local_info = consensused_blockinfo(&core, local_block, 0, None);
        with_chain_write(&core, |chain| chain.publish_blockinfo(local_info, &core.jobs))
            .unwrap();

        let peer_block = Block::new(
            &genesis_header,
            BlockBody::new(vec![Contract::TX(TxContract::new())]),
        );
        let peer_header = *peer_block.header();
        let validation_seed = with_chain(&core, |chain| chain.latest_header().id());
        let proposal = (0..256)
            .map(|_| Proposal::new(&owner, peer_header, &validation_seed))
            .find(|proposal| {
                with_chain(&core, |chain| chain.get_subusers(proposal.voter()))
                    .is_ok_and(|subusers| subusers > 0)
            })
            .expect("could not construct a funded proposer for the peer chain");
        let peer_info = consensused_blockinfo_with_seed(
            &core,
            peer_block,
            0,
            Some(proposal),
            &validation_seed,
        );
        let adopt_core = Arc::clone(&core);

        let result = runtime.block_on(async {
            let adopt_task = tokio::spawn(async move {
                let chain = adopt_core.chain.write().await;
                adopt_core.adopt_chain(&chain, vec![3, 2, 1], 1).await
            });

            for (index, expected_header) in [(0, genesis_header), (1, peer_header)] {
                let Some(NetworkCommand::Request {
                    peer,
                    request: NetworkRequest::GetBlockHeader(requested_index),
                    reply,
                }) = tokio::time::timeout(Duration::from_secs(2), commands.recv())
                    .await
                    .expect("chain adoption timed out waiting for a peer header")
                else {
                    std::panic!("chain adoption did not request peer header {index}");
                };
                assert_eq!(peer, vec![3, 2, 1]);
                assert_eq!(requested_index, index);
                reply
                    .send(NetworkResponse::BlockHeader(expected_header))
                    .unwrap();
            }

            let Some(NetworkCommand::Request {
                peer,
                request: NetworkRequest::GetBlockInfo(1),
                reply,
            }) = tokio::time::timeout(Duration::from_secs(2), commands.recv())
                .await
                .expect("chain adoption timed out waiting for block info")
            else {
                std::panic!("chain adoption did not request block info at the divergence");
            };
            assert_eq!(peer, vec![3, 2, 1]);
            reply.send(NetworkResponse::BlockInfo(peer_info)).unwrap();

            tokio::time::timeout(Duration::from_secs(2), adopt_task)
                .await
                .expect("chain adoption did not finish after receiving the replacement block")
                .expect("chain adoption task panicked")
        });

        let adopted_tip = with_chain(&core, |chain| chain.latest_header().id());
        let adopted_voter_total = with_chain(&core, |chain| chain.voter_total());
        if let Some(task) = core.sync_final.lock().unwrap().take() {
            task.abort();
            runtime.block_on(async {
                let _ = task.await;
            });
        }
        fs::remove_file(path).unwrap();

        assert!(result.is_ok(), "valid peer chain was not adopted: {result:?}");
        assert_eq!(
            adopted_tip,
            peer_header.id()
        );
        assert_eq!(
            adopted_voter_total,
            WU::GDC(),
            "adopting from genesis must preserve genesis balances"
        );
    }

    // The typed transaction message variant must dispatch to the bill handler.
    #[test]
    fn transaction_message_dispatches_to_bill_handler() {
        let (path, runtime, core) = core("transaction_message");
        let owner = Owner::new_sig();
        let amount = WU::try_from(1_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let bill = spending_bill(reference, &owner, amount);
        let tx_contract = tx_contract_from_bill(bill.clone(), &owner);
        let contract_id = tx_contract.id();
        let message = ProtocolMessage::Tx(tx_contract);

        let result = runtime.block_on(core.handle_message(message, vec![1]));

        assert!(result.is_ok());
        assert!(with_chain(&core, |chain| chain.cache().contains_key(&contract_id)));
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            WU::default()
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn handle_epoch_moves_pending_jobs_to_chain_cache() {
        let (path, runtime, core) = core("handle_epoch");
        let owner = Owner::new_sig();
        let job = work_job(&owner, 23);
        let id = job.id();

        runtime.block_on(core.jobs.add_contract(job, Vec::new()));
        core.jobs.handle_consensus(id);
        runtime.block_on(core.handle_epoch());

        assert!(core.jobs.get_job(&id).is_err());
        assert!(with_chain(&core, |chain| chain.take_ctr(id)).is_some());
        fs::remove_file(path).unwrap();
    }

    // A valid funded bill should reserve its referenced UTXO and add the
    // corresponding transaction contract to the blockchain cache.
    #[test]
    fn handle_txctr_adds_transaction_contract_to_cache() -> AgentResult<()> {
        let (path, runtime, core) = core("handle_txctr");
        let owner = Owner::new_sig();
        let amount = WU::try_from(25_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let bill = spending_bill(reference, &owner, amount);
        let tx_contract = tx_contract_from_bill(bill, &owner);

        let contract_id = tx_contract.id();
        runtime.block_on(core.handle_txctr(tx_contract))?;

        assert!(with_chain(&core, |chain| chain.take_ctr(contract_id)).is_some());
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            WU::default()
        );

        fs::remove_file(path).unwrap();
        Ok(())
    }

    // A handled bill must preserve every referenced input if the bill creates
    // more coin value than it spends.
    #[test]
    fn handle_txctr_rejects_inflated_output_and_preserves_utxo() {
        let (path, runtime, core) = core("handle_txctr_inflated");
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
        )], TxIdentifier::COIN);
        let tx_contract = tx_contract_from_bill(bill, &owner);

        assert!(runtime.block_on(core.handle_txctr(tx_contract)).is_err());
        assert!(with_chain(&core, |chain| chain.cache().is_empty()));
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            input_amount
        );

        fs::remove_file(path).unwrap();
    }

    // Work Pointer handling should accept a job only when the requested work
    // size exactly matches the total referenced input value.
    #[test]
    fn handle_job_accepts_exactly_backed_work_pointer() {
        let (path, runtime, core) = core("handle_job_exact");
        let owner = Owner::new_sig();
        let amount = WU::try_from(10_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let gas = marketplace_helpers::objects::WorkSize::build(amount).unwrap();
        let work_ipt = WorkIpt {
            ipt: vec![0],
            gas,
            stall: [71; 32],
        };
        let work = WorkPtr::new(
            work_ipt,
            WorkPtrIpts {
                utxos: vec![reference],
                size: gas,
            },
            owner.as_lock(),
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&work.id()));
        let job_contract = JobContract::new_with_auth(work, auth);
        let job_id = job_contract.id();

        let result = runtime.block_on(core.handle_job(job_contract));
        assert!(
            result.is_ok(),
            "valid fully backed job was rejected: {result:?}"
        );
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            WU::default()
        );
        assert!(core.jobs.get_job(&job_id).is_ok());

        fs::remove_file(path).unwrap();
    }

    // A Work Pointer requesting more value than its inputs contain must be
    // rejected and must restore the referenced UTXOs to the financial state.
    #[test]
    fn handle_job_rejects_unbacked_work_and_preserves_utxos() {
        let (path, runtime, core) = core("handle_job_unbacked");
        let owner = Owner::new_sig();
        let input_amount = WU::try_from(10_000).unwrap();
        let reference = fund_owner(&core, &owner, input_amount);
        let gas = marketplace_helpers::objects::WorkSize::build(
                WU::try_from(25_000).unwrap(),
            )
            .unwrap();
        let work_ipt = WorkIpt {
            ipt: vec![0],
            gas,
            stall: [72; 32],
        };
        let work = WorkPtr::new(
            work_ipt,
            WorkPtrIpts {
                utxos: vec![reference],
                size: marketplace_helpers::objects::WorkSize::build(
                    WU::try_from(25_000).unwrap(),
                )
                .unwrap(),
            },
            owner.as_lock(),
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&work.id()));
        let job_contract = JobContract::new_with_auth(work, auth);
        let job_id = job_contract.id();

        assert!(runtime.block_on(core.handle_job(job_contract)).is_err());
        assert!(core.jobs.get_job(&job_id).is_err());
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            input_amount
        );

        fs::remove_file(path).unwrap();
    }

    // The Work Pointer header is an essential reference. A header not present
    // in the blockchain must prevent job creation and must not reserve UTXOs.
    #[test]
    fn handle_job_rejects_missing_block_header() {
        let (path, runtime, core) = core("handle_job_missing_header");
        let owner = Owner::new_sig();
        let input_amount = WU::try_from(10_000).unwrap();
        let reference = fund_owner(&core, &owner, input_amount);
        let missing_header =
            BlockHeader::new(Block::genesis().header(), &BlockBody::new(Vec::new()));
        let gas = marketplace_helpers::objects::WorkSize::build(input_amount).unwrap();
        let work_ipt = WorkIpt {
            ipt: vec![0],
            gas,
            stall: [73; 32],
        };
        let work = WorkPtr::new(
            work_ipt,
            WorkPtrIpts {
                utxos: vec![reference],
                size: marketplace_helpers::objects::WorkSize::build(input_amount).unwrap(),
            },
            owner.as_lock(),
            missing_header,
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(owner.as_lock().id(), owner.sign(&work.id()));
        let job_contract = JobContract::new_with_auth(work, auth);
        let job_id = job_contract.id();

        assert!(runtime.block_on(core.handle_job(job_contract)).is_err());
        assert!(core.jobs.get_job(&job_id).is_err());
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            input_amount
        );

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn no_proposal_or_validator_is_returned_without_selection() {
        let (path, runtime, core) = core("selection_none");
        let (no_validator, no_proposer) = runtime.block_on(async {
            (
                core.finalize_block(None).await.is_err(),
                core.propose_block().await.is_err(),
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
        let total_gdc = with_chain(&core, |chain| chain.voter_total());

        assert_eq!(
            total_gdc,
            WU::GDC(),
            "test genesis funds the owner but reports no GDC in its header"
        );
        assert_eq!(
            with_chain(&core, |chain| chain.voter_balance(owner.as_voter_lock()).unwrap()),
            total_gdc
        );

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
            let bill = Bill::new(vec![transaction], TxIdentifier::COIN);
            let mut tx_contract = TxContract::new();
            tx_contract.add_bill(TxIdentifier::COIN, bill);
            let previous_block = Block::new(
                genesis.header(),
                BlockBody::new(vec![Contract::TX(tx_contract)]),
            );
            let candidate = Block::empty(previous_block.header());
            let candidate_header = *candidate.header();
            let seed = with_chain(&core, |chain| chain.latest_header().id());
            let proposal = Proposal::new(&owner, candidate_header, &seed);

            let voter = proposal.voter();
            let subusers =
                with_chain(&core, |chain| chain.get_subusers(voter).unwrap());
            max_subusers = max_subusers.max(subusers);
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
        fund_voter(&core, &owner, WU::GDC());
        let block = Block::new(Block::genesis().header(), BlockBody::empty());
        let header = *block.header();
        let seed = header.prev();
        let proposal = Proposal::new(&owner, header, &seed);
        with_chain(&core, |chain| chain.add_cached_block(block));

        assert_eq!(
            runtime.block_on(core.handle_proposal(proposal, Some(vec![1]), None)),
            Ok(())
        );
        assert_eq!(
            core.mempool
                .get_winner_proposal()
                .map(|stored| stored.header().index()),
            Some(1)
        );
        fs::remove_file(path).unwrap();
    }

    // A funded validator must not make an embedded proposal from an unfunded
    // owner acceptable through Core's network-message handler.
    #[test]
    fn handle_validated_rejects_unfunded_embedded_proposal() {
        let (path, runtime, core) = core("unfunded_embedded_proposal");
        let seed = with_chain(&core, |chain| chain.latest_header().id());
        let block = Block::empty(&with_chain(&core, |chain| chain.latest_header()));
        let proposal_owner = Owner::new_sig();
        let proposal = Proposal::new(&proposal_owner, *block.header(), &seed);
        let stake = WU::try_from(WU::GDC().inner().saturating_mul(3)).unwrap();
        let (validator_owner, validated, expected_subusers) = (0..256)
            .find_map(|_| {
                let owner = Owner::new_sig();
                let validated = Validated::new(&owner, Some(proposal.clone()), &seed, 0);
                let total = with_chain(&core, |chain| chain.voter_total() + stake);
                let subusers = marketplace_wallet::voting::subusers_count(
                    validated.voter().get_vrf_opt(&seed).ok()?,
                    stake,
                    total,
                )
                .ok()?;
                (subusers > 0).then_some((owner, validated, subusers))
            })
            .expect("could not construct a validator with positive stake-derived votes");

        fund_voter(&core, &validator_owner, stake);
        assert_eq!(
            with_chain(&core, |chain| chain.get_subusers(validated.voter()).unwrap()),
            expected_subusers
        );
        assert!(
            runtime
                .block_on(core.handle_validated(validated, Some(vec![1])))
                .is_err(),
            "an unfunded embedded proposer must be rejected"
        );
        assert!(core.mempool.get_winner_proposal().is_none());

        fs::remove_file(path).unwrap();
    }

    // Core's spawned finalization loop should advance a fully funded test chain through six epochs.
    // Local cached proposals should finalize without requiring a peer to supply the block.
    #[test]
    fn sync_final_task_advances_full_gdc_chain_through_index_six() {
        let threshold = marketplace_helpers::functions::bft_thresh(25) as u64;
        let owner = (0..2048)
            .find_map(|_| {
                let owner = Owner::new_sig();
                let genesis = Block::test_genesis(&owner);
                let mut previous_header = *genesis.header();

                for _ in 0..6 {
                    // Mirror Core's actual block construction, including the fee
                    // contract that is appended before proposal headers are built.
                    let block =
                        Block::new_with_fee_tx(&previous_header, BlockBody::empty(), &owner);
                    let header = *block.header();
                    let seed = header.prev();
                    let proposal = Proposal::new(&owner, header, &seed);
                    let proposal_vrf = proposal.voter().get_vrf_opt(&seed).ok()?;
                    let proposal_subusers = marketplace_wallet::voting::subusers_count(
                        proposal_vrf,
                        WU::GDC(),
                        WU::GDC(),
                    )
                    .ok()?;
                    if proposal_subusers < 25 {
                        return None;
                    }

                    let validated = Validated::new(&owner, Some(proposal), &seed, 0);
                    let validator_vrf = validated.voter().get_vrf_opt(&seed).ok()?;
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

        assert_eq!(
            with_chain(&core, |chain| chain.voter_balance(owner.as_voter_lock()).unwrap()),
            WU::GDC()
        );

        let reached_six = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                while core.chain.read().await.latest_header().index() < 6 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_ok()
        });

        let reached_index = with_chain(&core, |chain| chain.latest_header().index());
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

    // Concurrent validation, epoch handling, and finalization attempts must make progress.
    #[test]
    fn concurrent_core_operations_make_progress_without_deadlock() {
        let (path, runtime, core) = core("concurrency");
        let core = Arc::new(core);
        let runtime_handle = runtime.handle().clone();
        let workers = 8;
        let barrier = Arc::new(Barrier::new(workers + 1));
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::new();

        for worker in 0..workers {
            let core = Arc::clone(&core);
            let barrier = Arc::clone(&barrier);
            let sender = sender.clone();
            let runtime_handle = runtime_handle.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                for iteration in 0..20 {
                    let block = Block::new(Block::genesis().header(), BlockBody::new(Vec::new()));
                    let _ = runtime_handle.block_on(async {
                        let chain = core.chain.write().await;
                        chain.validate_block(&block, &core.jobs)
                    });
                    runtime_handle.block_on(core.handle_epoch());
                    let _ = runtime_handle.block_on(core.finalize_block(None));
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
        let (path, runtime, core) = core("concurrent_bill_double_spend");
        let runtime_handle = runtime.handle().clone();
        let owner = Owner::new_sig();
        let amount = WU::try_from(25_000).unwrap();
        let reference = fund_owner(&core, &owner, amount);
        let bill = spending_bill(reference, &owner, amount);
        let tx_contract = Arc::new(tx_contract_from_bill(bill, &owner));

        let workers = 2;
        let barrier = Arc::new(Barrier::new(workers + 1));
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::new();

        for _ in 0..workers {
            let core = Arc::clone(&core);
            let tx_contract = Arc::clone(&tx_contract);
            let barrier = Arc::clone(&barrier);
            let sender = sender.clone();
            let runtime_handle = runtime_handle.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                sender
                    .send(
                        runtime_handle
                            .block_on(core.handle_txctr(tx_contract.as_ref().clone()))
                            .is_ok(),
                    )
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
        assert!(with_chain(&core, |chain| chain.cache().contains_key(&tx_contract.id())));
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            WU::default()
        );

        fs::remove_file(path).unwrap();
    }

    // If a later transaction in a bill fails after an earlier transaction has
    // reserved an input, that earlier reservation must be rolled back.
    #[test]
    fn failed_multi_transaction_bill_rolls_back_prior_utxo_reservations() {
        let (path, runtime, core) = core("bill_reservation_rollback");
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
        ], TxIdentifier::COIN);
        let invalid_contract = tx_contract_from_bill(invalid_bill, &owner);

        assert!(runtime.block_on(core.handle_txctr(invalid_contract)).is_err());
        assert!(with_chain(&core, |chain| chain.cache().is_empty()));
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            amount
        );

        let valid_bill = spending_bill(valid_reference, &owner, amount);
        let valid_contract = tx_contract_from_bill(valid_bill, &owner);
        let valid_contract_id = valid_contract.id();

        runtime.block_on(core.handle_txctr(valid_contract))
            .expect("rolled-back UTXO should be spendable");
        assert_eq!(
            with_chain(&core, |chain| chain.gdc_balance(owner.as_lock())),
            WU::default()
        );
        assert!(with_chain(&core, |chain| chain.cache().contains_key(&valid_contract_id)));

        fs::remove_file(path).unwrap();
    }
}
