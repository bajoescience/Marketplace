pub mod proposer;
pub mod validator;

use marketplace_helpers::objects::{AgentResult, ID};
use marketplace_wallet::Lock;

use crate::sync_final::BlockHeader;

pub use self::proposer::{Proposal, Proposer};
pub use self::validator::{Validated, Validator};

pub trait Voter {
    fn owner(&self) -> Lock;

    fn seed(&self) -> ID;

    fn get_vrf_opt(&self) -> AgentResult<ID>;

    // Get block header referenced
    fn header(&self) -> BlockHeader;
}

#[cfg(test)]
mod tests {
    use marketplace_wallet::Owner;

    use crate::sync_final::{Block, Proposal, voter::Voter};

    // The Voter trait should expose the proposer identity and VRF result.
    #[test]
    fn proposer_implements_voter_accessors() {
        let owner = Owner::new_sig();
        let proposal = Proposal::new(&owner, Block::genesis());

        // The proposer voter identity is represented by the owner's voter lock.
        assert_eq!(proposal.voter().owner(), owner.as_voter_lock());
        assert!(proposal.voter().get_vrf_opt().is_ok());
    }
}
