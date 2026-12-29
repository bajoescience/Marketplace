mod body;
mod header;

pub use body::BlockBody;
use borsh::{BorshDeserialize, BorshSerialize};
pub use header::BlockHeader;
use marketplace_helpers::objects::{AgentResult, ID, IdHash, WU};
use marketplace_wallet::Owner;
use std::{format, vec};

use crate::par_exec::{Bill, Bills, Contract, Tx, TxContract, TxIdentifier, TxOpt, TxOptRef};

/// # Block
///
/// `Block` is a list of contracts finalized by the network during an epoch.
///
/// When `Contracts` are finalized in blocks, they are considered dead state, and immutable.
#[derive(Debug, Clone, BorshSerialize, BorshDeserialize)]
pub struct Block {
    header: BlockHeader,
    body: BlockBody,
}

impl Block {
    /// Create a new Block from a Vec of contracts
    ///
    /// An empty Vector can also be supplied, but it will
    /// have a VRF_threshold that
    /// will ultimately be half the original
    pub fn new(prev_blk_hdr: &BlockHeader, body: BlockBody) -> Self {
        // Get block header
        let header = BlockHeader::new(prev_blk_hdr, &body);

        Self { header, body }
    }

    /// Create a new block with transaction collecting fees
    /// 
    /// We append a Transaction to the end of the block collecting all 
    /// the transaction fees.
    pub fn new_with_fee_tx(prev_blk_hdr: &BlockHeader, mut body: BlockBody, owner: &Owner) -> Self {
        // Store fees tx for every token type
        let mut bills = Bills::new();

        // Get all transaction fees
        for (tid, fees) in body.tx_fees() {
            // Fee tx opt
            let fee_sum: WU = fees.iter()
                .map(|(_, utxo)| utxo.amount())
                .sum();

            let fee_tx_opt = TxOpt::new(owner.as_lock(), fee_sum);
 

            // Create a tx ipt from fees
            let ipts: Vec<_> = fees.into_iter()
                .map(|(ipt, _)| ipt)
                .collect();

            bills.add_bill(
                tid,
                Bill::new(vec![Tx::new(0, tid, Some(ipts), Some(vec![fee_tx_opt]))], tid)
            );
        }

        // Fee contract containing all txs fees
        // should be added to the ned of the block
        let fee_ctr = TxContract::new_from_bills(bills);

        body.add_ctr(Contract::TX(fee_ctr));

        Self {
            header: BlockHeader::new(prev_blk_hdr, &body),
            body
        }
    }

    /// Create a new empty block
    pub fn empty(prev_header: &BlockHeader) -> Self {
        let body = BlockBody::empty();
        Self::new(prev_header, body)
    }

    // Genesis block
    pub fn genesis() -> Self {
        let body = BlockBody::genesis();
        
        Block {
            header: BlockHeader::from_genesis(&body),
            body,
        }
    }

    // Test genesis block
    pub fn test_genesis(owner: &Owner) -> Self {
        let body = BlockBody::test_genesis(owner);

        Block { 
            header: BlockHeader::from_genesis(&body), 
            body 
        }
    }
}

// Getter functions
impl Block {
    // Block id is the hash of it's blockheader
    pub fn id(&self) -> ID {
        self.header().id()
    }

    // Fetch block header
    pub fn header(&self) -> &BlockHeader {
        &self.header
    }

    // Get block body
    pub fn body(&self) -> &BlockBody {
        &self.body
    }

    // Fetch contracts in block
    pub fn ctrs(&self) -> &[Contract] {
        self.body.ctrs()
    }

    /// Check if block is empty
    pub fn is_empty(&self) -> bool {
        self.body().is_empty()
    }

    /// Block iterator for ctrs
    pub fn iter(&self) -> impl Iterator<Item = &Contract> {
        self.body.contents()
    }

    /// Owned Block iterator for ctrs consuming the block
    pub fn iter_owned(self) -> impl Iterator<Item = Contract> {
        self.body.owned_contents()
    }

    // Total gdc in chain after block is added
    pub fn total_gdc(&self) -> [u8; 16] {
        self.header().worth().inner().to_be_bytes()
    }

    // Total utxo sum
    pub fn utxo_sum(&self) -> WU {
        self.body().gdc_utxo_sum()
    }

    // Get amount of gdc in block
    pub fn new_gdc(&self) -> [u8; 16] {
        self.body.new_gdc().inner().to_be_bytes()
    }

    // Get all tx fees in block
    pub fn tx_fees(&self) -> Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)> {
        self.body.tx_fees()
    }

    /// Get block number
    pub fn index(&self) -> u64 {
        self.header().index()
    }
}

// Setter methods
impl Block {
    pub fn add_contract(&mut self, ctr: Contract) {
        self.body.add_ctr(ctr);
    }
}

// Validation
impl Block {
    /// Validate the block uses the same previous header
    pub fn validate(&self, prev_header: &BlockHeader) -> AgentResult<()> {
        // This should be the block header if the previous header is the input of
        // the function.
        let blk_hdr = BlockHeader::new(prev_header, &self.body);

        // Compare headers
        if self.id() != blk_hdr.id() {
            return Err(format!("Error: Block header does not match expected"));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::assert_eq;

    use marketplace_helpers::objects::{IdHash, WU};

    use super::*;

    // Test gdc of block
    #[test]
    pub fn genesis_gdc() {
        let genesis = Block::genesis();

        assert_eq!(
            genesis.header().worth(),
            WU::default()
        );
    }

    // A newly constructed block should expose its previous-header linkage and body.
    #[test]
    fn new_block_exposes_header_and_body() {
        let previous = *Block::genesis().header();
        let body = BlockBody::new(Vec::new());
        let block = Block::new(&previous, body);

        assert_eq!(block.body().len(), 0);
        assert_eq!(block.header().index(), previous.index() + 1);
        assert_eq!(block.header().prev(), previous.id());
        assert_eq!(block.id(), block.header().id());
    }

    // Serialized blocks should deserialize back to an equivalent block.
    #[test]
    fn block_serialization_round_trip() -> Result<(), std::io::Error> {
        let block = Block::genesis();

        let restored = Block::from_bytes(&IdHash::serialize(&block))?;

        assert_eq!(restored.id(), block.id());
        assert_eq!(restored.body().len(), block.body().len());
        assert_eq!(restored.new_gdc(), block.new_gdc());
        Ok(())
    }

    // Block validation should accept the header used to construct the block.
    #[test]
    fn block_validates_against_previous_header() -> AgentResult<()> {
        let previous = *Block::genesis().header();
        let body = BlockBody::new(Vec::new());
        let block = Block::new(&previous, body);

        block.validate(&previous)
    }

    // Block validation should reject a different previous header.
    #[test]
    fn block_rejects_wrong_previous_header() {
        let previous = *Block::genesis().header();
        let body = BlockBody::new(Vec::new());
        let block = Block::new(&previous, body);
        let wrong_previous = BlockHeader::new(&previous, &BlockBody::new(Vec::new()));

        let err = block.validate(&wrong_previous).unwrap_err();
        assert_eq!(err, "Error: Block header does not match expected");
    }
}
