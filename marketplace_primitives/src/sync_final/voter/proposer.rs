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
    Verify, sync_final::{Block, BlockHeader, voter::Voter},
};

// This is a validator role
const ROLE: Role = Role::Proposer;

/// This structure is used to prove a node's status as proposer.
/// it is added to the `BlockHeader`
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Proposer {
    // Prove right to vote
    proof: VotingProof,

    // Header of block
    header: BlockHeader,
}

impl Proposer {
    /// Build a new proposal using the previous block id
    /// 
    /// the seed id the latest header id in blockchain
    fn new(owner: &Owner, header: BlockHeader, seed: &[u8]) -> Self {
        let votingproof = voting::vrf(owner, ROLE, &seed);

        Self {
            proof: votingproof,
            header,
        }
    }

    /// Verify a proposer identity and return it's VRF output
    /// which can be used to calculate subusers.
    pub fn verify(&self, seed: &[u8]) -> AgentResult<ID> {
        voting::prove_vrf(&self.proof, seed, ROLE)
    }
}

// Getter methods
impl Proposer {
    /// Fetch public key
    pub fn pk(&self) -> &[u8] {
        self.proof.pk()
    }

    pub fn header(&self) -> BlockHeader {
        self.header
    }
}

impl Voter for Proposer {
    /// Get lock object representing proposer
    fn owner(&self) -> Lock {
        Lock::VOTER(functions::hash(self.pk()))
    }

    fn role(&self) -> Role {
        Role::Proposer
    }

    fn get_vrf_opt(&self, seed: &[u8]) -> AgentResult<ID> {
        self.verify(seed)
    }    
}

// Verify proposer used block id as seed, and that the proposer is valid
// impl Verify for Proposer {
//     fn verify(&self) -> AgentResult<()> {
//         let seed = self.seed();

//         self.verify(&seed)?;
//         Ok(())
//     }
// }

#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Proposal {
    voter: Proposer,

    // Authenticate proposer
    auth: Key,
}

impl Proposal {
    pub fn new(owner: &Owner, header: BlockHeader, seed: &[u8]) -> Self {
        let proposer = Proposer::new(owner, header, seed);

        let auth = owner.sign(&proposer.id());


        Self {
            voter: proposer,
            auth
        }
    }
}

// Getter methods
impl Proposal {
    pub fn voter(&self) -> &Proposer {
        &self.voter
    }

    pub fn id(&self) -> ID {
        self.voter().id()
    }

    pub fn header(&self) -> BlockHeader {
        self.voter().header()
    }
}

// Verify proposal was signed by proposer owner
impl Verify for Proposal {
    fn verify(&self) -> AgentResult<()> {
        let owner = self.voter().owner();

        // Get key and unlock
        owner.unlock(&self.auth, &self.voter().id())
    }
}

#[cfg(test)]
mod tests {
}
