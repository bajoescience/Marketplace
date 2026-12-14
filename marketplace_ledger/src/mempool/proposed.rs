use std::{cmp::Ordering, collections::{HashMap, HashSet}, format};

use marketplace_helpers::objects::{AgentResult, ID, IdHash};
use marketplace_primitives::sync_final::{Block, BlockHeader, Proposal, Proposer};
use marketplace_wallet::voting::EXPECTED_VOTERS;

pub struct ProposedBlock {
    // Winning Proposed block
    winner: Option<Proposal>,

    // Store blocks
    blocks: HashMap<ID, Block>,

    // Store proposal id to prevent doubles
    proposals: HashSet<ID>,

    // Total proposal subuser count
    proposer_count: u64,
}

impl ProposedBlock {
    pub fn new() -> Self {
        Self {
            winner: None,
            blocks: HashMap::new(),
            proposals: HashSet::new(),
            proposer_count: 0,
        }
    }
}

// Getter methods
impl ProposedBlock {
    pub fn is_full(&self) -> bool {
        if self.proposer_count >= EXPECTED_VOTERS as u64 {
            true
        } else {
            false
        }
    }
}

// Getter methods
impl ProposedBlock {
    pub fn winner_proposal(&self) -> Option<&Proposal> {
        self.winner.as_ref()
    }

    // Return winning block
    pub fn winner_block(&self) -> Option<&Block> {
        let header = self.winner_proposal()?.header();

        self.blocks.get(&header.id())
    }

    // Get a block
    pub fn get_block(&self, header_id: ID) -> Option<&Block> {
        self.blocks.get(&header_id)
    }
}

// Setters methods
impl ProposedBlock {
    // Add proposal id to list of seen proposals
    pub fn add_proposal(&mut self, proposal: &Proposal, subusers: u64) {
        // Ensure proposal has not been added before
        if self.proposals.contains(&proposal.id()) {
            return;
        }

        self.proposals.insert(proposal.id());
        self.proposer_count += subusers;
    }

    pub fn add_block(&mut self, block: Block) {
        self.blocks.insert(block.id(), block);
    }

    // Update proposal count
    pub fn update_subusers(&mut self, subusers: u64) {
        self.proposer_count += subusers;
    }

    // Update winner
    pub fn update_winner(&mut self, proposal: Proposal) {
        self.winner.take();

        self.winner = Some(proposal)
    }

    // Compare new gdc of blocks, if proposer gdc is greater
    // the method returns Ordering::Greater
    // if less, returns Ordering::Less
    // if both contain the same blocks, method returns Ordering::Equal
    pub fn cmp_block_gdc(&self, proposer: &Proposer) -> Ordering {
        match &self.winner {
            Some(current_winner) => {
                // The proposal with block having the greater gdc is chosen as the winning block
                let ordering = proposer
                    .header()
                    .worth()
                    .partial_cmp(&current_winner.header().worth())
                    .unwrap();

                if let Ordering::Equal = ordering {
                    // Comapre block ids, the one with higher block id is considered greater
                    let proposer_id = proposer.header().id();
                    let current_id = current_winner.header().id();

                    // If proposer id is greater than current_winner
                    // return Ordering::Greater
                    return proposer_id.partial_cmp(&current_id).unwrap();
                }

                return ordering;
            }
            None => Ordering::Greater,
        }
    }
}

#[cfg(test)]
mod tests {
    use marketplace_primitives::sync_final::{Block, Proposal};
    use marketplace_wallet::Owner;

    use super::ProposedBlock;

    fn proposal() -> Proposal {
        let owner = Owner::new_sig();
        let header = *Block::genesis().header();
        Proposal::new(&owner, header, &header.prev())
    }

    // Adding a winner should retain its proposal and corresponding block.
    #[test]
    fn add_stores_winner_and_block() {
        let mut proposed = ProposedBlock::new();
        let proposal = proposal();
        let block = Block::genesis();

        proposed.add_proposal(&proposal, 3);
        proposed.add_block(block.clone());
        proposed.update_winner(proposal.clone());

        assert_eq!(proposed.proposer_count, 3);
        assert_eq!(proposed.winner_proposal().unwrap().id(), proposal.id());
        assert_eq!(proposed.winner_block().unwrap().id(), block.id());
    }

    // Additional proposer support should increase the tally without replacing the proposal.
    #[test]
    fn update_subusers_changes_only_the_count() {
        let mut proposed = ProposedBlock::new();
        let proposal = proposal();
        proposed.add_proposal(&proposal, 4);
        proposed.update_winner(proposal);

        proposed.update_subusers(5);

        assert_eq!(proposed.proposer_count, 9);
        assert!(proposed.winner_proposal().is_some());
    }

    // The initial proposal candidate should outrank the empty proposed-block state.
    #[test]
    fn candidate_outranks_empty_proposal_state() {
        let proposed = ProposedBlock::new();
        let candidate = proposal();

        assert_eq!(
            proposed.cmp_block_gdc(candidate.voter()),
            std::cmp::Ordering::Greater
        );
    }

    // A block identical to the current proposal should compare as equal.
    #[test]
    fn identical_candidate_compares_equal() {
        let proposal = proposal();
        let mut proposed = ProposedBlock::new();
        proposed.add_proposal(&proposal, 1);
        proposed.update_winner(proposal.clone());

        assert_eq!(
            proposed.cmp_block_gdc(proposal.voter()),
            std::cmp::Ordering::Equal
        );
    }
}
