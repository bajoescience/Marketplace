use std::{
    collections::{HashMap, hash_map::Entry},
    format,
};

use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::{
    functions::{self},
    objects::{AgentResult, CONTRACT_WHITEROOM_SIZE, ID, IdHash, WU, WorkSize},
};
use marketplace_wallet::{Key, Lock, crypto::Crypto};

use crate::{
    Verify, par_exec::{Bill, Bills, ResultPtr, Tx, TxIdentifier, TxOpt, TxOptRef, Whiteroom, WorkPtr}, sync_final::BlockHeader,
};

/// Maximum whiteroom Size
const WHITEROOM_MAX: usize = functions::max_wr_size_from_expected(CONTRACT_WHITEROOM_SIZE);

/// ## Job Contract
///
/// A `Job Contract` is a type of contract that holds
/// all the information concerning a job
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct JobContract {
    work: WorkPtr,
    output: Whiteroom<ResultPtr, WHITEROOM_MAX>,
    

    // Authenticate JobContract
    // by locking workptr and
    // Stores <Lock.id(), Key>
    auth: HashMap<ID, Key>,
}

impl JobContract {
    // New jobcontract
    pub fn new(work: WorkPtr) -> Self {
        Self {
            work,
            output: Whiteroom::new(),
            auth: HashMap::new(),
        }
    }

    /// New jobcontract with auth
    pub fn new_with_auth(work: WorkPtr, auth: HashMap<ID, Key>) -> Self {
        Self {
            work,
            output: Whiteroom::new(),
            auth,
        }
    }
}

// Getter methods
impl JobContract {
    // id
    pub fn id(&self) -> ID {
        self.work.id()
    }

    // Get whiteroom length
    pub fn wr_len(&self) -> usize {
        self.output.len()
    }

    // Get the blockheader ID worked into the JobContract
    pub fn blk_hdr(&self) -> &BlockHeader {
        &self.work().blk_hdr()
    }

    // Get workptr
    pub fn work(&self) -> &WorkPtr {
        &self.work
    }

    // Get whiteroom
    pub fn output(&self) -> &Whiteroom<ResultPtr, WHITEROOM_MAX> {
        &self.output
    }

    /// Check if a job can reach consensus
    pub fn can_consensus(&self) -> bool {
        self.output().can_consensus()
    }

    /// Check if job has reached consensus
    pub fn is_consensus(&self) -> bool {
        self.output().is_consensus()
    }

    // Check if block header is correct
    pub fn is_same_blk_hdr(&self, blk_hdr: &BlockHeader) -> bool {
        if self.work().blk_hdr() == blk_hdr {
            return true;
        }

        false
    }

    // Create transactions for results in Contract
    pub fn get_tx(&self) -> Tx {
        Tx::from_contract(0, self)
    }

    pub fn bill(&self) -> Bill {
        Bill::new(vec![self.get_tx()], TxIdentifier::COIN)
    }

    /// Jobcontract bills
    pub fn bills(&self) -> Bills {
        let mut  bills = Bills::new();
        bills.add_bill(TxIdentifier::COIN, self.bill());
        bills
    }

    // Get first result pointer
    pub fn first_result(&self) -> Option<&ResultPtr> {
        self.output.members().next()
    }

    /// Get amount spent by winning whiteroom members
    ///
    /// there may be no winning whiteroom result, in that case
    /// method will return Error.
    pub fn spent(&self) -> Option<WorkSize> {
        // Ensure jobcontract is in consensus
        self.output()
            .winners()
            .next()
            .map(|resultptr| resultptr.result().spent())
    }

    // Get auth
    pub fn auth(&self) -> &HashMap<ID, Key> {
        &self.auth
    }

    /// Unlock utxo given to it using auth
    pub fn unlock_utxo(&self, utxo: &TxOpt) -> AgentResult<()> {
        let lock = utxo.lock();

        let Some(key) = self.auth.get(&lock.id()) else {
            return Err(format!(
                "Error: Tx Output {} not found.",
                functions::from_bytes(&utxo.id())
            ));
        };

        lock.unlock(key, &self.id())
    }

    pub fn vdf_diff(&self) -> u64 {
        functions::vdf_difficulty(
            self.work().work_size().into(), 
            self.blk_hdr().vrf_t()
        )
    }

    // Contract utxos
    pub fn utxos(&self) -> Vec<TxOpt> {
        self
            .get_tx()
            .opts()
            .into_iter()
            .map(|opt| *opt)
            .collect()
    }

    // Get tx fees
    pub fn tx_fees(&self) -> Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)> {
        let mut fees = Vec::new();

        let tx = self.get_tx();

        for (i, opt) in tx.opts().iter().enumerate() {
            if let Lock::FEES = opt.lock() {
                let ipt = TxOptRef::new(tx.id(), i);
                fees.push((ipt, opt.clone()));
            }
        }

        vec![(tx.tid(), fees)]
    }
}

// Setter methods
impl JobContract {
    /// Validate all results in whiteroom at once
    pub fn validate_all(&self) -> AgentResult<()> {
        for result in self.output.members() {
            // Prove ownership of result using key
            // in auth map
            let witness = result.witness();

            let Some(key) = self.auth.get(&witness.id()) else {
                return Err(format!(
                    "Error: Result Pointer witness {} could not be unlocked",
                    functions::from_bytes(&witness.id())
                ));
            };

            witness.unlock(key, &result.id())?;

            // Validate result
            self.validate_result(result)?;
        }

        Ok(())
    }

    /// Newly printed gdc
    /// for every Whiteroom member, new gdc is printed
    /// But because the initial job price only covers one whiteroom memeber
    /// the final amount of gdc created is:
    /// (Sum of Whiteroom pay) - Job pay
    pub fn new_gdc(&self) -> WU {
        // Sum
        let wr_pay_sum: WU = self
            .output
            .winners()
            .map(|resptr| resptr.result().spent().into())
            .sum();

        if wr_pay_sum < self.work.work_size().into() {
            WU::default()
        } else {
            wr_pay_sum - self.work.work_size().into()
        }
    }

    /// Before attempting to validate a result
    /// The appropiate BlockHeader input to the WorkPtr
    ///  instance referenced by Self must be known
    /// To verify the result accordingly
    // Validate each result
    pub fn validate_result(&self, result: &ResultPtr) -> AgentResult<()> {
        let workptr = self.work();

        // Verify that result references workptr
        if result.work_id() != workptr.id() {
            return Err(format!("Error: Invalid WorkPtr Reference"));
        }

        // Ensure work work size is more than output work size
        if result.result().spent().into() > self.work.work_size().into() {
            return Err(format!("Error: Result must not spend more than work pay."));
        }

        // Verify result WRProof
        let seed = functions::wr_seed(
            &workptr.id(), result.wr_proof().pk_bytes());

        // Get difficulty using VRF_T and total work size
        // according to the Whitepaper (Page 4)

        // VDF diff depending on the job size
        let diff = self.vdf_diff();

        let vrf_result = Crypto::wr_prove(result.wr_proof(), &seed, diff)?;

        if vrf_result > self.blk_hdr().vrf_t() {
            return Err(format!("Error: Invalid Whiteroom Member"));
        }

        // Verify result
        result.verify()
    }

    // Add result to JobContract
    pub fn add_result(&mut self, result: ResultPtr) -> AgentResult<usize> {
        // Validate result with reference to JobContract
        self.validate_result(&result)?;

        // Attempt to add to whiteroom
        self.output.add_member(result)
    }

    // force parameter will overide any previous associated keys
    pub fn add_auth(&mut self, lock: Lock, key: Key) {
        match self.auth.entry(lock.id()) {
            Entry::Vacant(entry) => {
                entry.insert(key);
            }
            Entry::Occupied(_) => {}
        }
    }
}

impl Verify for JobContract {
    fn verify(&self) -> AgentResult<()> {
        // inputs
        // Ensure that

        // OUTPUTS
        // Ensure that whiteroom has reached consensus
        if !self.is_consensus() {
            return Err(format!(
                "Error: Attempting to finalize invalid Whiteroom Consensus"
            ));
        }

        // Validate all result pointers in contract
        self.validate_all()
    }
}

#[cfg(test)]
pub mod tests {
    use std::{assert_eq, thread, vec};

    use marketplace_helpers::{
        functions::{dum_bytes, wr_seed},
        objects::{IdHash, WU, WorkSize},
    };
    use marketplace_wallet::{Owner, crypto::Crypto};

    use crate::{
        par_exec::{ExecuteTime, ResultInfo, TxOptRef, work::WorkPtrIpts}, sync_final::{Block, BlockBody, BlockHeader},
    };

    use super::*;

    // Work price
    // returns (Total amount, Work amount)
    fn work_pay() -> (WorkSize, WorkSize) {
        (
            WorkSize::build(WU::try_from(50000).unwrap()).unwrap(),
            WorkSize::build(WU::try_from(10000).unwrap()).unwrap(),
        )
    }

    // BlockHeader
    fn blk_hdr() -> BlockHeader {
        *Block::genesis().header()
    }

    // WorkPtr
    pub fn workptr(owner: &Owner, blk_hdr: BlockHeader) -> WorkPtr {
        let ipts =  WorkPtrIpts {
            utxos: vec![TxOptRef::new([255u8; 32], 0)],
            size: work_pay().1
        };

        WorkPtr::new(
            crate::par_exec::WorkIpt { 
                ipt: dum_bytes().to_vec(), 
                stall: dum_bytes(), 
                gas: work_pay().1,
            },
            ipts,
            owner.as_wr_lock(),
            blk_hdr,
            ExecuteTime::NOW,
        )
    }

    // ResultPtr
    pub fn resultptr(work_id: ID, wr_owner: &Owner, vdf_diff: u64) -> ResultPtr {
        // Get whiteroom proof
        let wr_proof = Crypto::new(&wr_owner)
            .attempt_wr(&wr_seed(&work_id, &wr_owner.pk()), vdf_diff)
            .unwrap();

        let result = ResultInfo::new(Ok(dum_bytes().to_vec()), work_pay().1);

        ResultPtr::new(
            work_id,
            result,
            wr_proof,
            wr_owner.as_wr_lock(),
        )
    }

    // Add a result to contract
    #[test]
    fn add_to_contract() -> AgentResult<()> {
        let ipt_owner = Owner::new_sig();
        let wr_owner = Owner::new_sig();

        // Block header
        let blk_hdr = blk_hdr();

        // work
        let workptr = workptr(&ipt_owner, blk_hdr.clone());
        let vdf_diff = functions::vdf_difficulty(workptr.work_size().into(), blk_hdr.vrf_t());

        let mut ctr = JobContract::new(workptr);

        // Sign workptr and add to ctr
        let key = ipt_owner.sign(&ctr.work().id());
        ctr.add_auth(ipt_owner.as_wr_lock(), key);

        // Result
        let result_ptr = resultptr(ctr.work().id(), &wr_owner, vdf_diff);

        // Sign result and add to job contract
        let key = wr_owner.sign(&result_ptr.id());
        ctr.add_auth(wr_owner.as_wr_lock(), key);

        let len = ctr.add_result(result_ptr)?;
        assert_eq!(len, 1);

        // Verify contract but this should fail because
        // Whiteroom is invalid
        assert!(ctr.verify().is_err());

        Ok(())
    }

    // Verify contract
    #[test]
    fn add_to_contracts() -> AgentResult<()> {
        let ipt_owner = Owner::new_sig();

        // Block header
        let blk_hdr = blk_hdr();

        // work
        let workptr = workptr(&ipt_owner, blk_hdr);
        let vdf_diff = functions::vdf_difficulty(workptr.work_size().into(), blk_hdr.vrf_t());

        let mut ctr = JobContract::new(workptr);

        // ResultPtr Initializers
        let work_id = ctr.work().id();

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

            ctr.add_result(result_ptr)?;
            ctr.add_auth(lock, key);
        }

        // Total amount should be whiteroom max size
        assert_eq!(ctr.output.len(), CONTRACT_WHITEROOM_SIZE);

        // Total gdc added to the system through block
        assert_eq!(
            ctr.new_gdc(),
            WU::try_from((CONTRACT_WHITEROOM_SIZE as u128 - 1) * 10000).unwrap()
        );

        // Contract should be validated and verified
        ctr.validate_all()?;
        ctr.verify()
    }

    // A new job contract should expose its work and an empty result set.
    #[test]
    fn new_job_contract_exposes_work_and_empty_output() {
        let owner = Owner::new_sig();
        let block_header = blk_hdr();
        let work_ptr = workptr(&owner, block_header);
        let contract = JobContract::new(work_ptr.clone());

        assert_eq!(contract.id(), work_ptr.id());
        assert_eq!(contract.wr_len(), 0);
        assert_eq!(contract.work().id(), work_ptr.id());
        assert_eq!(contract.blk_hdr().id(), block_header.id());
        assert!(contract.output().members().next().is_none());
        assert!(contract.first_result().is_none());
    }

    // A job with no winning results should not mint GDC or underflow during calculation.
    #[test]
    fn new_gdc_is_zero_when_job_has_no_winners() {
        let owner = Owner::new_sig();
        let work_ptr = workptr(&owner, blk_hdr());
        let contract = JobContract::new(work_ptr);

        assert_eq!(contract.new_gdc(), WU::default());
    }

    // Job block-header matching should accept the referenced header only.
    #[test]
    fn job_contract_matches_only_its_work_block_header() {
        let owner = Owner::new_sig();
        let block_header = blk_hdr();
        let contract = JobContract::new(workptr(&owner, block_header));
        let other_header = BlockHeader::new(&block_header, &BlockBody::genesis());

        assert!(contract.is_same_blk_hdr(&block_header));
        assert!(!contract.is_same_blk_hdr(&other_header));
    }

    // Adding a valid result should update the result count and first-result accessor.
    #[test]
    fn adding_result_updates_job_contract() -> AgentResult<()> {
        let work_owner = Owner::new_sig();
        let result_owner = Owner::new_sig();
        let block_header = blk_hdr();
        let workptr = workptr(&work_owner, block_header);
        let vdf_diff = functions::vdf_difficulty(workptr.work_size().into(), block_header.vrf_t());
        let mut contract = JobContract::new(workptr);

        let result = resultptr(contract.id(), &result_owner, vdf_diff);

        let key = result_owner.sign(&result.id());
        contract.add_auth(result_owner.as_wr_lock(), key);

        let result_id = result.id();

        assert_eq!(contract.add_result(result)?, 1);
        assert_eq!(contract.wr_len(), 1);
        assert_eq!(contract.first_result().unwrap().id(), result_id);
        assert_eq!(contract.new_gdc(), WU::default());
        Ok(())
    }

    // Results for another work pointer must be rejected by the job contract.
    #[test]
    fn job_contract_rejects_wrong_work_pointer_reference() {
        let work_owner = Owner::new_sig();
        let result_owner = Owner::new_sig();
        let block_header = blk_hdr();
        let workptr = workptr(&work_owner, block_header);
        let vdf_diff = functions::vdf_difficulty(workptr.work_size().into(), block_header.vrf_t());
        let mut contract = JobContract::new(workptr);
        let result = resultptr([99u8; 32], &result_owner, vdf_diff);

        let key = result_owner.sign(&result.id());
        contract.add_auth(result_owner.as_wr_lock(), key);

        let err = contract.add_result(result).unwrap_err();
        assert_eq!(err, "Error: Invalid WorkPtr Reference");
    }
}
