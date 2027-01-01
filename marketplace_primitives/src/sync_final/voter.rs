pub mod proposer;
pub mod validator;

use marketplace_helpers::objects::{AgentResult, ID};
use marketplace_wallet::Lock;
use marketplace_wallet::voting::Role;

pub use self::proposer::{Proposal, Proposer};
pub use self::validator::{Validated, Validator};

pub trait Voter {
    fn owner(&self) -> Lock;

    fn get_vrf_opt(&self, seed: &[u8]) -> AgentResult<ID>;

    // Describes how many rounds of voter has passed
    fn role(&self) -> Role;
}

#[cfg(test)]
mod tests {
    use marketplace_helpers::objects::IdHash;
    use marketplace_wallet::{Owner, voting::Role};

    use super::*;
    use crate::sync_final::{Block, Proposal};

    // The voter trait must expose proposal identity and proposer role consistently.
    #[test]
    fn proposer_implements_voter_identity_and_role() {
        let owner = Owner::new_sig();
        let header = *Block::genesis().header();
        let seed = header.prev();
        let proposal = Proposal::new(&owner, header, &seed);
        let proposer = proposal.voter();

        assert!(matches!(proposer.role(), Role::Proposer));
        assert!(proposer.get_vrf_opt(&seed).is_ok());
        assert!(proposer.get_vrf_opt(&[99; 32]).is_err());
        assert_eq!(proposer.header().id(), header.id());
        assert_eq!(proposal.id(), proposer.id());
    }
}
