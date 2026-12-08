use std::format;

use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::{functions, objects::{AgentResult, ID, IdHash}};
use marketplace_wallet::{Key, Lock, Owner};

use crate::{Verify, par_exec::{TxOpt, TxOptRef}};

/// Voter Action for UTXO
/// When a voter utxo is unpinned, 
/// it cannot be used to vote again
/// and it cannot be pinned again.
/// 
/// But it can be spent
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Voter {
    // ipt to fetch utxo
    pub ipt: TxOptRef,
}

#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct VoterContract {
    voter: Voter,

    // key to unlock utxo lock
    auth: (Lock, Key)
}

impl VoterContract {
    pub fn new(voter: Voter, owner: &Owner) -> Self {
        let auth = (owner.as_voter_lock(), owner.sign(&voter.id()));

        Self {
            voter, auth
        }
    }

    pub fn voter(&self) -> &Voter {
        &self.voter
    }

    pub fn id(&self) -> ID {
        self.voter.id()
    }

    // Unlock the utxo referneced
    pub fn unlock_utxo(&self, utxo: &TxOpt) -> AgentResult<()> {
        // Check if lock is correct
        if utxo.lock() != self.auth.0 {
            return Err(format!(
                "Err: User does not own utxo {}",
                functions::from_bytes(&utxo.id())
            ))
        }

        self.verify()
    }
}

impl Verify for VoterContract {
    fn verify(&self) -> AgentResult<()> {
        let (lock, key) = &self.auth;

        lock.unlock(key, &self.id())
    }
}