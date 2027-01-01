use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::{
    functions,
    objects::{AgentResult, ID, IdHash},
};
use marketplace_wallet::{
    Key, Lock, Owner,
    voting::{self, Role, VotingProof},
};

use crate::{
    Verify, par_exec::WRVote, sync_final::{Proposal, voter::Voter},
};

/// Identity of a block validator, and their proof of participation
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Validator {
    proof: VotingProof,

    round: usize,

    // Validated blockheader
    proposal: Option<Proposal>,
}

impl Validator {
    /// Build a new validator using a block id
    fn new(
        owner: &Owner, 
        proposal: Option<Proposal>, 
        seed: &[u8], 
        validator_round: usize,
    ) -> Self {
        let role = Role::Validator(validator_round);

        let votingproof = voting::vrf(owner, role, seed);

        Self {
            proof: votingproof,
            proposal,
            round: validator_round
        }
    }

    /// Verify a proposer identity and return it's VRF output
    /// which can be used to calculate subusers.
    pub fn verify(&self, seed: &[u8], role: Role) -> AgentResult<ID> {
        voting::prove_vrf(&self.proof, seed, role)
    }
}

// Getter methods
impl Validator {
    /// Fetch public key
    pub fn pk(&self) -> &[u8] {
        self.proof.pk()
    }

    // Get proposal
    pub fn proposal(&self) -> Option<&Proposal> {
        self.proposal.as_ref()
    }
}

impl Voter for Validator {
    /// Get lock object representing proposer
    fn owner(&self) -> Lock {
        Lock::VOTER(functions::hash(self.pk()))
    }

    fn role(&self) -> Role {
        Role::Validator(self.round)
    }

    fn get_vrf_opt(&self, seed: &[u8]) -> AgentResult<ID> {
        self.verify(seed, self.role())
    }
}

/// The `Validated` is the structure sent to the network to validate a
/// proposed `BlockHeader`.
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Validated {
    // Validator
    voter: Validator,

    // Authenticate Validated
    auth: Key,
}

impl Validated {
    /// Create a new Validated using the block id and validator
    pub fn new(
        owner: &Owner, 
        proposal: Option<Proposal>, 
        seed: &[u8],
        validator_round: usize,
    ) -> Self {
        let validator = Validator::new(owner, proposal, seed, validator_round);

        let key = owner.sign(&validator.id());

        Self {
            voter: validator,
            auth: key,
        }
    }
}

// Getter methods
impl Validated {
    pub fn voter(&self) -> &Validator {
        &self.voter
    }

    pub fn round(&self) -> usize {
        self.voter().round
    }
}

// This method does not verify the subusers,
// it only validates the structure of the validated
impl Verify for Validated {
    fn verify(&self) -> AgentResult<()> {
        let owner = self.voter.owner();

        owner.unlock(&self.auth, &self.voter().id())
    }
}

// Validated form to be stored in WhiteRoom
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct ValidatedWR {
    pub validated: Validated,

    // Store subuser count
    // to be used as a vote count in
    // whiteroom
    pub subusers: u64
}

impl PartialEq for ValidatedWR {
    fn eq(&self, other: &Self) -> bool {
        self.validated.voter().id() == other.validated.voter().id()
    }
}

impl WRVote for ValidatedWR {
    fn as_vote(&self) -> ID {
        match &self.validated.voter().proposal {
            Some(proposal) => proposal.header().id(),

            // If no proposal, validators agree on this
            // This value is also used in blockinfo
            None => [0u8; 32]
        }
    }

    fn votes(&self) -> usize {
        self.subusers as usize
    }
}

#[cfg(test)]
mod tests {
    use marketplace_helpers::objects::IdHash;

    use super::*;
    use crate::sync_final::Block;

    // A proposal-less validator must vote for the empty-block sentinel and verify correctly.
    #[test]
    fn proposalless_validator_verifies_and_uses_empty_block_vote() {
        let owner = Owner::new_sig();
        let seed = Block::genesis().header().prev();
        let validated = Validated::new(&owner, None, &seed, 4);
        let wrapped = ValidatedWR {
            validated: validated.clone(),
            subusers: 7,
        };

        assert!(validated.verify().is_ok());
        assert_eq!(validated.round(), 4);
        assert!(matches!(validated.voter().role(), Role::Validator(4)));
        assert_eq!(wrapped.as_vote(), [0; 32]);
        assert_eq!(wrapped.votes(), 7);
    }

    // A validator carrying a proposal must vote for that proposal header.
    #[test]
    fn validator_with_proposal_uses_proposal_header_vote() {
        let owner = Owner::new_sig();
        let header = *Block::genesis().header();
        let seed = header.prev();
        let proposal = Proposal::new(&owner, header, &seed);
        let validated = Validated::new(&owner, Some(proposal.clone()), &seed, 2);
        let wrapped = ValidatedWR {
            validated,
            subusers: 3,
        };

        assert_eq!(wrapped.validated.verify().unwrap(), ());
        assert_eq!(wrapped.as_vote(), proposal.header().id());
        assert_eq!(wrapped.validated.voter().proposal().unwrap().id(), proposal.id());
    }

    // Validator verification must fail when the proof seed is changed.
    #[test]
    fn validator_rejects_wrong_seed() {
        let owner = Owner::new_sig();
        let seed = [5; 32];
        let validated = Validated::new(&owner, None, &seed, 0);

        assert!(validated.voter().get_vrf_opt(&[6; 32]).is_err());
    }
}
