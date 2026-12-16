use marketplace_helpers::{
    functions,
    objects::{AgentResult, Epoch, IdHash, StdResult, ID, WU},
};

use marketplace_primitives::{
    Verify, par_exec::{Contract, JobContract, Tx, TxContract, TxOpt, TxOptRef}, sync_final::{Block, BlockBody, BlockHeader, Proposal, Validated, blockinfo::BlockInfo, voter::Voter},
};
use parking_lot::{MappedMutexGuard, Mutex, MutexGuard};

use std::{
    collections::HashMap, format, panic, path::Path, sync::{RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};

/// Store all `BlockInfo` directly and address them by their epoch
///
///
/// index -> BlockInfo
const BLOCKS: TableDefinition<Epoch, &[u8]> = TableDefinition::new("blocks");

/// Store each block index so as to get block id of corresponding epoch
///
/// index -> block_header
const INDEXES: TableDefinition<Epoch, &[u8]> = TableDefinition::new("indexes");

/// Store metadata for the blockcjain for example:
/// genesis block ("genesis" -> [u8; 32])
/// total goldcoin in chain ("gdc": [u8; 16])
const METADATA: TableDefinition<&str, &[u8]> = TableDefinition::new("metadata");

use marketplace_wallet::{Lock, Owner, voting};

use crate::{Balances, Jobs, State};

// # Blockchain
// Store list of `Blocks`
// that can be used to build state
pub struct Blockchain<B: Balances> {
    // Database
    db: RwLock<Database>,

    // UTXO State
    state: Mutex<Option<State<B>>>,

    // Store key value pair of
    // contract id and Contract to be stored
    cache: Mutex<HashMap<ID, Contract>>,

    // Store received blocks in memory
    recv_blocks: Mutex<HashMap<ID, Block>>,
}

impl<B: Balances> Blockchain<B> {
    /// Initialize a `Blockchain`
    ///
    /// using the path of the blockchain database file
    /// This is used in the initialization
    /// of the Marketplace State
    pub fn init(path: impl AsRef<Path>) -> StdResult<Self> {
        // Initialize blockchain database
        let db = Database::create(path)?;

        let state = State::new();

        let genesis = Block::genesis();

        let blockchain = Self {
            db: RwLock::new(db),
            state: Mutex::new(Some(state)),
            cache: Mutex::new(HashMap::new()),
            recv_blocks: Mutex::new(HashMap::new()),
        };

        blockchain.init_tables(genesis)?;

        Ok(blockchain)
    }

    /// Blockchain test database
    pub fn test(path: impl AsRef<Path>, genesis: Block) -> StdResult<Self> {
        // Initialize blockchain database
        let db = Database::create(path)?;

        let state = State::new();

        let blockchain = Self {
            db: RwLock::new(db),
            state: Mutex::new(Some(state)),
            cache: Mutex::new(HashMap::new()),
            recv_blocks: Mutex::new(HashMap::new())
        };

        blockchain.init_tables(genesis)?;

        Ok(blockchain)
    }

    /// Read from blockchain database
    pub fn db_read(&self) -> RwLockReadGuard<'_, Database> {
        self.db.read().unwrap()
    }

    /// Write to blockchain database
    pub fn db_write(&self) -> RwLockWriteGuard<'_, Database> {
        self.db.write().unwrap()
    }

    /// Interact with state by locking it
    pub fn state(&self) -> MappedMutexGuard<'_, State<B>> {
        MutexGuard::map(
            self.state.lock(),
            |guard| guard.as_mut().unwrap() 
        )
    }

    /// Interact with cached contracts by locking it
    pub fn cache(&self) -> MutexGuard<'_, HashMap<ID, Contract>> {
        self.cache.lock()
    }

    /// Interact with cached blocks by locking it
    pub fn recv_blocks(&self) -> MutexGuard<'_, HashMap<ID, Block>> {
        self.recv_blocks.lock()
    }
}

// Handle cached blocks
impl<B: Balances> Blockchain<B> {
    // Get a cached block
    pub fn get_cached_block(&self, header_id: ID) -> Option<Block> {
        self.recv_blocks().get(&header_id).cloned()
    }

    pub fn add_cached_block(&self, block: Block) {
        self.recv_blocks().insert(block.id(), block);
    }

    /// check if a block exists in cache
    pub fn is_cached_block(&self, block_id: ID) -> bool {
        self.get_cached_block(block_id).is_some()
    }
}

// Handle modifying block body
impl<B: Balances> Blockchain<B> {
    /// Add a sub block to block body to be proposed
    pub fn add_ctrs(&self, ctrs: Vec<Contract>) {
        // Cache should always have a vector because the cache should
        // only be in None state when ctrs are being moved, which is then
        // immediately replaced.
        // If cache is in None state, the cache is corrupted.
        let mut cache = self.cache();

        cache.extend(ctrs.into_iter().map(|ctr| (ctr.id(), ctr)));
    }

    // Get block body to be proposed in a new block
    // from cache
    fn get_block_body(&self) -> BlockBody {
        let mut cache = self.cache();

        BlockBody::new(cache.drain().map(|(_, ctr)| ctr).collect())
    }

    /// Return a new block to be proposed to the network
    /// 
    /// The fee owner claims all the transaction fees in the block
    pub fn new_block(&self, fee_owner: &Owner) -> Block {
        let blockbody = self.get_block_body();

        // Get latest block in chain which acts as new block's prev block
        let prev_hdr = self.latest_header();

        // Return new block
        Block::new_with_fee_tx(&prev_hdr, blockbody, fee_owner)
    }

    /// Remove contract from cache if it exists
    /// and return
    pub fn take_ctr(&self, id: ID) -> Option<Contract> {
        let mut cache = self.cache();

        cache.remove(&id)
    }
}

// Methods for UtxO state
impl<B: Balances> Blockchain<B> {
    // Get gdc_balance
    pub fn gdc_balance(&self, owner: Lock) -> WU {
        self.state().get_gdc_balance(owner)
    }

    // Get voter balance
    pub fn voter_balance(&self, owner: Lock) -> AgentResult<WU> {
        self.state().get_voter_list().voter_balance(owner)
    }

    // Total voter gdc
    pub fn voter_total(&self) -> WU {
        self.state().get_voter_list().total()
    }

    // Update state with contracts in a finalized block
    // block passed in must have been confirmed
    pub fn update_state_with_finalized_block(&self, block: &Block) -> AgentResult<()> {
        // Validate block header using previous block header
        let prev_hdr = self.latest_header();

        block.validate(&prev_hdr)?;

        for ctr in block.ctrs() {
            // Remove contract from cache
            // Given that all contracts must have been added to cache
            // during validation
            let _ = self
                .take_ctr(ctr.id())
                .expect("Error: Contract not found in cache");

            self.state().add_ctr_opt(ctr)?;
        }

        Ok(())
    }

    // Update state with arbitrary block
    pub fn update_state_with_arbitrary_block(
        &self, 
        block: &Block, 
        prev_header: &BlockHeader,
        state: &mut State<B>
    ) -> AgentResult<()> {
        block.validate(&prev_header)?;

        for ctr in block.ctrs() {
            if let Contract::JOB(jobctr) = ctr {
            // block referenced by workptr should exist
                if !self.is_block(&jobctr.blk_hdr()).unwrap() {
                    panic!(
                        "Error: Block {} does not exist in Blockchain",
                        functions::from_bytes(&jobctr.blk_hdr().id())
                    )
                };
            }

            // Update state with ctr
            state.update_ctr_full(ctr)
                .expect("Error Corrupt DB: Invalid Job contract");
        }

        Ok(())
    }

    // Try to take input UTXO's for jobcontracts
    pub fn get_workptr_utxos(
        &self,
        jobctr: &JobContract,
    ) -> AgentResult<Vec<(TxOptRef, TxOpt)>> {
        // Get goldcoin utxo list, which is the only currency that work can be done with
        self.state().get_workptr_utxos(jobctr)
    }

    
    /// Revert jobcontract utxos from lib.rs
    /// Never use this in blockchain.rs which can easily
    /// cause deadlock 
    pub fn revert_jobctr_utxos(&self, utxos: Vec<(TxOptRef, TxOpt)>) {
        let state = self.state();
        state.revert_jobctr_utxos(utxos);
    }

    // Subtracts transaction inputs from the global state
    // If inputs could not be found, a double spend error is assumed.
    pub fn get_bill_utxos(&self, txctr: &TxContract) -> AgentResult<()> {
        self.state().get_bill_utxos(txctr)
    }

    pub fn revert_txctr_utxos(
        &self, 
        tx_ref_opts: Vec<(&Tx, Vec<(TxOptRef, TxOpt)>)>, 
        state: &MutexGuard<'_, State<B>>
    ) {
        state.revert_txctr_utxos(tx_ref_opts);
    }
}

// Getter methods for database
impl<B: Balances> Blockchain<B> {
    // Initialize blockchain database tables
    pub fn init_tables(&self, genesis: Block) -> StdResult<()> {
        let db = self.db_write();
        let mut state = self.state();

        // Update state with genesis block
        // Each tx in genesis block
        for ctr in genesis.ctrs() {
            {
                state.add_ctr_opt(ctr)
                    .expect("Unable to initialize state with genesis block")
            }
        }

        let write_txn = db.begin_write()?;

        // Open tables, and create them if they do not exist
        {
            // Open Blocks table
            // Store block_id -> Block
            let blocks = write_txn.open_table(BLOCKS)?;

            // Open Index table
            //  Store index -> Block Header
            let mut indexes = write_txn.open_table(INDEXES)?;

            // Open metadata table
            let mut metadata = write_txn.open_table(METADATA)?;

            // If block table is empty,
            // clear other tables and initialize them
            // with genesis block.
            if indexes.is_empty()? {
                // If block or metadata is not empty, panic 
                if !blocks.is_empty()? {
                    panic!("Error: Corrupt blockchain database")
                }

                // Add genesis block as metadata and remove
                // any previous data
                metadata.insert("genesis", genesis.serialize().as_slice())?;

                // Store latest block header
                metadata.insert("latest", genesis.header().serialize().as_slice())?;

                // We don't need to store the total gdc in existence, it is the sum of the
                // current chain worth, and the genesis utxo sum

                // Clear all previous indexes if they exist
                while let Some(_) = indexes.pop_first()? {}

                // Add genesis data to index
                indexes.insert(0, genesis.header().serialize().as_slice())?;
            } else {
                metadata.insert("genesis", genesis.serialize().as_slice())?;

                let mut prev_header = *genesis.header();
                
                // Update state with blocks
                for entry in indexes.iter()? {
                    let (index, header) = entry?;

                    let header = BlockHeader::from_bytes(header.value())?;
                    let index = index.value();

                    // Ensure genesis header in metadata matches with first header in index
                    if index == 0 {
                        if prev_header.id() != header.id() {
                            panic!("Error Corrupt DB: Genesis header in metadata does not match chain")
                        }

                        continue;
                    }

                    // Get block info from blocks which must exist
                    // and verify it
                    let blockinfo = blocks.get(index)?
                        .expect("Error Corrupt DB: Blockinfo not found");

                    let blockinfo = BlockInfo::from_bytes(blockinfo.value())?;
                    blockinfo.verify().unwrap_or_else(|err| {
                        panic!("{}", err)
                    });

                    // Ensure block info header matches indexes header
                    let current_header = blockinfo.header();

                    if current_header.id() != header.id() {
                        panic!("Error Corrupt DB: Blockinfo block does not match indexes block")
                    }

                    // Update state with blockinfo block
                    let block = blockinfo.block();
                    // validate block using prev header

                    self.update_state_with_arbitrary_block(
                        block, 
                        &prev_header,
                        &mut state
                    )
                        .map_err(|err| panic!("Err Corrupt DB: {}", err));

                    // The current header after confirmation 
                    // becomes the new prev header for the next loop iteration
                    prev_header = current_header
                }

                // Store latest block header using last prev_header
                metadata.insert("latest", prev_header.serialize().as_slice())?;
            }
        }

        write_txn.commit()?;

        Ok(())
    }

    /// Get a new state updated using the blockchain
    /// up to a certain index
    pub fn new_state(&self, index: Epoch) -> AgentResult<State<B>> {
        let mut state = State::<B>::new();

        // Update state with genesis
        let genesis = self.genesis_block().unwrap();

        // Update state with genesis block
        // Each tx in genesis block
        for ctr in genesis.ctrs() {
            {
                state.add_ctr_opt(ctr)
                    .expect("Unable to initialize state with genesis block")
            }
        }

        // Update state until index
        let mut prev_header = *genesis.header();

        for i in 1..index {
            let Some(blockinfo) = self.get_blockinfo_by_index(i).unwrap() else {
                return Err(format!(
                    "Err Replace Blockchain: Block at index {} not found",
                    i
                ))
            };

            let block = blockinfo.block();

            // Update alt state with blockinfo
            self.update_state_with_arbitrary_block(block, &prev_header, &mut state)?;

            prev_header = *block.header();
        }

        Ok(state)
    }

    /// Replace chain from a certain index
    /// 
    /// the chain must be locked from other threads accessing the blockchain
    /// beore this method should be executed.
    pub fn replace_chain(
        &self,
        mut state: State<B>, 
        new_chain: Vec<(Epoch, BlockInfo)>
    ) -> AgentResult<()> {
        // Ensure the previous epoch before the new chain exists
        let Some(_) = self.get_header_by_index(
            new_chain.first().ok_or("Err: New chain has no blocks")?.0
        ).unwrap() else {
            return Err(format!(
                "Err Replace Blockchain: New chain has no previous header"
            ));
        };

        // last block info
        let last_blockinfo = &new_chain.last()
            .ok_or("Err: New chain has no blocks")?
            .1;

        let header = last_blockinfo.header();

        // Add the new chain to db
        for (_, blockinfo) in new_chain {
            self.add_to_db(blockinfo).unwrap();
        }        

        // Clear all other blocks
        self.clear(header.index() + 1).unwrap();

        // Remove all contracts utxos in cache from state
        {
            self.cache().retain(|_id, ctr| {
                // Keep the entry only if 
                // remove_ctr_ipt succeeds
                state.remove_ctr_ipt(ctr).is_ok()
            });
        }

        // Replace old state with new state
        let mut state_opt = self.state.lock();
        let _ = state_opt.take();
        *state_opt = Some(state);

        Ok(())
    }

    // Clear all indexes from index to the last entry
    pub fn clear(&self, index: Epoch) -> StdResult<()> {
        if index == 0 {
            panic!("Err Clear Blockchain: Cannot clear genesis block")
        }

        let prev_index = index - 1;

        let db = self.db_write();

        let write_txn = db.begin_write()?;

        {
            // Clear all blocks and headers at index
            // Open Blocks table
            let mut blocks = write_txn.open_table(BLOCKS)?;

            // Open Index table
            let mut indexes = write_txn.open_table(INDEXES)?;

            // Open metadata table
            let mut metadata = write_txn.open_table(METADATA)?;

            // Update metadata latest block as block at index
            {
                let Some(header) = indexes.get(prev_index)? else {
                    panic!("Err Clear Blockchain: index {} does not exist", prev_index)
                };

                metadata.insert("latest", header.value())?;
            }

            // For each block after index, delete!
            blocks.retain(|key, _| key <= index)?;
            indexes.retain(|key, _| key <= index)?;
        }

        write_txn.commit()?;

        Ok(())
    }

    /// Get block from index
    pub fn get_blockinfo_by_index(&self, index: Epoch) -> StdResult<Option<BlockInfo>> {
        let read_txn;
        {
            read_txn = self.db_read().begin_read()?;
        }

        // Get Block option indicating absence or presence of the block.
        let block_option = read_txn.open_table(BLOCKS)?.get(index)?;

        Ok(block_option.map(|blkinfo_bytes| {
            BlockInfo::from_bytes(blkinfo_bytes.value()).expect("Error: Block bytes are invalid")
        }))
    }

    /// Get blockchain genesis block
    pub fn genesis_block(&self) -> StdResult<Block> {
        let metadata;
        {
            metadata = self.db_read().begin_read()?.open_table(METADATA)?;
        }

        // Get genesis header, which should exist
        // or panic
        let Some(genesis) = metadata.get("genesis")? else {
            panic!("Illegal: Blockchain has no genesis block")
        };

        Ok(Block::from_bytes(genesis.value())?)
    }

    /// Get latest block header
    pub fn latest_header(&self) -> BlockHeader {
        (|| -> StdResult<BlockHeader> {
            let metadata;

            {
                metadata = self.db_read().begin_read()?.open_table(METADATA)?;
            }

            let Some(header) = metadata.get("latest")? else {
                panic!("Illegal: Blockchain has no block header")
            };

            Ok(BlockHeader::from_bytes(header.value())?)
        })().expect("Error: Could not fetch latest header")
    }

    /// Get blockheader from indexes
    pub fn get_header_by_index(&self, index: Epoch) -> StdResult<Option<BlockHeader>> {
        let indexes;

        {
            indexes = self.db_read().begin_read()?.open_table(INDEXES)?;
        }

        let Some(header_bytes) = indexes.get(index)? else {
            return Ok(None);
        };
        
        Ok(
            Some(BlockHeader::from_bytes(header_bytes.value())?)
        )
    }

    // Latest blockinfo entry in the blockchain
    pub fn latest_blockinfo(&self) -> StdResult<BlockInfo> {
        // Latest block header index
        let index = self.latest_header().index();

        // Get latest block which must exist
        // which is why there is an unwrap
        Ok(self.get_blockinfo_by_index(index)?.unwrap())
    }

    /// Returns the length of the chain which is the latest index + 1
    /// because epoch starts at 0.
    pub fn len(&self) -> Epoch {
        self.latest_header().index() + 1
    }

    /// Check if a block continues the chain
    pub fn is_next(&self, header: &BlockHeader) -> AgentResult<()> {
        let latest_header = self.latest_header();

        if header.prev() != latest_header.id() {
            Err(format!(
                "Err: Block proposed is not part of the chain"
            ))
        } else {
            Ok(())
        }
    }

    /// Confirm block exists in database
    pub fn is_block(&self, header: &BlockHeader) -> StdResult<bool> {
        let indexes;

        {
            indexes = self.db_read().begin_read()?.open_table(INDEXES)?;
        }

        // If header id could not be found or the id in the indexes table does not match
        // the header id, then false is returned
        if let Some(stored_header) = indexes.get(header.index())? {
            let stored_header = BlockHeader::from_bytes(stored_header.value())?;

            if header.id() == stored_header.id() {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Get seed for syncchronous finalization rounds
    pub fn seed(&self) -> ID {
        self.latest_header().id()
    }

    /// Total chain worth in gdc 
    /// which means the sum of all new gdc generated in the chain
    pub fn worth_in_gdc(&self) -> WU {
        let latest_header = self.latest_header();

        latest_header.worth()
    }

    /// Total goldcoin in chain
    pub fn total_gdc(&self) -> WU {
        self.worth_in_gdc() + Block::genesis().utxo_sum()
    }

    /// Check if a block id belongs to a recent block
    ///
    /// A recent block is either the latest block or the block before it.
    pub fn is_recent(&self, id: ID) -> bool {
        let latest = self.latest_header();

        if latest.id() == id || latest.prev() == id {
            return true;
        }

        false
    }

    /// # Blockchain Iterator
    ///
    /// Iterates through the `Blockchain` by taking as input an epoch,
    /// and returning the epoch `Block` followed by the next until
    /// when the `Blockchain` reaches the tip, the iterator returns `None`
    pub fn iter(&self, index: u64) -> impl Iterator<Item = BlockInfo> {
        BlockChainIterator {
            index,
            chain: &self,
        }
    }
}

// Voters
impl<B: Balances> Blockchain<B> {
    /// Get subusers using VRF ouptput
    pub fn get_subusers(&self, voter: &impl Voter) -> AgentResult<u64> {
        // The seed is the previous block hash
        let seed = self.latest_header().id();

        // User gdc balance
        let user_amount = self.voter_balance(voter.owner())?;

        let total_currency = self.voter_total();

        voting::subusers_count(voter.get_vrf_opt(&seed)?, user_amount, total_currency)
    }
}

// Setter methods
impl<B: Balances> Blockchain<B> {
    // Add to file
    fn add_to_db(&self, blockinfo: BlockInfo) -> StdResult<()> {
        // If no header exists, the blockcinfo is invalid
        // and should have been taken care of earlier in the code
        let header = blockinfo.header();
        let index = header.index();

        let write_txn = self.db_write().begin_write()?;

        {
            // Update total gdc in metadata
            let mut metadata = write_txn.open_table(METADATA)?;

            metadata.insert("latest", header.serialize().as_slice())?;

            // Chain must have checked if block index immediately follows the
            // latest block
            let mut indexes = write_txn.open_table(INDEXES)?;

            indexes.insert(index, header.serialize().as_slice())?;

            // Update blocks with block info data
            let mut blocks = write_txn.open_table(BLOCKS)?;
            blocks.insert(index, blockinfo.serialize().as_slice())?;
        }

        write_txn.commit()?;

        Ok(())
    }

    /// Validate block, and ensure every contract is valid, and can be gotten from state
    pub fn validate_block(&self, block: &Block, jobs: &Jobs) -> AgentResult<()> {
        if self.len() != block.index() {
            return Err(format!("Error: Block index is not the next in chain"));
        }

        for ctr in block.iter() {
            // Verify contract
            ctr.verify()?;

            // If contract exists in cache, the contract
            // is already valid with respect to utxo state.
            // Move on!
            let None = self.cache().get(&ctr.id()) else {
                continue;
            };

            // If contract is a Job Contract, check if it exists in
            // jobs list.
            // If it exists, then add the complete job contract to chain cache, and remove
            // job from joblist
            if let Contract::JOB(jobctr) = ctr {
                let Some(_) = jobs.take_job(&jobctr.id()) else {
                    self.add_ctrs(vec![ctr.clone()]);
                    continue;
                };
            }

            // Given that contract has not been found in any local storage
            // we can now add the contract to chain cache after removing it's
            // spent utxo from utxo state
            match ctr {
                Contract::JOB(jobctr) => {
                    // block referenced by workptr should exist
                    if !self.is_block(&jobctr.blk_hdr()).unwrap() {
                        return Err(format!(
                            "Error: Block {} does not exist in Blockchain",
                            functions::from_bytes(&jobctr.blk_hdr().id())
                        ));
                    };

                    // If error removing spent utxos, return Err
                    let _ = self.get_workptr_utxos(jobctr)?;
                }
                Contract::TX(txctr) => {
                    let _ = self.get_bill_utxos(txctr)?;
                }
                _ => {}
            }

            // Add ctr to cache after removing utxos
            // from state
            self.add_ctrs(vec![ctr.clone()]);
        }

        Ok(())
    }    

    /// Validate a proposal
    /// 
    /// This method returns Ok(subuser count) 
    /// if subuser count is greater than 0
    pub fn validate_proposal(&self, proposal: &Proposal) -> AgentResult<u64> {
        // Authenticate proposer 
        proposal.verify()?;

        let voter = proposal.voter();

        // Subusers must be greater than 0
        let subusers = self.get_subusers(voter)?;

        if subusers < 1 {
            return Err(format!(
                "Err Proposal Validation: Proposer subusers is less than 1"
            ))
        }

        Ok(subusers)
    }

    /// Validate Validators
    /// 
    /// This method returns Ok(subuser count) 
    /// if subuser count is greater than 0
    pub fn validate_validators(&self, validated: &Validated) -> AgentResult<(Option<u64>, u64)> {
        // Authenticate validator
        validated.verify()?;

        let voter = validated.voter();

        // Ensure subusers match validated count
        // Subusers must be greater than 0
        let validator_subusers = self.get_subusers(voter)?;

        if validator_subusers < 1 {
            return Err(format!(
                "Err Validator Validation: Proposer subusers is less than 1"
            ))
        }

        // Validate validators proposal if it exists
        let mut proposal_subusers = None;
        if let Some(proposal) = validated.voter().proposal() {
            proposal_subusers = Some(self.validate_proposal(proposal)?);
        }

        Ok((proposal_subusers, validator_subusers))
    }

    /// Validate a blockinfo
    pub fn validate_blockinfo(&self, blockinfo: &BlockInfo) -> AgentResult<()> {
        // Verify blockinfo
        blockinfo.verify()?;

        // Validate validators
        for validator in blockinfo.validators().members() {
            let validated = &validator.validated;
            let declared_subusers = validator.subusers;

            // Verify validator and it's subusers
            let (_, subusers) = self.validate_validators(validated)?;

            if subusers != declared_subusers {
                return Err(format!(
                    "Err Blockinfo Validation: Invalid Validator subusers"
                ))
            };
        }

        Ok(())
    }

    /// Add a new block to the Blockchain
    /// A new BlockHeader instance is created and stored
    /// in memory by the Blockchain
    ///
    /// This method takes a Block from the mempool and
    /// adds it to the chain
    pub fn publish_blockinfo(&self, blockinfo: BlockInfo, jobs: &Jobs) -> AgentResult<()> {
        // Validate blockinfo
        self.validate_blockinfo(&blockinfo)?;

        let block = blockinfo.block();

        // Validate block
        self.validate_block(blockinfo.block(), jobs)?;

        // Put tx outputs from block contracts into the state
        self.update_state_with_finalized_block(block)?;

        // Add block to db
        self.add_to_db(blockinfo)
            .expect("Error: Block could not be added to chain");

        Ok(())
    }
}

// Iterator struct for blockchain
// to iterate through blocks
struct BlockChainIterator<'a, B: Balances> {
    index: u64,
    chain: &'a Blockchain<B>,
}

impl<'a, B: Balances> Iterator for BlockChainIterator<'a, B> {
    type Item = BlockInfo;

    // Returns next block
    fn next(&mut self) -> Option<Self::Item> {
        let block_option = self
            .chain
            .get_blockinfo_by_index(self.index)
            .expect("Error iterating through blockchain");

        self.index += 1;

        block_option
    }
}

#[cfg(test)]
mod tests {

    use crate::{DefaultBalances, state};

    // These tests exercise the blockchain lifecycle: initialization, block publication,
    // block lookup, persistence, iteration, validation, and recent-block tracking.
    use super::*;
    use marketplace_helpers::objects::WorkSize;
    use marketplace_primitives::{
        par_exec::{
            contract::voter::{Voter, VoterContract},
            Bill, ExecuteTime, Tx, TxContract, TxIdentifier, TxOpt, TxOptRef, Whiteroom, WorkPtr,
            work::WorkPtrIpts,
        },
        sync_final::{
            Proposal, Validated, voter::{Voter as SyncVoter, validator::ValidatedWR},
        },
    };
    use marketplace_wallet::Owner;
    use std::{
        assert_eq,
        collections::HashMap,
        fs,
        path::PathBuf,
        sync::{mpsc, Arc, Barrier},
        thread,
        time::Duration,
        vec,
    };

    fn test_db(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "marketplace_ledger_{name}_{}_{:?}.db",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_file(&path);
        path
    }

    fn fund_voter_with(
        chain: &Blockchain<state::DefaultBalances>,
        owner: &Owner,
        amount: WU,
    ) {
        let funding = Tx::new(
            0,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(owner.as_voter_lock(), amount)]),
        );
        chain.state().put_opts(&funding);
    }

    fn fund_voter(chain: &Blockchain<state::DefaultBalances>, owner: &Owner) {
        fund_voter_with(chain, owner, WU::GDC());
    }

    fn consensus_for_block(
        chain: &Blockchain<state::DefaultBalances>,
        block: Block,
        proposal: Option<Proposal>,
        declared_subusers: Option<u64>,
    ) -> BlockInfo {
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        let seed = chain.latest_header().id();

        if let Some(subusers) = declared_subusers {
            let owner = Owner::new_sig();
            fund_voter(chain, &owner);
            let validated = Validated::new(&owner, proposal.clone(), &seed, 0);
            validators
                .add_member(ValidatedWR {
                    validated,
                    subusers,
                })
                .unwrap();
            return BlockInfo::new(block, validators);
        }

        let threshold = functions::bft_thresh(25) as u64;
        let candidate_stake =
            WU::try_from(WU::GDC().inner().saturating_mul(3)).unwrap();

        // Search candidates using the prospective final voter total. Fund and add
        // only a candidate whose live subusers satisfy the quorum.
        for _ in 0..256 {
            if validators.len() as u64 >= threshold {
                break;
            }

            let owner = Owner::new_sig();
            let validated = Validated::new(&owner, proposal.clone(), &seed, 0);
            let prospective_total = chain.voter_total() + candidate_stake;
            let actual_subusers = marketplace_wallet::voting::subusers_count(
                validated.voter().get_vrf_opt(&seed).unwrap(),
                candidate_stake,
                prospective_total,
            )
            .unwrap();

            if actual_subusers >= threshold {
                fund_voter_with(chain, &owner, candidate_stake);
                let live_subusers = chain.get_subusers(validated.voter()).unwrap();
                assert_eq!(live_subusers, actual_subusers);
                validators
                    .add_member(ValidatedWR {
                        validated,
                        subusers: actual_subusers,
                    })
                    .unwrap();
                break;
            }
        }

        assert!(validators.is_consensus(), "could not construct validator quorum");
        BlockInfo::new(block, validators)
    }

    fn funded_proposal(
        chain: &Blockchain<state::DefaultBalances>,
        block: Block,
    ) -> Proposal {
        let proposer_stake = WU::GDC();
        let validator_stake =
            WU::try_from(WU::GDC().inner().saturating_mul(3)).unwrap();

        // Select against the expected final voter total so later validator funding
        // does not invalidate the proposal while constructing a consensual BlockInfo.
        for _ in 0..256 {
            let owner = Owner::new_sig();
            let seed = chain.latest_header().id();
            let proposal = Proposal::new(&owner, *block.header(), &seed);
            let expected_total = chain.voter_total() + proposer_stake + validator_stake;
            let subusers = marketplace_wallet::voting::subusers_count(
                proposal.voter().get_vrf_opt(&seed).unwrap(),
                proposer_stake,
                expected_total,
            )
            .unwrap();

            if subusers > 0 {
                fund_voter_with(chain, &owner, proposer_stake);
                return proposal;
            }
        }

        panic!("could not construct a proposer with subusers");
    }

    fn blockinfo(chain: &Blockchain<state::DefaultBalances>, block: Block) -> BlockInfo {
        let proposal = funded_proposal(chain, block.clone());
        consensus_for_block(chain, block, Some(proposal), None)
    }

    // A quorum agreeing on the next empty block should pass block-info validation.
    #[test]
    fn validate_blockinfo_accepts_next_empty_block_consensus() -> StdResult<()> {
        let threshold = functions::bft_thresh(25) as u64;
        let mut selected = None;

        for index in 0..2048 {
            let owner = Owner::new_sig();
            let candidate_path = test_db(&format!("validate_empty_consensus_{index}"));
            let candidate = Blockchain::<DefaultBalances>::test(
                &candidate_path,
                Block::test_genesis(&owner),
            )?;
            let block = Block::empty(&candidate.latest_header());
            let seed = candidate.latest_header().id();
            let validated = Validated::new(&owner, None, &seed, 0);
            let subusers = candidate.get_subusers(validated.voter())?;

            if subusers >= threshold {
                selected = Some((candidate_path, candidate, owner, block, subusers));
                break;
            }

            drop(candidate);
            fs::remove_file(candidate_path)?;
        }

        let (selected_path, chain, owner, block, subusers) =
            selected.expect("could not find a test-genesis owner with quorum subusers");
        let seed = chain.latest_header().id();
        let validated = Validated::new(&owner, None, &seed, 0);
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        validators
            .add_member(ValidatedWR { validated, subusers })
            .unwrap();
        let info = BlockInfo::new(block, validators);

        assert!(chain.validate_blockinfo(&info).is_ok());

        fs::remove_file(selected_path)?;
        Ok(())
    }

    // A funded proposer and a validator quorum agreeing on the proposed block should pass.
    #[test]
    fn validate_blockinfo_accepts_authenticated_proposal() -> StdResult<()> {
        let threshold = functions::bft_thresh(25) as u64;
        let mut selected = None;

        for index in 0..2048 {
            let owner = Owner::new_sig();
            let candidate_path = test_db(&format!("validate_authenticated_proposal_{index}"));
            let candidate = Blockchain::<DefaultBalances>::test(
                &candidate_path,
                Block::test_genesis(&owner),
            )?;
            let block = Block::empty(&candidate.latest_header());
            let seed = candidate.latest_header().id();
            let proposal = Proposal::new(&owner, *block.header(), &seed);
            let validated = Validated::new(&owner, Some(proposal.clone()), &seed, 0);
            let subusers = candidate.get_subusers(validated.voter())?;

            if subusers >= threshold
                && candidate.get_subusers(proposal.voter())? >= 1
            {
                let mut validators = Whiteroom::<ValidatedWR, 33>::new();
                validators
                    .add_member(ValidatedWR { validated, subusers })
                    .unwrap();
                selected = Some((
                    candidate_path,
                    candidate,
                    BlockInfo::new(block, validators),
                ));
                break;
            }

            drop(candidate);
            fs::remove_file(candidate_path)?;
        }

        let (selected_path, chain, info) =
            selected.expect("could not find a test-genesis owner for authenticated proposal");

        assert!(chain.validate_blockinfo(&info).is_ok());

        fs::remove_file(selected_path)?;
        Ok(())
    }

    // A proposal from an owner with no stake must be rejected even with a valid validator quorum.
    #[test]
    fn validate_blockinfo_rejects_unfunded_proposer() -> StdResult<()> {
        let path = test_db("validate_unfunded_proposer");
        let chain = Blockchain::<DefaultBalances>::init(&path)?;
        let block = Block::empty(&chain.latest_header());
        let seed = chain.latest_header().id();
        let proposal = Proposal::new(&Owner::new_sig(), *block.header(), &seed);
        let info = consensus_for_block(&chain, block, Some(proposal), None);

        assert!(chain.validate_blockinfo(&info).is_err());

        fs::remove_file(path)?;
        Ok(())
    }

    // A proposal whose block differs from the validators' agreed header must be rejected.
    #[test]
    fn validate_blockinfo_rejects_proposal_disagreeing_with_consensus() -> StdResult<()> {
        let path = test_db("validate_proposal_mismatch");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let parent = chain.latest_header();
        let proposed = Block::empty(&parent);
        let proposal = funded_proposal(&chain, proposed);
        let other_block = Block::new(&parent, BlockBody::genesis());
        let info = consensus_for_block(&chain, other_block, Some(proposal), None);

        assert!(chain.validate_blockinfo(&info).is_err());

        fs::remove_file(path)?;
        Ok(())
    }

    // A validator without a positive stake-derived vote count must not validate a quorum.
    #[test]
    fn validate_blockinfo_rejects_unfunded_validator() -> StdResult<()> {
        let path = test_db("validate_unfunded_validator");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let block = Block::empty(&chain.latest_header());
        let owner = Owner::new_sig();
        let seed = chain.latest_header().id();
        let validated = Validated::new(&owner, None, &seed, 0);
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        validators
            .add_member(ValidatedWR {
                validated,
                subusers: functions::bft_thresh(25) as u64,
            })
            .unwrap();
        let info = BlockInfo::new(block, validators);

        assert!(chain.validate_blockinfo(&info).is_err());

        fs::remove_file(path)?;
        Ok(())
    }

    // A funded validator must not make an unfunded embedded proposal valid.
    #[test]
    fn validate_validators_rejects_unfunded_embedded_proposal() -> StdResult<()> {
        let path = test_db("validate_unfunded_embedded_proposal");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let seed = chain.latest_header().id();
        let validator_owner = Owner::new_sig();
        fund_voter(&chain, &validator_owner);
        let proposal_owner = Owner::new_sig();
        let proposal = Proposal::new(&proposal_owner, *Block::empty(&chain.latest_header()).header(), &seed);
        let validated = Validated::new(&validator_owner, Some(proposal), &seed, 0);

        assert!(
            chain.get_subusers(validated.voter())? > 0,
            "validator stake should independently qualify the validator"
        );
        assert!(
            chain.validate_validators(&validated).is_err(),
            "an embedded proposal must be checked for proposer stake"
        );

        fs::remove_file(path)?;
        Ok(())
    }

    // A claimed vote weight below the BFT threshold must not be accepted as consensus.
    #[test]
    fn validate_blockinfo_rejects_below_threshold_votes() -> StdResult<()> {
        let path = test_db("validate_below_threshold");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let block = Block::empty(&chain.latest_header());
        let info = consensus_for_block(
            &chain,
            block,
            None,
            Some((functions::bft_thresh(25) - 1) as u64),
        );

        assert!(chain.validate_blockinfo(&info).is_err());

        fs::remove_file(path)?;
        Ok(())
    }

    // Validator votes must be bounded by stake-derived subusers, not only be nonzero.
    #[test]
    fn validate_blockinfo_rejects_inflated_validator_weight() -> StdResult<()> {
        let path = test_db("validate_inflated_validator_weight");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let block = Block::empty(&chain.latest_header());
        let declared_subusers = functions::bft_thresh(25) as u64;
        let stake = WU::try_from(WU::GDC().inner() / 2).unwrap();
        let mut underweight_validator = None;

        for _ in 0..256 {
            let owner = Owner::new_sig();
            fund_voter_with(&chain, &owner, stake);
            let seed = chain.latest_header().id();
            let validated = Validated::new(&owner, None, &seed, 0);
            let actual_subusers = chain.get_subusers(validated.voter()).unwrap();

            if actual_subusers > 0 && actual_subusers < declared_subusers {
                underweight_validator = Some(validated);
                break;
            }
        }

        let validated = underweight_validator
            .expect("could not find a funded validator with fewer votes than claimed");
        let mut validators = Whiteroom::<ValidatedWR, 33>::new();
        validators
            .add_member(ValidatedWR {
                validated,
                subusers: declared_subusers,
            })
            .unwrap();
        let info = BlockInfo::new(block, validators);

        assert!(
            chain.validate_blockinfo(&info).is_err(),
            "a validator must not create quorum by claiming more votes than its stake permits"
        );

        fs::remove_file(path)?;
        Ok(())
    }

    // Test Transaction Contract where owner sends money to another and
    // the rest to himself
    fn ctr(owner: &Owner, owner1: &Owner) -> Contract {
        let ipt = Some(vec![TxOptRef::new([255; 32], 0)]);

        let opt = Some(vec![
            TxOpt::new(owner1.as_lock(), WU::try_from(30000).unwrap()),
            TxOpt::new(owner.as_lock(), WU::GDC() - WU::try_from(30000).unwrap()),
        ]);

        let bill = Bill::new(vec![Tx::new(
            0,
            TxIdentifier::COIN,
            ipt.clone(),
            opt.clone(),
        )]);

        let key = owner.sign(&bill.id());

        let mut txctr = TxContract::new(bill);

        txctr.add_auth(owner.as_lock(), key);

        Contract::TX(txctr)
    }

    // Test a new chain has one block: genesis block
    // test the single block is the genesis block
    #[test]
    fn init_blockchain() -> StdResult<()> {
        let path = test_db("init");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;

        // Only one block
        assert_eq!(chain.len(), 1);

        // Single block is genesis
        let genesis = Block::genesis();
        let total_genesis_gdc = WU::GDC() + WU::GDC();
        assert_eq!(chain.total_gdc(), total_genesis_gdc);
        assert_eq!(genesis.header().worth(), WU::default());
        assert_eq!(chain.voter_total(), WU::GDC());
        assert_eq!(
            chain.voter_balance(Lock::VOTER(functions::founders()))?,
            WU::GDC()
        );
        assert_eq!(
            chain.gdc_balance(Lock::SIG(functions::founders())),
            WU::GDC()
        );
        assert_eq!(chain.latest_header().id(), genesis.id());

        fs::remove_file(path)?;
        Ok(())
    }

    // A validated voter contract is cached and applied when its block is finalized.
    #[test]
    fn finalized_voter_contract_unpins_utxo() -> StdResult<()> {
        let path = test_db("finalized_voter_unpin");
        let owner = Owner::new_sig();
        let voter_lock = owner.as_voter_lock();
        let amount = WU::try_from(22_000).unwrap();
        let funding = Tx::new(
            0,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(voter_lock, amount)]),
        );
        let reference = TxOptRef::new(funding.id(), 0);
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        chain.state().put_opts(&funding);
        let initial_voter_total = chain.voter_total();

        let unpin = Contract::VOTER(VoterContract::new(
            Voter { ipt: reference },
            &owner,
        ));
        let block = Block::new(&chain.latest_header(), BlockBody::new(vec![unpin]));
        chain.validate_block(&block, &Jobs::new())?;
        chain.update_state_with_finalized_block(&block)?;

        assert_eq!(chain.voter_total(), initial_voter_total - amount);
        assert_eq!(chain.gdc_balance(voter_lock), amount);
        assert!(!chain.state().get_voter_list().is_pinned(reference));

        fs::remove_file(path)?;
        Ok(())
    }

    // Return no blocks when iteration begins beyond the current chain tip.
    #[test]
    fn iterator_returns_none_after_the_tip() -> StdResult<()> {
        let path = test_db("iterator_after_tip");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;

        assert!(chain.iter(chain.len()).next().is_none());
        assert!(chain.get_blockinfo_by_index(1)?.is_none());

        fs::remove_file(path)?;
        Ok(())
    }

    // The genesis block should be retrievable and recognized as the latest recent block.
    #[test]
    fn genesis_block_is_recent_and_retrievable() -> StdResult<()> {
        let path = test_db("genesis_recent");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let genesis = chain.genesis_block()?;

        assert_eq!(genesis.id(), Block::genesis().id());
        assert!(chain.is_recent(genesis.id()));
        assert!(!chain.is_recent([42; 32]));

        fs::remove_file(path)?;
        Ok(())
    }

    // Contracts added to the cache should be included in the next block and removed from the cache.
    #[test]
    fn cached_contracts_are_consumed_by_new_block() -> StdResult<()> {
        let path = test_db("cached_contracts");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let contract = Contract::genesis();
        let id = contract.id();
        chain.add_ctrs(vec![contract]);

        assert!(chain.cache().get(&id).is_some());

        // The fee owner argument now identifies the account that receives block fees.
        let fee_owner = Owner::new_sig();
        let block = chain.new_block(&fee_owner);

        assert_eq!(block.index(), 1);
        assert_eq!(block.header().prev(), Block::genesis().id());
        // A cached contract plus the automatically appended fee contract should be in the block.
        assert_eq!(block.ctrs().len(), 2);
        assert_eq!(block.ctrs()[0].id(), id);
        assert!(chain.cache().get(&id).is_none());
        // Even an empty block body receives a fee transaction contract.
        assert_eq!(chain.new_block(&fee_owner).ctrs().len(), 1);

        fs::remove_file(path)?;
        Ok(())
    }

    // A cached contract can be looked up, removed exactly once, and reused by ID.
    #[test]
    fn cache_take_is_atomic_and_only_returns_existing_contract() -> StdResult<()> {
        let path = test_db("cache_take");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let contract = Contract::genesis();
        let id = contract.id();

        assert!(chain.take_ctr(id).is_none());
        chain.add_ctrs(vec![contract.clone()]);
        assert_eq!(chain.take_ctr(id).unwrap().id(), contract.id());
        assert!(chain.take_ctr(id).is_none());
        assert!(chain.cache().is_empty());

        fs::remove_file(path)?;
        Ok(())
    }

    // Blocks received from peers should be retrievable by header ID and replaceable by that ID.
    #[test]
    fn received_blocks_are_cached_by_header_id() -> StdResult<()> {
        let path = test_db("received_block_cache");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let block = Block::empty(&chain.latest_header());
        let block_id = block.id();

        assert!(!chain.is_cached_block(block_id));
        assert!(chain.get_cached_block(block_id).is_none());

        chain.add_cached_block(block.clone());
        assert!(chain.is_cached_block(block_id));
        assert_eq!(
            chain.get_cached_block(block_id).expect("cached block missing").id(),
            block_id,
        );

        drop(chain);
        fs::remove_file(path)?;
        Ok(())
    }

    // Concurrent peer-block insertion and lookup must make progress without losing cached blocks.
    #[test]
    fn concurrent_received_block_cache_access_makes_progress() -> StdResult<()> {
        let path = test_db("received_block_cache_concurrency");
        let chain = Arc::new(Blockchain::<state::DefaultBalances>::init(&path)?);
        let first = Block::empty(&chain.latest_header());
        let second = Block::empty(first.header());
        let first_id = first.id();
        let second_id = second.id();
        let workers = 8;
        let barrier = Arc::new(Barrier::new(workers + 1));
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::new();

        for _ in 0..workers {
            let chain = Arc::clone(&chain);
            let first = first.clone();
            let second = second.clone();
            let barrier = Arc::clone(&barrier);
            let sender = sender.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                for _ in 0..100 {
                    chain.add_cached_block(first.clone());
                    chain.add_cached_block(second.clone());
                    assert!(chain.is_cached_block(first_id));
                    assert!(chain.is_cached_block(second_id));
                }
                sender.send(()).unwrap();
            }));
        }
        drop(sender);

        barrier.wait();
        for _ in 0..workers {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("concurrent cached-block access deadlocked");
        }
        for handle in handles {
            handle
                .join()
                .expect("concurrent cached-block worker panicked");
        }

        assert_eq!(chain.get_cached_block(first_id).unwrap().id(), first_id);
        assert_eq!(chain.get_cached_block(second_id).unwrap().id(), second_id);

        drop(chain);
        fs::remove_file(path)?;
        Ok(())
    }

    // Publishing a block with outputs should persist its block data and rebuild
    // the corresponding financial state when the database is reopened.
    #[test]
    fn published_block_persists_across_database_reopen() -> StdResult<()> {
        let recipient = Owner::new_sig();
        let recipient_amount = WU::try_from(30_000u128).unwrap();
        let threshold = functions::bft_thresh(25) as u64;
        let mut selected = None;

        for index in 0..2048 {
            let owner = Owner::new_sig();
            let candidate_path =
                test_db(&format!("persistence_{index}"));
            let candidate = Blockchain::<state::DefaultBalances>::test(
                &candidate_path,
                Block::test_genesis(&owner),
            )?;
            let funding_tx = Contract::test_genesis(&owner).txs().remove(0);
            let input_ref = TxOptRef::new(funding_tx.id(), 1);
            let input_amount = funding_tx.opts()[1].amount();
            let owner_amount = input_amount - recipient_amount;
            let bill = Bill::new(vec![Tx::new(
                0,
                TxIdentifier::COIN,
                Some(vec![input_ref]),
                Some(vec![
                    TxOpt::new(recipient.as_lock(), recipient_amount),
                    TxOpt::new(owner.as_lock(), owner_amount),
                ]),
            )]);
            let bill_id = bill.id();
            let mut tx_contract = TxContract::new(bill);
            tx_contract.add_auth(owner.as_lock(), owner.sign(&bill_id));
            let contract = Contract::TX(tx_contract);
            let parent = candidate.latest_header();
            let block = Block::new(
                &parent,
                BlockBody::new(vec![contract.clone()]),
            );
            let seed = parent.id();
            let proposal = Proposal::new(&owner, *block.header(), &seed);
            let validated = Validated::new(&owner, Some(proposal.clone()), &seed, 0);
            let subusers = candidate.get_subusers(validated.voter())?;

            if subusers >= threshold
                && candidate.get_subusers(proposal.voter())? >= 1
            {
                candidate.validate_block(&block, &Jobs::new())?;
                let mut validators = Whiteroom::<ValidatedWR, 33>::new();
                validators
                    .add_member(ValidatedWR { validated, subusers })
                    .unwrap();
                selected = Some((
                    candidate_path,
                    candidate,
                    owner,
                    recipient,
                    contract,
                    block.clone(),
                    owner_amount,
                    recipient_amount,
                    BlockInfo::new(block, validators),
                ));
                break;
            }

            drop(candidate);
            fs::remove_file(candidate_path)?;
        }

        let (
            selected_path,
            chain,
            owner,
            recipient,
            contract,
            block,
            owner_amount,
            recipient_amount,
            info,
        ) = selected.expect("could not find a funded test-genesis owner");
        chain.publish_blockinfo(info, &Jobs::new())?;
        let block_id = block.id();

        // The indexes table now stores serialized block headers, not raw block IDs.
        let stored_header = {
            let read = chain.db_read();
            let txn = read.begin_read()?;
            let indexes = txn.open_table(INDEXES)?;
            let bytes = indexes
                .get(1)?
                .expect("published block should have an index-table entry");
            BlockHeader::from_bytes(bytes.value())?
        };
        assert_eq!(stored_header.id(), block_id);

        assert_eq!(chain.len(), 2);
        let latest = chain.latest_header();
        assert!(chain.is_block(&latest)?);
        assert_eq!(chain.gdc_balance(owner.as_lock()), owner_amount);
        assert_eq!(chain.gdc_balance(recipient.as_lock()), recipient_amount);
        assert!(chain.cache().is_empty());

        drop(chain);
        let reopened = Blockchain::<state::DefaultBalances>::test(
            &selected_path,
            Block::test_genesis(&owner),
        )
            .expect("reopening a persisted block with a transaction should succeed");

        assert_eq!(reopened.len(), 2);
        assert_eq!(reopened.latest_header().id(), block_id);
        assert!(reopened.is_block(&reopened.latest_header())?);
        let stored_info = reopened
            .get_blockinfo_by_index(1)?
            .expect("published block should be stored at index 1");
        let stored_block = stored_info.block();
        assert_eq!(stored_block.id(), block_id);
        assert_eq!(stored_block.ctrs().len(), 1);
        assert_eq!(stored_block.ctrs()[0].id(), contract.id());
        assert_eq!(reopened.gdc_balance(owner.as_lock()), owner_amount);
        assert_eq!(
            reopened.gdc_balance(recipient.as_lock()),
            recipient_amount
        );

        fs::remove_file(selected_path)?;
        Ok(())
    }

    // Sequential writes must retain their indices and parent links after reopening the database.
    #[test]
    fn sequential_block_writes_remain_consistent_after_reopen() -> StdResult<()> {
        let threshold = functions::bft_thresh(25) as u64;
        let mut selected = None;

        for index in 0..2048 {
            let owner = Owner::new_sig();
            let candidate_path = test_db(&format!("sequential_persistence_{index}"));
            let candidate = Blockchain::<state::DefaultBalances>::test(
                &candidate_path,
                Block::test_genesis(&owner),
            )?;
            let mut previous = candidate.latest_header();
            let mut all_live = true;

            for _ in 0..3 {
                let block = Block::empty(&previous);
                let seed = previous.id();
                let proposal = Proposal::new(&owner, *block.header(), &seed);
                let validated = Validated::new(&owner, Some(proposal.clone()), &seed, 0);
                let validator_subusers = marketplace_wallet::voting::subusers_count(
                    validated.voter().get_vrf_opt(&seed)?,
                    candidate.voter_balance(validated.voter().owner())?,
                    candidate.voter_total(),
                )?;
                let proposal_subusers = marketplace_wallet::voting::subusers_count(
                    proposal.voter().get_vrf_opt(&seed)?,
                    candidate.voter_balance(proposal.voter().owner())?,
                    candidate.voter_total(),
                )?;
                if validator_subusers < threshold || proposal_subusers < 1 {
                    all_live = false;
                    break;
                }
                previous = *block.header();
            }

            if all_live {
                selected = Some((candidate_path, candidate, owner));
                break;
            }

            drop(candidate);
            fs::remove_file(candidate_path)?;
        }

        let (selected_path, chain, owner) =
            selected.expect("could not find a test-genesis owner for sequential blocks");
        let mut previous_header = chain.latest_header();
        let mut expected_ids = Vec::new();

        for _ in 1..=3 {
            let block = Block::empty(&previous_header);
            expected_ids.push(block.id());
            let block_header = *block.header();
            let seed = previous_header.id();
            previous_header = block_header;
            let proposal = Proposal::new(&owner, block_header, &seed);
            let validated = Validated::new(&owner, Some(proposal), &seed, 0);
            let subusers = chain.get_subusers(validated.voter())?;
            let mut validators = Whiteroom::<ValidatedWR, 33>::new();
            validators
                .add_member(ValidatedWR { validated, subusers })
                .unwrap();
            chain.publish_blockinfo(
                BlockInfo::new(block, validators),
                &Jobs::new(),
            )?;

            // Sequential writes must also store the full header in the indexes table.
            let stored_header = {
                let read = chain.db_read();
                let txn = read.begin_read()?;
                let indexes = txn.open_table(INDEXES)?;
                let bytes = indexes
                    .get(block_header.index())?
                    .expect("each sequential block should have an index-table entry");
                BlockHeader::from_bytes(bytes.value())?
            };
            assert_eq!(stored_header.index(), block_header.index());
        }

        assert_eq!(chain.len(), 4);
        drop(chain);

        let reopened = Blockchain::<state::DefaultBalances>::test(
            &selected_path,
            Block::test_genesis(&owner),
        )?;
        assert_eq!(reopened.len(), 4);
        let mut previous_id = Block::test_genesis(&owner).id();

        for index in 1u64..=3 {
            let info = reopened
                .get_blockinfo_by_index(index)?
                .expect("sequential block info should exist after reopening");
            let block = info.block();

            assert_eq!(block.index(), index);
            assert_eq!(block.header().prev(), previous_id);
            previous_id = block.id();
        }

        let latest = reopened.latest_header();
        assert_eq!(latest.index(), 3);
        assert_eq!(latest.id(), previous_id);

        fs::remove_file(selected_path)?;
        Ok(())
    }

    // A block extending a different parent must be rejected without changing the persisted tip.
    #[test]
    fn publishing_a_fork_does_not_change_the_chain_tip() -> StdResult<()> {
        let path = test_db("fork_write");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let alternate_parent = Block::test_genesis(&Owner::new_sig());
        let fork = Block::empty(alternate_parent.header());
        let original_tip = chain.latest_header().id();

        assert!(chain
            .publish_blockinfo(blockinfo(&chain, fork), &Jobs::new())
            .is_err());
        assert_eq!(chain.len(), 1);
        assert_eq!(chain.latest_header().id(), original_tip);
        assert!(chain.get_blockinfo_by_index(1)?.is_none());

        fs::remove_file(path)?;
        Ok(())
    }

    // A validated replacement block extending the shared ancestor should graft
    // onto the chain, update its persisted tip, and restore the supplied state.
    #[test]
    fn replace_chain_grafts_a_valid_extension() -> StdResult<()> {
        let path = test_db("valid_chain_graft");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let parent = chain.latest_header();
        let existing_block = Block::empty(&parent);
        let existing_info = consensus_for_block(&chain, existing_block, None, None);
        chain.validate_blockinfo(&existing_info)?;

        let replacement_block = Block::new_with_fee_tx(
            &parent,
            BlockBody::empty(),
            &Owner::new_sig(),
        );
        assert_ne!(replacement_block.id(), existing_info.header().id());
        assert_eq!(replacement_block.header().prev(), parent.id());
        assert_eq!(replacement_block.index(), existing_info.header().index());
        let replacement_id = replacement_block.id();
        let replacement_info = blockinfo(&chain, replacement_block);
        chain.validate_blockinfo(&replacement_info)?;

        // The replacement starts at an existing index and shares its parent.
        chain.add_to_db(existing_info)?;
        let replacement_state = chain.state().clone();
        chain.replace_chain(replacement_state, vec![(1, replacement_info)])?;

        assert_eq!(chain.len(), 2);
        assert_eq!(chain.latest_header().id(), replacement_id);
        assert_eq!(
            chain
                .get_blockinfo_by_index(1)?
                .expect("grafted block should be stored")
                .header()
                .id(),
            replacement_id
        );
        assert!(
            chain.state.lock().is_some(),
            "grafting must restore the supplied state"
        );
        assert_eq!(
            chain.gdc_balance(Lock::SIG(functions::founders())),
            WU::GDC(),
            "the supplied replacement state should remain available after grafting"
        );

        drop(chain);
        fs::remove_file(path)?;
        Ok(())
    }

    // A confirmed block should remove its contracts from the cache and apply
    // their transactions to the state. This method does not confirm the block;
    // that is handled by publish_blockinfo before calling it.
    #[test]
    fn confirmed_block_consumes_cached_contract_and_updates_state() -> StdResult<()> {
        let path = test_db("confirmed_block");
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let owner = Owner::new_sig();
        let recipient = Owner::new_sig();
        let contract = ctr(&owner, &recipient);
        let id = contract.id();
        chain.add_ctrs(vec![contract.clone()]);

        let block = Block::new(&chain.latest_header(), BlockBody::new(vec![contract]));

        chain.update_state_with_finalized_block(&block)?;
        assert!(chain.take_ctr(id).is_none());

        fs::remove_file(path)?;
        Ok(())
    }

    // Arbitrary-block replay must validate the supplied parent before consuming
    // inputs, then apply a valid transaction to the provided state.
    #[test]
    fn arbitrary_block_update_validates_parent_and_applies_transaction() -> StdResult<()> {
        let path = test_db("arbitrary_block_update");
        let chain = Blockchain {
            db: RwLock::new(Database::create(&path)?),
            state: Mutex::new(Some(State::<state::DefaultBalances>::new())),
            cache: Mutex::new(HashMap::new()),
            recv_blocks: Mutex::new(HashMap::new())
        };
        let owner = Owner::new_sig();
        let recipient = Owner::new_sig();
        let owner_lock = owner.as_lock();
        let recipient_lock = recipient.as_lock();
        let amount = WU::try_from(1_000u128).unwrap();
        let input_ref = TxOptRef::new([101; 32], 0);
        let mut state = State::<state::DefaultBalances>::new();
        state
            .get_mut_coin_balance_list()
            .put(input_ref, TxOpt::new(owner_lock, amount));

        let tx = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![input_ref]),
            Some(vec![TxOpt::new(recipient_lock, amount)]),
        );
        let bill = Bill::new(vec![tx]);
        let mut auth = HashMap::new();
        auth.insert(owner_lock.id(), owner.sign(&bill.id()));
        let contract = Contract::TX(TxContract::new_with_auth(bill, auth));
        let previous = Block::genesis().header().to_owned();
        let block = Block::new(&previous, BlockBody::new(vec![contract]));
        let wrong_previous = BlockHeader::new(&previous, &BlockBody::empty());

        assert!(chain
            .update_state_with_arbitrary_block(&block, &wrong_previous, &mut state)
            .is_err());
        assert_eq!(state.get_gdc_balance(owner_lock), amount);
        assert_eq!(state.get_gdc_balance(recipient_lock), WU::default());

        chain.update_state_with_arbitrary_block(&block, &previous, &mut state)?;
        assert_eq!(state.get_gdc_balance(owner_lock), WU::default());
        assert_eq!(state.get_gdc_balance(recipient_lock), amount);

        drop(chain);
        fs::remove_file(path)?;
        Ok(())
    }

    // If a later transaction references a missing UTXO, UTXOs removed by earlier
    // transactions in the bill must be restored to the coin state.
    #[test]
    fn get_bill_utxos_rolls_back_earlier_transaction_on_missing_input() -> StdResult<()> {
        let path = test_db("bill_missing_input");
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let first_ref = TxOptRef::new([11; 32], 0);
        let missing_ref = TxOptRef::new([12; 32], 0);
        let first_output = TxOpt::new(lock, WU::try_from(100u128).unwrap());
        chain
            .state()
            .get_mut_coin_balance_list()
            .put(first_ref, first_output);

        let first = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![first_ref]),
            Some(vec![TxOpt::new(lock, first_output.amount())]),
        );
        let second = Tx::new(
            2,
            TxIdentifier::COIN,
            Some(vec![missing_ref]),
            Some(vec![TxOpt::new(lock, WU::try_from(50u128).unwrap())]),
        );
        let bill = Bill::new(vec![first, second]);
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&bill.id()));
        let txctr = TxContract::new_with_auth(bill, auth);

        let err = chain.get_bill_utxos(&txctr).unwrap_err();
        assert!(err.contains("could not be found"));
        assert_eq!(chain.gdc_balance(lock), first_output.amount());

        fs::remove_file(path)?;
        Ok(())
    }

    // A transaction must not be able to create output value larger than the
    // value of its referenced inputs. This also verifies that a conservation
    // failure does not silently consume the input UTXO.
    #[test]
    fn get_bill_utxos_rejects_inflated_outputs_and_preserves_input() -> StdResult<()> {
        let path = test_db("bill_inflated_output");
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let input_ref = TxOptRef::new([71; 32], 0);
        let input_amount = WU::try_from(100u128).unwrap();
        {
            let state = chain.state();
            state
                .get_mut_coin_balance_list()
                .put(input_ref, TxOpt::new(lock, input_amount));
        }

        let tx = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![input_ref]),
            Some(vec![TxOpt::new(
                lock,
                WU::try_from(250u128).unwrap(),
            )]),
        );
        let bill = Bill::new(vec![tx]);
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&bill.id()));
        let txctr = TxContract::new_with_auth(bill, auth);

        let err = chain.get_bill_utxos(&txctr).unwrap_err();
        assert!(err.contains("ipts and opts not equal"));
        assert_eq!(chain.gdc_balance(lock), input_amount);

        fs::remove_file(path)?;
        Ok(())
    }

    // An inflated later transaction must not leave inputs from earlier valid
    // transactions reserved. All UTXOs consumed before the failure are rolled
    // back, while the failing transaction's input must also be restored.
    #[test]
    fn get_bill_utxos_rolls_back_all_inputs_when_later_output_is_inflated() -> StdResult<()> {
        let path = test_db("bill_later_inflated_output");
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let first_ref = TxOptRef::new([75; 32], 0);
        let second_ref = TxOptRef::new([76; 32], 0);
        let first_amount = WU::try_from(100u128).unwrap();
        let second_amount = WU::try_from(100u128).unwrap();
        {
            let state = chain.state();
            let mut balances = state.get_mut_coin_balance_list();
            balances.put(first_ref, TxOpt::new(lock, first_amount));
            balances.put(second_ref, TxOpt::new(lock, second_amount));
        }

        let valid = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![first_ref]),
            Some(vec![TxOpt::new(lock, first_amount)]),
        );
        let inflated = Tx::new(
            2,
            TxIdentifier::COIN,
            Some(vec![second_ref]),
            Some(vec![TxOpt::new(
                lock,
                WU::try_from(250u128).unwrap(),
            )]),
        );
        let bill = Bill::new(vec![valid, inflated]);
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&bill.id()));
        let txctr = TxContract::new_with_auth(bill, auth);

        let err = chain.get_bill_utxos(&txctr).unwrap_err();
        assert!(err.contains("ipts and opts not equal"));
        assert_eq!(chain.gdc_balance(lock), first_amount + second_amount);

        fs::remove_file(path)?;
        Ok(())
    }

    // Authentication failure in a later bill transaction must return the error
    // and restore UTXOs already removed for preceding transactions.
    #[test]
    fn get_bill_utxos_rolls_back_earlier_transaction_on_auth_failure() -> StdResult<()> {
        let path = test_db("bill_auth_failure");
        let owner = Owner::new_sig();
        let unauthenticated_owner = Owner::new_sig();
        let lock = owner.as_lock();
        let unauthenticated_lock = unauthenticated_owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let first_ref = TxOptRef::new([21; 32], 0);
        let second_ref = TxOptRef::new([22; 32], 0);
        let first_output = TxOpt::new(lock, WU::try_from(100u128).unwrap());
        let second_output = TxOpt::new(unauthenticated_lock, WU::try_from(200u128).unwrap());
        {
            let state = chain.state();
            let mut balances = state.get_mut_coin_balance_list();
            balances.put(first_ref, first_output);
            balances.put(second_ref, second_output);
        }

        let first = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![first_ref]),
            Some(vec![TxOpt::new(lock, first_output.amount())]),
        );
        let second = Tx::new(
            2,
            TxIdentifier::COIN,
            Some(vec![second_ref]),
            Some(vec![TxOpt::new(lock, second_output.amount())]),
        );
        let bill = Bill::new(vec![first, second]);
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&bill.id()));
        let txctr = TxContract::new_with_auth(bill, auth);

        let err = chain.get_bill_utxos(&txctr).unwrap_err();
        assert!(err.contains("Tx Output"));
        assert_eq!(chain.gdc_balance(lock), first_output.amount());
        assert_eq!(
            chain.gdc_balance(unauthenticated_lock),
            second_output.amount()
        );

        fs::remove_file(path)?;
        Ok(())
    }

    // A bill whose transactions are all valid should remove every referenced
    // UTXO and retain no remaining native-coin balance.
    #[test]
    fn get_bill_utxos_removes_all_inputs_on_success() -> StdResult<()> {
        let path = test_db("bill_success");
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let refs = [TxOptRef::new([31; 32], 0), TxOptRef::new([32; 32], 0)];
        let amounts = [
            WU::try_from(100u128).unwrap(),
            WU::try_from(200u128).unwrap(),
        ];
        {
            let state = chain.state();
            let mut balances = state.get_mut_coin_balance_list();
            for (reference, amount) in refs.iter().zip(amounts.iter()) {
                balances.put(*reference, TxOpt::new(lock, *amount));
            }
        }

        let transactions = refs
            .iter()
            .zip(amounts.iter())
            .map(|(reference, amount)| {
                Tx::new(
                    1,
                    TxIdentifier::COIN,
                    Some(vec![*reference]),
                    Some(vec![TxOpt::new(lock, *amount)]),
                )
            })
            .collect();
        let bill = Bill::new(transactions);
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&bill.id()));
        let txctr = TxContract::new_with_auth(bill, auth);

        chain.get_bill_utxos(&txctr)?;
        assert_eq!(chain.gdc_balance(lock), WU::default());

        fs::remove_file(path)?;
        Ok(())
    }

    // Authentication failure for a later work UTXO must restore UTXOs removed
    // before the failure and return the authentication error.
    #[test]
    fn get_workptr_utxos_rolls_back_on_later_auth_failure() -> StdResult<()> {
        let path = test_db("work_auth_failure");
        let owner = Owner::new_sig();
        let unauthenticated_owner = Owner::new_sig();
        let lock = owner.as_lock();
        let unauthenticated_lock = unauthenticated_owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let refs = [TxOptRef::new([41; 32], 0), TxOptRef::new([42; 32], 0)];
        let outputs = [
            TxOpt::new(lock, WU::try_from(10_000u128).unwrap()),
            TxOpt::new(unauthenticated_lock, WU::try_from(20_000u128).unwrap()),
        ];
        
        {
            let state = chain.state();
            let mut balances = state.get_mut_coin_balance_list();
            for (reference, output) in refs.iter().zip(outputs.iter()) {
                balances.put(*reference, *output);
            }
        }

        let work = WorkPtr::new(
            [51; 32],
            WorkSize::build(WU::try_from(15_000u128).unwrap()).unwrap(),
            WorkPtrIpts {
                utxos: refs.to_vec(),
                size: WorkSize::build(WU::try_from(15_000u128).unwrap()).unwrap(),
            },
            lock,
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&work.id()));
        let jobctr = JobContract::new_with_auth(work, auth);

        let err = chain.get_workptr_utxos(&jobctr).unwrap_err();
        assert!(err.contains("Tx Output"));
        assert_eq!(chain.gdc_balance(lock), outputs[0].amount());
        assert_eq!(
            chain.gdc_balance(unauthenticated_lock),
            outputs[1].amount()
        );

        fs::remove_file(path)?;
        Ok(())
    }

    // A bad signature on a later Work Pointer input must restore both the
    // failing UTXO and any earlier authenticated inputs already removed.
    // Retrying with valid signatures confirms that all inputs remain usable.
    #[test]
    fn get_workptr_utxos_restores_all_inputs_on_later_invalid_signature() -> StdResult<()> {
        let path = test_db("work_later_invalid_signature");
        let first_owner = Owner::new_sig();
        let second_owner = Owner::new_sig();
        let wrong_signer = Owner::new_sig();
        let first_lock = first_owner.as_lock();
        let second_lock = second_owner.as_lock();
        let refs = [TxOptRef::new([45; 32], 0), TxOptRef::new([46; 32], 0)];
        let amount = WU::try_from(10_000u128).unwrap();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        {
            let state = chain.state();
            let mut balances = state.get_mut_coin_balance_list();
            balances.put(refs[0], TxOpt::new(first_lock, amount));
            balances.put(refs[1], TxOpt::new(second_lock, amount));
        }

        let work = WorkPtr::new(
            [52; 32],
            WorkSize::build(amount + amount).unwrap(),
            WorkPtrIpts {
                utxos: refs.to_vec(),
                size: WorkSize::build(amount + amount).unwrap(),
            },
            first_lock,
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut invalid_auth = HashMap::new();
        invalid_auth.insert(first_lock.id(), first_owner.sign(&work.id()));
        invalid_auth.insert(second_lock.id(), wrong_signer.sign(&work.id()));
        let invalid_job = JobContract::new_with_auth(work.clone(), invalid_auth);

        assert!(chain.get_workptr_utxos(&invalid_job).is_err());
        assert_eq!(chain.gdc_balance(first_lock), amount);
        assert_eq!(chain.gdc_balance(second_lock), amount);

        let mut valid_auth = HashMap::new();
        valid_auth.insert(first_lock.id(), first_owner.sign(&work.id()));
        valid_auth.insert(second_lock.id(), second_owner.sign(&work.id()));
        let valid_job = JobContract::new_with_auth(work, valid_auth);
        let reserved = chain.get_workptr_utxos(&valid_job)?;

        assert_eq!(reserved.len(), refs.len());
        assert_eq!(chain.gdc_balance(first_lock), WU::default());
        assert_eq!(chain.gdc_balance(second_lock), WU::default());

        fs::remove_file(path)?;
        Ok(())
    }

    // The work size requested by a Work Pointer must be backed by the actual
    // value of all referenced input UTXOs. If it requests more than those
    // inputs contain, the inputs must be restored rather than consumed.
    #[test]
    fn get_workptr_utxos_rejects_unbacked_work_size_and_restores_inputs() -> StdResult<()> {
        let path = test_db("work_unbacked_size");
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let refs = [TxOptRef::new([81; 32], 0), TxOptRef::new([82; 32], 0)];
        let input_amounts = [
            WU::try_from(6_000u128).unwrap(),
            WU::try_from(4_000u128).unwrap(),
        ];
        {
            let state = chain.state();
            let mut balances = state.get_mut_coin_balance_list();
            for (reference, amount) in refs.iter().zip(input_amounts.iter()) {
                balances.put(*reference, TxOpt::new(lock, *amount));
            }
        }

        let work = WorkPtr::new(
            [83; 32],
            WorkSize::build(WU::try_from(15_000u128).unwrap()).unwrap(),
            WorkPtrIpts {
                utxos: refs.to_vec(),
                size: WorkSize::build(WU::try_from(15_000u128).unwrap()).unwrap(),
            },
            lock,
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&work.id()));
        let jobctr = JobContract::new_with_auth(work, auth);

        let err = chain.get_workptr_utxos(&jobctr).unwrap_err();
        assert!(err.contains("work size"));
        assert_eq!(
            chain.gdc_balance(lock),
            input_amounts[0] + input_amounts[1],
        );

        fs::remove_file(path)?;
        Ok(())
    }

    // A Work Pointer is valid only when the sum of its authenticated input
    // UTXOs exactly equals the requested work size. On success, all inputs
    // are reserved and removed from the visible coin balance.
    #[test]
    fn get_workptr_utxos_accepts_exact_input_sum() -> StdResult<()> {
        let path = test_db("work_exact_sum");
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let refs = [TxOptRef::new([91; 32], 0), TxOptRef::new([92; 32], 0)];
        let input_amounts = [
            WU::try_from(6_000u128).unwrap(),
            WU::try_from(4_000u128).unwrap(),
        ];
        {
            let state = chain.state();
            let mut balances = state.get_mut_coin_balance_list();
            for (reference, amount) in refs.iter().zip(input_amounts.iter()) {
                balances.put(*reference, TxOpt::new(lock, *amount));
            }
        }

        let work = WorkPtr::new(
            [93; 32],
            WorkSize::build(WU::try_from(10_000u128).unwrap()).unwrap(),
            WorkPtrIpts {
                utxos: refs.to_vec(),
                size: WorkSize::build(WU::try_from(10_000u128).unwrap()).unwrap(),
            },
            lock,
            *Block::genesis().header(),
            ExecuteTime::NOW,
        );
        let mut auth = HashMap::new();
        auth.insert(lock.id(), owner.sign(&work.id()));
        let jobctr = JobContract::new_with_auth(work, auth);

        let removed = chain.get_workptr_utxos(&jobctr)?;
        assert_eq!(removed.len(), refs.len());
        assert_eq!(chain.gdc_balance(lock), WU::default());

        fs::remove_file(path)?;
        Ok(())
    }

    // Explicit job UTXO restoration must preserve every UTXO and its reference.
    #[test]
    fn revert_jobctr_utxos_restores_all_removed_utxos() -> StdResult<()> {
        let path = test_db("job_utxo_revert");
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let chain = Blockchain::<state::DefaultBalances>::init(&path)?;
        let refs = [TxOptRef::new([61; 32], 0), TxOptRef::new([62; 32], 1)];
        let outputs = [
            TxOpt::new(lock, WU::try_from(75u128).unwrap()),
            TxOpt::new(lock, WU::try_from(125u128).unwrap()),
        ];

        chain.revert_jobctr_utxos(refs.iter().copied().zip(outputs.iter().copied()).collect());
        assert_eq!(
            chain.gdc_balance(lock),
            outputs[0].amount() + outputs[1].amount(),
        );

        fs::remove_file(path)?;
        Ok(())
    }

    // Concurrent cache, state, and database operations must make bounded
    // progress without requiring genesis initialization.
    #[test]
    fn concurrent_access_makes_progress_without_deadlock() -> StdResult<()> {
        let path = test_db("concurrency");
        let db = Database::create(&path)?;
        let chain = Arc::new(Blockchain {
            db: RwLock::new(db),
            state: Mutex::new(Some(State::<state::DefaultBalances>::new())),
            cache: Mutex::new(HashMap::new()),
            recv_blocks: Mutex::new(HashMap::new())
        });
        let workers = 8;
        let barrier = Arc::new(Barrier::new(workers + 1));
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::new();

        for _ in 0..workers {
            let chain = Arc::clone(&chain);
            let barrier = Arc::clone(&barrier);
            let sender = sender.clone();
            handles.push(thread::spawn(move || {
                let owner = Owner::new_sig();
                barrier.wait();
                for _ in 0..100 {
                    let contract = Contract::genesis();
                    let id = contract.id();
                    chain.add_ctrs(vec![contract]);
                    let _ = chain.take_ctr(id);

                    let lock = owner.as_lock();
                    let _ = chain.gdc_balance(lock);
                    let read = chain.db_read();
                    let _ = read.begin_read();
                    drop(read);
                }
                sender.send(()).unwrap();
            }));
        }
        drop(sender);

        barrier.wait();
        for _ in 0..workers {
            receiver
                .recv_timeout(Duration::from_secs(15))
                .expect("concurrent blockchain operations deadlocked");
        }
        for handle in handles {
            handle
                .join()
                .expect("concurrent blockchain worker panicked");
        }

        fs::remove_file(path)?;
        Ok(())
    }
}
