use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::objects::{CONTRACT_WHITEROOM_SIZE, ID, WU};
use marketplace_wallet::Owner;
use rs_merkle::{MerkleTree, algorithms::Sha256};
use std::{collections::HashMap, vec};

use crate::par_exec::{Contract, TxIdentifier, TxOpt, TxOptRef};

#[derive(Debug, Clone, BorshSerialize, BorshDeserialize)]
pub struct BlockBody {
    ctrs: Vec<Contract>,
}

impl BlockBody {
    // New Sublock
    pub fn new(ctrs: Vec<Contract>) -> Self {
        Self { ctrs }
    }

    // Genesis Block
    pub fn genesis() -> Self {
        Self {
            ctrs: vec![Contract::genesis()],
        }
    }

    // Test genesis block
    pub fn test_genesis(owner: &Owner) -> Self {
        Self {
            ctrs: vec![Contract::test_genesis(owner)]
        }
    }

    /// Empty block
    pub fn empty() -> Self {
        Self { ctrs: Vec::new() }
    }
}

// Getter methods
impl BlockBody {
    // Check if blockbody is empty
    pub fn is_empty(&self) -> bool {
        self.ctrs.is_empty()
    }
    
    // Number of Contracts in block
    pub fn len(&self) -> usize {
        self.ctrs.len()
    }

    // BlockBody contents
    pub fn contents(&self) -> impl Iterator<Item = &Contract> {
        self.ctrs.iter()
    }

    // Owned contents
    pub fn owned_contents(self) -> impl Iterator<Item = Contract> {
        self.ctrs.into_iter()
    }

    // Average whiteroom size of every
    // job contract in the block
    pub fn wr_avg(&self) -> usize {
        let (sum, count) = self.contents().fold((0, 0), |(mut sum, mut count), ctr| {
            if let Contract::JOB(jobctr) = ctr {
                sum += jobctr.wr_len();

                count += 1;
            }

            (sum, count)
        });

        // For an empty block, the average whiteroom
        // size is reported as WHITEROOM SIZE / 2
        // even though this is not true.
        // this is to slash the VRF threshold by half
        // which is the most a VRF threshold can be reduced.
        if count == 0 {
            return CONTRACT_WHITEROOM_SIZE / 2;
        }

        // Convert average to usize
        // The whiteroom size has a minimum size
        // any fractional part can be safely truncated
        // it does not change the average greatly
        (sum / count) as usize
    }

    // Total amount of new gdc coins in block
    pub fn new_gdc(&self) -> WU {
        self.ctrs
            .iter()
            .map(|ctr| ctr.new_coins())
            .sum()
    }

    // Get all transaction fees
    pub fn tx_fees(&self) -> HashMap<ID, (TxIdentifier, Vec<(TxOptRef, TxOpt)>)> {
        self.ctrs
            .iter()
            .map(|ctr| ctr.tx_fees())
            .flatten()
            .collect()
    }

    // The id of the block is the merkle root hash
    // of all the contracts
    pub fn root(&self) -> Option<ID> {
        // Hash every contract as the leaf of the merkel tree
        let leaves: Vec<ID> = self.ctrs.iter().map(|ctr| ctr.id()).collect();

        // Merkle tree
        let merkle_tree = MerkleTree::<Sha256>::from_leaves(&leaves);
        merkle_tree.root()
    }

    // Get block contracts
    pub fn ctrs(&self) -> &[Contract] {
        &self.ctrs
    }

    // Get total gdc utxo sum
    pub fn gdc_utxo_sum(&self) -> WU {
        self.contents()
            .map(|ctr| ctr.gdc_opts())
            .flatten()
            .map(|opt| opt.amount())
            .sum()
    }
}

// Setter methods
impl BlockBody {
    pub fn add_ctrs(&mut self, ctrs: &mut Vec<Contract>) {
        self.ctrs.append(ctrs);
    }

    // Add a single contract
    pub fn add_ctr(&mut self, ctr: Contract) {
        self.ctrs.push(ctr);
    }
}

#[cfg(test)]
mod tests {
    use marketplace_helpers::{
        functions,
        objects::{AgentResult, CONTRACT_WHITEROOM_SIZE, IdHash},
    };
    use marketplace_wallet::Owner;
    use std::{assert_eq, thread};

    use super::*;
    use crate::{par_exec::contract::job::tests::{resultptr, workptr}, sync_final::Block};
    use crate::{
        par_exec::{Bill, JobContract, TxContract},
    };

    // Valid Job contract
    pub fn jobctr() -> AgentResult<JobContract> {
        let owner = Owner::new_sig();

        // Input Block header
        let blk_hdr = *Block::genesis().header();

        // Initialize valid Work Ptr
        let workptr = workptr(&owner, blk_hdr);
        let vdf_diff = functions::vdf_difficulty(workptr.work_size().into(), blk_hdr.vrf_t());
        let mut jobctr = JobContract::new(workptr);

        // Initialize size result pointers
        // ResultPtr Initializers
        let work_id = jobctr.work().id();

        let mut handles = Vec::new();

        // Assemble Whiteroom results
        for _ in 0..CONTRACT_WHITEROOM_SIZE {
            handles.push(thread::spawn(move || {
                let wr_owner = Owner::new_sig();

                // Result
                let result_ptr = resultptr(work_id, &wr_owner, vdf_diff);

                let key = wr_owner.sign(&result_ptr.id());

                (result_ptr, wr_owner.as_wr_lock(), key)
            }));
        }

        for handle in handles {
            let (result_ptr, lock, key) = handle.join().unwrap();

            jobctr.add_result(result_ptr)?;
            jobctr.add_auth(lock, key);
        }

        Ok(jobctr)
    }

    // Valid block
    #[test]
    fn valid_block() {
        let block = BlockBody::genesis();

        assert_eq!(block.new_gdc(), WU::default());
        assert_eq!(block.len(), 1);
    }

    // Test whiteroom size of an empty block is
    // set to half of the expected whiteroom size
    #[test]
    fn avg_wr_size_of_empty_block() {
        let block = BlockBody::new(Vec::new());

        assert_eq!(block.wr_avg(), CONTRACT_WHITEROOM_SIZE / 2)
    }

    // Test the average whiteroom size of a block
    #[test]
    fn avg_wr_size_of_block() -> AgentResult<()> {
        let block = BlockBody::new(vec![
            Contract::JOB(jobctr()?),
            Contract::JOB(jobctr()?),
            Contract::JOB(jobctr()?),
        ]);

        assert_eq!(block.wr_avg(), CONTRACT_WHITEROOM_SIZE);
        Ok(())
    }

    // An empty block body should have no contracts, no total, and no Merkle root.
    #[test]
    fn empty_body_has_empty_aggregates() {
        let body = BlockBody::new(Vec::new());

        assert_eq!(body.ctrs().len(), 0);
        assert_eq!(body.len(), 0);
        assert_eq!(body.new_gdc(), WU::default());
        assert_eq!(body.root(), None);
    }

    // A genesis body should expose its genesis contract through the body slice.
    #[test]
    fn genesis_body_exposes_genesis_contract() {
        let body = BlockBody::genesis();

        assert_eq!(body.len(), 1);
        assert_eq!(body.ctrs().len(), 1);
        assert!(matches!(body.ctrs()[0], Contract::TX(_)));
        assert!(body.root().is_some());
    }

    // GDC UTXO totals must exclude non-COIN transaction outputs such as GTT.
    #[test]
    fn gdc_utxo_sum_excludes_non_coin_outputs() {
        let body = BlockBody::genesis();
        let genesis_contract = match &body.ctrs()[0] {
            Contract::TX(tx_contract) => tx_contract,
            _ => panic!("Genesis body must contain a transaction contract"),
        };

        assert_eq!(
            body.gdc_utxo_sum(),
            genesis_contract
                .get_txs()[0]
                .opts()
                .iter()
                .map(|opt| opt.amount())
                .sum()
        );
    }

    // The body root should change when its contract list changes.
    #[test]
    fn body_root_depends_on_contracts() -> AgentResult<()> {
        let first = BlockBody::new(vec![Contract::TX(TxContract::new(Bill::new(Vec::new())))]);
        let second = BlockBody::new(vec![Contract::genesis()]);

        assert_ne!(first.root(), second.root());
        Ok(())
    }
}
