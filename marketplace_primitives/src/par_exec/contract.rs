pub mod job;
pub mod tx;
pub mod voter;

pub use self::job::JobContract;
pub use self::tx::TxContract;
pub use self::voter::VoterContract;

use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::objects::IdHash;
use marketplace_wallet::Owner;

use crate::{
    Verify, helpers::objects::{AgentResult, ID, WU}, par_exec::{Bills, TxIdentifier, TxOpt, TxOptRef},
};

// Contract type for a job
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub enum Contract {
    JOB(JobContract),
    TX(TxContract),
    VOTER(VoterContract)
}

impl Contract {
    // Genesis Contract
    pub fn genesis() -> Self {
        Self::TX(TxContract::genesis())
    }

    pub fn test_genesis(owner: &Owner) -> Self {
        Self::TX(TxContract::test_genesis(owner))
    }

    // Calculate total new coins in a tx
    pub fn new_coins(&self) -> WU {
        if let Self::JOB(jobctr) = self {
            jobctr.new_gdc()
        } else {
            WU::default()
        }
    }

    // Get transaction fees
    pub fn tx_fees(&self) -> Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)> {
        match self {
            Self::JOB(jobctr) => jobctr.tx_fees(),
            Self::TX(txctr) => txctr.get_tx_fees(),
            _ => Vec::new(),
        }
    }
}

// Getter methods
impl Contract {
    pub fn id(&self) -> ID {
        match self {
            Self::JOB(jobctr) => jobctr.id(),
            Self::TX(txctr) => txctr.id(),
            Self::VOTER(voter_ctr) => voter_ctr.id(),
        }
    }

    /// Get the contract bills
    pub fn bills(&self) -> Option<Bills> {
        match self {
            Self::JOB(jobctr) => Some(jobctr.bills()),
            Self::TX(txctr) => Some(txctr.bills().clone()),
            Self::VOTER(_) => None,
        }
    }

    // Get gdc opts from contract
    pub fn gdc_opts(&self) -> Option<Vec<(TxOptRef, TxOpt)>> {
        let bills = self.bills()?;

         let Some(bill) = bills.inner().get(&TxIdentifier::COIN.id()) else {
            return None;
        };

        Some(bill.opts())
    }
}

impl PartialEq for Contract {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for Contract {}

impl Verify for Contract {
    fn verify(&self) -> AgentResult<()> {
        match self {
            Self::JOB(jobctr) => jobctr.verify(),
            Self::TX(txctr) => txctr.verify(),
            Self::VOTER(voter_ctr) => voter_ctr.verify(),
        }
    }
}

// Tests here
#[cfg(test)]
pub mod tests {
    use std::thread;

    use marketplace_helpers::functions;

    use crate::{
        Verify, helpers::objects::{AgentResult, CONTRACT_WHITEROOM_SIZE, IdHash, WU}, par_exec::{
            Bill, Bills, Tx, TxIdentifier, TxOpt, TxOptRef, contract::job::tests::{resultptr, workptr},
        }, sync_final::Block, wallet::Owner,
    };

    use super::{Contract, JobContract, TxContract};

    // Test Job contract
    pub fn jobctr() -> AgentResult<JobContract> {
        let ipt_owner = Owner::new_sig();

        // Block header
        let blk_hdr = *Block::genesis().header();

        // Input
        let workptr = workptr(&ipt_owner, blk_hdr);
        let vdf_diff = functions::vdf_difficulty(workptr.work_size().into(), blk_hdr.vrf_t());
        let mut jobctr = JobContract::new(workptr);

        // ResultPtr Initializers
        let work_id = jobctr.work().id();

        let mut handles = Vec::new();

        // Assemble Whiteroom max results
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

    // Verify Job contract
    #[test]
    fn verify_jobctr() -> AgentResult<()> {
        let ctr = Contract::JOB(jobctr()?);

        ctr.verify()
    }

    // Verify job contract id
    #[test]
    fn verify_jobctr_id() -> AgentResult<()> {
        let jobctr = jobctr()?;
        let id = jobctr.id();

        let ctr = Contract::JOB(jobctr);

        assert_eq!(ctr.id(), id);
        Ok(())
    }

    // Test Tx contracts
    pub fn txctr() -> AgentResult<TxContract> {
        let owner = Owner::new_sig();
        let tid = TxIdentifier::COIN;

        let ipts = vec![TxOptRef::new([255; 32], 0)];

        let opts = Some(vec![TxOpt::new(
            owner.as_lock(),
            WU::try_from(20000).unwrap(),
        )]);

        let tx = Tx::new(0, tid, Some(ipts), opts);

        let bill = Bill::new(vec![tx], tid);

        let mut bills = Bills::new();
        bills.add_bill(tid, bill);

        let key = owner.sign(&bills.id());

        let mut txctr = TxContract::new_from_bills(bills);

        txctr.add_auth(owner.as_lock(), key);

        Ok(txctr)
    }

    // Verify Tx contract
    #[test]
    fn verify_txctr() -> AgentResult<()> {
        let ctr = Contract::TX(txctr()?);
        ctr.verify()
    }

    // Contract identifiers should delegate to the wrapped contract type.
    #[test]
    fn contract_identifier_delegates_to_inner_contract() -> AgentResult<()> {
        let tx_contract = txctr()?;
        let expected_id = tx_contract.id();
        let contract = Contract::TX(tx_contract);

        assert_eq!(contract.id(), expected_id);
        Ok(())
    }

    // Transaction contracts do not create newly issued goldcoin.
    #[test]
    fn transaction_contract_has_no_new_coins() -> AgentResult<()> {
        let contract = Contract::TX(txctr()?);

        assert_eq!(contract.new_coins(), WU::default());
        Ok(())
    }
}
