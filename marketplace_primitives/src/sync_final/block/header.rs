use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::{
    functions, objects::{ID, IdHash, VRF_T, WU},
};

use crate::sync_final::block::BlockBody;

#[derive(BorshSerialize, BorshDeserialize, Debug, Clone, Copy)]
pub struct BlockHeader {
    // Block number starting from 0 (genesis block)
    index: u64,

    // Contract merkle root
    ctr_merkle_root: Option<ID>,

    // Previous block ID
    prev: ID,

    // Total woth of gdc in chain
    // given by sum of gdc mined by the network
    worth: WU,

    // VRF threshold
    vrf_t: VRF_T,

    // Timestamp
    timestamp: u64,
}

// Associated functions
impl BlockHeader {
    pub fn from_genesis(genesis_body: &BlockBody) -> Self {
        Self {
            index: 0,
            ctr_merkle_root: genesis_body.root(),
            prev: [0u8; 32],

            // Amount of new gdc
            worth: WU::default(),

            // Max 255 bit number which means a
            // whiteroom selection probability of 1
            vrf_t: [255; 32],

            timestamp: functions::genesis_timestamp(),
        }
    }

    // New Block Header instance
    // Usually created with Blockchain
    pub fn new(prev_header: &BlockHeader, body: &BlockBody) -> Self {
        Self {
            index: prev_header.index() + 1,
            ctr_merkle_root: body.root(),
            prev: prev_header.id(),
            worth: body.new_gdc() + prev_header.worth,

            // Calculate new VRF threshold
            // as described in whitepaper.
            vrf_t: functions::get_vrf(body.wr_avg(), prev_header.vrf_t()),
            timestamp: functions::timestamp()
        }
    }
}

// Getter methods
impl BlockHeader {
    // Get epoch
    pub fn index(&self) -> u64 {
        self.index
    }

    // Get total amount of gdc in blockchain
    pub fn worth(&self) -> WU {
        self.worth
    }

    // Get VRF threshold for current epoch
    pub fn vrf_t(&self) -> VRF_T {
        self.vrf_t
    }

    // Get previous block header
    pub fn prev(&self) -> ID {
        self.prev
    }
}

// Setter methods
impl BlockHeader {}

impl PartialEq for BlockHeader {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

#[cfg(test)]
mod tests {
    use marketplace_helpers::objects::IdHash;

    use crate::sync_final::block::BlockBody;

    use super::*;

    // Genesis headers should initialize the chain at epoch zero.
    #[test]
    fn genesis_header_has_initial_values() {
        let body = BlockBody::genesis();
        let header = BlockHeader::from_genesis(&body);

        assert_eq!(header.index(), 0);
        assert_eq!(header.prev(), [0u8; 32]);
        // Genesis worth is zero: genesis UTXOs are reserves, not newly mined GDC.
        assert_eq!(header.worth(), WU::default());
        assert_eq!(header.vrf_t(), [255u8; 32]);
    }

    // A new header should reference its previous header and body-derived values.
    #[test]
    fn new_header_references_previous_header_and_body() {
        let body = BlockBody::genesis();
        let previous = BlockHeader::from_genesis(&body);
        let body = BlockBody::new(Vec::new());
        let header = BlockHeader::new(&previous, &body);

        assert_eq!(header.index(), previous.index() + 1);
        assert_eq!(header.prev(), previous.id());
        assert_eq!(header.worth(), body.new_gdc() + previous.worth());
        assert_eq!(
            header.vrf_t(),
            functions::get_vrf(body.wr_avg(), previous.vrf_t())
        );
    }

    // Rebuilding a header from the same previous header and body should be deterministic.
    #[test]
    fn header_construction_is_deterministic() {
        let body = BlockBody::genesis();
        let previous = BlockHeader::from_genesis(&body);
        let body = BlockBody::new(Vec::new());

        let first = BlockHeader::new(&previous, &body);
        let second = BlockHeader::new(&previous, &body);

        assert_eq!(first, second);
        assert_eq!(first.id(), second.id());
    }
}
