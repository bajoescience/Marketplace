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
    Verify,
    par_exec::WRVote,
    sync_final::{BlockHeader, Proposer, voter::Voter},
};

// This is a validator role
const ROLE: Role = Role::Validator;

/// Identity of a block validator, and their proof of participation
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Validator {
    proof: VotingProof,

    // Validated blockheader
    header: BlockHeader,
}

impl Validator {
    /// Build a new validator using a block id
    fn new(owner: &Owner, header: BlockHeader) -> Self {
        let votingproof = voting::vrf(owner, ROLE, &header.id());

        Self {
            proof: votingproof,
            header: header,
        }
    }

    // Validator when there are no proposals
    fn from_proposer(owner: &Owner, proposer: &Proposer) -> Self {
        Self::new(owner, *proposer.block().header())
    }

    /// Verify a proposer identity and return it's VRF output
    /// which can be used to calculate subusers.
    pub fn verify(&self, seed: &[u8]) -> AgentResult<ID> {
        voting::prove_vrf(&self.proof, seed, ROLE)
    }
}

// Getter methods
impl Validator {
    /// Fetch public key
    pub fn pk(&self) -> &[u8] {
        self.proof.pk()
    }
}

impl Voter for Validator {
    /// Get lock object representing proposer
    fn owner(&self) -> Lock {
        Lock::VOTER(functions::hash(self.pk()))
    }

    fn seed(&self) -> ID {
        self.header.id()
    }

    fn get_vrf_opt(&self) -> AgentResult<ID> {
        let seed = self.seed();

        self.verify(&seed)
    }

    fn header(&self) -> BlockHeader {
        self.header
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
    pub fn new(owner: &Owner, header: BlockHeader) -> Self {
        let validator = Validator::new(owner, header);

        let key = owner.sign(&validator.id());
        Self {
            voter: validator,
            auth: key,
        }
    }

    pub fn from_proposal(owner: &Owner, proposer: &Proposer) -> Self {
        let validator = Validator::from_proposer(owner, proposer);

        let key = owner.sign(&validator.id());

        Self { voter: validator, auth: key }
    }
}

// Getter methods
impl Validated {
    pub fn voter(&self) -> &Validator {
        &self.voter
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
        self.validated.voter.seed()
    }

    fn votes(&self) -> usize {
        self.subusers as usize
    }
}

#[cfg(test)]
mod tests {

    use marketplace_helpers::{objects::IdHash};
    use marketplace_wallet::Owner;

    use crate::{
       sync_final::{Block, Validator, voter::Voter},
    };

    // A validator's VRF proof should be verified against the block header ID used to create it.
    #[test]
    fn validator_uses_header_id_as_vrf_seed() {
        let owner = Owner::new_sig();
        let block = Block::empty(Block::genesis().header());
        let header = *block.header();
        let validator = Validator::new(&owner, header);

        assert_eq!(validator.seed(), header.id());
        assert!(validator.get_vrf_opt().is_ok());
    }
}
