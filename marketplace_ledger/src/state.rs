//! # State
//!
//! A module that handles
//! storing, and updating
//! UTXO state

use std::{cell::{Ref, RefCell, RefMut}, collections::{HashMap, hash_map::Entry::{self}}, format};

use marketplace_helpers::{
    functions,
    objects::{AgentResult, ID, IdHash, WU},
};
use marketplace_primitives::par_exec::{Bill, Bills, Contract, JobContract, Tx, TxContract, TxIdentifier, TxOpt, TxOptRef, contract::voter::Voter};
use marketplace_wallet::{Lock};

// Helper functin to revert utxo
// pub fn revert_utxo<B: Balances>(ref_opts: Vec<(TxOptRef, TxOpt)>, mut balances: RefMut<'_, B>) {
//     for (ipt, utxo) in ref_opts.into_iter().rev() {
//         balances.put(ipt, utxo);
//     }
// }

/// Balances trait defines a set of methods
/// that use a custom data structure to handle the adding
/// and removing of UTXOs to the Balance sheet for each Token type.
pub trait Balances: Clone {
    /// Create a new balance instance to be used
    /// for every new token to store it's UTXO state
    fn new() -> Self;

    /// Get a UTXO using a reference and the Token type
    /// which remove a UTXO and returns a UTXO Option.
    ///
    /// The token type is necessary because only utxo of a token type can
    /// exist in the same transaction, and it is up to the implemntor of the trait
    /// to ensure this is always the case.
    fn get(&mut self, utxo_ref: TxOptRef) -> Option<TxOpt>;

    /// Put a UTXO into the balance sheet
    /// given the UTXO reference
    fn put(&mut self, utxo_ref: TxOptRef, utxo: TxOpt);

    /// Get the balance of an owner in WU
    /// given the owner's lock form
    fn balance(&self, owner: Lock) -> WU;

    // Check if a utxo exists
    fn check(&self, utxo_ref: TxOptRef) -> bool;
}

/// Balances is a struct containing all
/// the public key hashes and the amount of the currency being held
#[derive(Clone)]
pub struct DefaultBalances {
    list: HashMap<ID, TxOpt>,
}

impl Balances for DefaultBalances {
    fn new() -> Self {
        Self {
            list: HashMap::new(),
        }
    }

    fn get(&mut self, utxo_ref: TxOptRef) -> Option<TxOpt> {
        self.list.remove(&utxo_ref.id())
    }

    fn check(&self, utxo_ref: TxOptRef) -> bool {
        self.list.get(&utxo_ref.id()).is_some()
    }

    fn put(&mut self, utxo_ref: TxOptRef, utxo: TxOpt) {
        self.list.insert(utxo_ref.id(), utxo);
    }

    // The owner's balances list could be stored seperately
    fn balance(&self, owner: Lock) -> WU {
        let mut balance = WU::default();

        // Iterate through list and find utxo's owned by
        // owner
        for (_, utxo) in self.list.iter() {
            if utxo.lock() == owner {
                balance = balance + utxo.amount();
            }
        }
        balance
    }
}

// Getter methods
impl DefaultBalances {
    pub fn len(&self) -> usize {
        self.list.len()
    }
}

/// Store state for the voters
/// If a voter is stored in this state,
/// it is considered pinned, and cannot
/// be used in transactions or jobs until it is unpinned
#[derive(Clone)]
pub struct VoterState<B: Balances> {
    list: B,
    total: WU,
}

impl<B: Balances> VoterState<B> {
    pub fn new() -> Self {
        Self { 
            list: B::new(), 
            total: WU::default() 
        }
    }

    /// Voter utxo list
    pub fn voters_utxo(&mut self) -> &mut B {
        &mut self.list
    }

    pub fn get(&mut self, ipt: TxOptRef) -> Option<TxOpt> {
        let stxo = self.list.get(ipt)?;

        // Update total 
        self.total = self.total - stxo.amount();

        Some(stxo)
    }

    pub fn put(&mut self, ipt: TxOptRef, opt: TxOpt) {
        self.total = self.total + opt.amount();

        self.list.put(ipt, opt);
    }

    // Update voter list with 
    // voter utxos
    pub fn update_voters(&mut self, tx: &Tx) {
        // Tx must be a transaction identifier
        let TxIdentifier::COIN = tx.tid() else {
            return;
        };

        // Voters only exist for gdc
        let balances = &mut self.list;

        // Check inputs of tx for any voter owners
        for ipt in tx.ipts() {
            // Get spent transaction outputs from
            // voters list if it exists
            // and update total voters gdc
            if let Some(stxo) = balances.get(*ipt) {
                self.total = self.total - stxo.amount();
            };
        }

        // Add outputs to balances
        // for voters only
        for (index, utxo) in tx.opts().iter().enumerate() {
            if let Lock::VOTER(_) = utxo.lock() {
                let utxo_ref = TxOptRef::new(tx.id(), index);

                // Add utxo to balance and update total voters gdc
                balances.put(utxo_ref, utxo.clone());
                self.total = self.total + utxo.amount();
            }
        }
    }

    pub fn total(&self) -> WU {
        self.total
    }

    // Voter balance that only exists for voters
    pub fn voter_balance(&self, owner: Lock) -> AgentResult<WU> {
        let Lock::VOTER(_) = owner else {
            return Err(format!(
                "Err Voter: owner {} is not a Voter",
                functions::from_bytes(&owner.id())
            ))
        };

        Ok(self.list.balance(owner))
    }

    // Check if voter exists in this state
    // which means it is pinned
    pub fn is_pinned(&self, utxo_ref: TxOptRef) -> bool {
        self.list.check(utxo_ref)
    }
}

/// Get token balance sheet and total amount of token available
    pub fn get_mut_token_balance_list<'a, B: Balances>(
        tokens: &'a mut RefMut<'_, HashMap<[u8; 32], (B, WU)>>, 
        tid: ID
    ) -> Option<&'a mut B> {
        tokens
            .get_mut(&tid)
            .map(|(balance_list, _)| balance_list)
    }

/// A state is the summary of all financial history in memory
///
/// The state keeps all Tokens on the first layer, and then keeps all
/// Token Balances in the second layer
#[derive(Clone)]
pub struct State<B: Balances> {
    coin: RefCell<B>,

    // Hashmap<token acc_id, (Balances, initial tokens)>
    tokens: RefCell<HashMap<ID, (B, WU)>>,

    // Voters list storing list of voters
    voters: RefCell<VoterState<B>>,
}

impl<B: Balances> State<B> {
    pub fn new() -> Self {
        Self {
            coin: RefCell::new(B::new()),
            tokens: RefCell::new(HashMap::new()),
            voters: RefCell::new(VoterState::new()), 
        }
    }

    /// Get goldcoin balance sheet
    pub fn get_mut_coin_balance_list(&self) -> RefMut<'_, B> {
        self.coin
            .borrow_mut()
    }

    /// Get voters coin balance list
    pub fn get_mut_voter_list(&self) -> RefMut<'_, VoterState<B>> {
        self.voters
            .borrow_mut()
    }

    /// Get voters coin balance list
    pub fn get_voter_list(&self) -> Ref<'_, VoterState<B>> {
        self.voters
            .borrow()
    }

    /// Get mut token balance list
    pub fn tokens(&self) -> RefMut<'_, HashMap<[u8; 32], (B, WU)>> {
        self.tokens
            .borrow_mut()
    }

    /// Get mut txidentifier balance list
    pub fn balance_list(&self, tid: TxIdentifier) -> Option<RefMut<'_, B>> {
        match tid {
            TxIdentifier::COIN => Some(self.get_mut_coin_balance_list()),
            TxIdentifier::TOKEN(_) => {
                RefMut::filter_map(self.tokens(), |m| {
                    m.get_mut(&tid.id()).map(|entry| &mut entry.0)
                }).ok()
            }
        }
    }

    /// Return Bill balance list
    /// 
    /// Note: If a bill contains a tx that instantiates a new account token,
    /// that tx must be the first tx in the bill
    pub fn bill_balance_list(&self, bill: &Bill) -> AgentResult<RefMut<'_, B>> {
        let tid = bill.get_tid();

        let balances = match &tid {
            TxIdentifier::COIN => self.get_mut_coin_balance_list(),
            TxIdentifier::TOKEN(token_id) => {
                if token_id.is_none() {
                    return Err("Error: Token ID must exist".to_string().into());
                }

                RefMut::filter_map(self.tokens(), |m| match m.entry(tid.id()) {
                    Entry::Occupied(entry) => Some(&mut entry.into_mut().0),
                    Entry::Vacant(entry) => {
                        let tx = bill.get_txs().first()?;
                        tx.is_new_acc()
                            .then(|| &mut entry.insert((B::new(), tx.opt_sum())).0)
                    }
                })
                .map_err(|_| "Error: Could not fetch token list".to_string())?
            }
        };

        Ok(balances)
    }
}


// Getter methods
impl<B: Balances> State<B> {
    /// Get gdc balance of an owner
    pub fn get_gdc_balance(&self, owner: Lock) -> WU {
        self.get_mut_coin_balance_list().balance(owner)
    }

    /// Get token balance of an owner
    /// using the token id
    ///
    /// Returns Err if token does not exist
    pub fn get_token_balance(&self, txid: ID, owner: Lock) -> AgentResult<WU> {
        let tokens = self.tokens();

        let Some(list) = tokens.get(&txid) else {
            return Err(format!("Error: Token does not exist"));
        };

        Ok(list.0.balance(owner))
    }
}

impl<B: Balances> State<B> {
    // Compare sum of output and inputs for tx
    pub fn compare(&self, tx: &Tx, ref_opts: &Vec<(TxOptRef, TxOpt)>) -> AgentResult<()> {
        let mut sum = WU::default();

        for ipt in tx.ipts() {
            for (ref_ipt, ref_opt) in ref_opts.iter() {
                if ipt == ref_ipt {
                    sum = sum + ref_opt.amount()
                }
            }
        }

        if sum != tx.opt_sum() {
            return Err(format!(
                "Err: Tx ipts and opts not equal"
            ));
        }

        Ok(())
    }

    // Calculate sum of output vs inputs
    pub fn compare_ipts_and_opts(&self, bill: &Bill, ref_opts: &Vec<(TxOptRef, TxOpt)>) -> AgentResult<()> {
        let mut txs_iter = bill.get_txs().iter();

        // Check whether the first tx is an account token initializer
        if let TxIdentifier::TOKEN(_) = bill.get_tid() {
            let first_tx = txs_iter.next().ok_or("Bill is empty")?;

            if !first_tx.is_new_acc() {
                self.compare(first_tx, ref_opts)?;
            }
        }

        for tx in txs_iter {
            self.compare(tx, ref_opts)?;
        }

        Ok(())
    }

    /// Remove the ipts of a Bill from state
    /// and add it's opts
    pub fn remove_ipts_with_bill(&self, bill: &Bill) -> AgentResult<Vec<(TxOptRef, TxOpt)>> {
        // Get tid balance sheet
        let mut balances = self.bill_balance_list(bill)?;

        // Keep track of ipts
        let mut ipts = Vec::new();

        // Fetch the opt referenced by each ipt and store it
        // in the ipts array
        for ipt in bill.ipts() {
            if let Some(opt) = balances.get(ipt) {
                ipts.push((ipt, opt));
            } else {
                // Revert all ipts
                Self::revert_remove_ipts_with_bill(balances, ipts);

                // Return Error
                return Err(format!(
                    "Error: UTXO addressed by {} could not be found in Bill {}",
                    functions::from_bytes(&ipt.id()),
                    functions::from_bytes(&bill.id())
                ));
            };
        }

        Ok(ipts)
    }

    /// Remove ipts from state using bills
    /// 
    /// If any issues occure, roll back the removed ipts to state
    pub fn remove_ipt_with_bills(&self, bills: &Bills) -> AgentResult<Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)>> {
        let mut bill_ipts = Vec::new();

        // For each bill, remove ipt from state
        for (_, bill) in bills.inner() {
            match self.remove_ipts_with_bill(bill) {
                Ok(ipts) => bill_ipts.push((bill.get_tid(), ipts)),
                Err(e) => {
                    // Revert state
                    for (tid, ipts) in bill_ipts.into_iter().rev() {
                        let balances = self.balance_list(tid).unwrap();

                        Self::revert_remove_ipts_with_bill(balances, ipts);
                    }

                    return Err(e);
                }
            };
        }

        Ok(bill_ipts)
    }

    // Revert remove ipts with bill
    pub fn revert_remove_ipts_with_bill(
        mut balances: RefMut<'_, B>,
        ipts: Vec<(TxOptRef, TxOpt)>,
    ) {
        // Add each output to the corresponding
        // owner's balance
        for (ipt, opt) in ipts.into_iter().rev() {
            balances.put(ipt.clone(), opt);
        }
    }

    /// Revert remove with bills
    /// 
    /// This method panics if any tid does not exist
    pub fn revert_remove_ipts_with_bills(
        &self,
        bill_ipts: Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)>
    ) {
        for (tid, ipts) in bill_ipts {
            let balances = self.balance_list(tid)
                .expect("Balance list should exist when reverting state");

            Self::revert_remove_ipts_with_bill(balances, ipts);
        }
    }


    // Revert outputs gotten from state given any error
    pub fn revert_bill_ipts(
        &self, 
        bill: &Bill, 
        ipts: Vec<(TxOptRef, TxOpt)>,
    ) {
        let mut balances = self.bill_balance_list(bill)
            .expect("Illegal: Token should be created by inputs first before outputs");

        // Add each output to the corresponding
        // owner's balance
        for (ipt, opt) in ipts.into_iter().rev() {
            balances.put(ipt.clone(), opt);
        }
    }

    /// Add new utxos created in transcations to state
    /// from a bill
    pub fn put_bill_opts(&self, bill: &Bill) {
        // the method panics because the bill should have been
        // registered when adding inputs
        let mut balances = self
            .bill_balance_list(bill)
            .expect("Illegal: Token should exist, but not found");

        let tid = bill.get_tid();

        // Add each input back to the state
        for (ipt, opt) in bill.opts().iter() {
            // If utxo is voter owned and is a coin tx,
            // pin utxo bu putting it in voter list
            if let Lock::VOTER(_) = opt.lock() && let TxIdentifier::COIN = tid {
                self.get_mut_voter_list()
                    .put(*ipt, opt.clone());
            } else {
                balances.put(*ipt, opt.clone());
            }
        }
    }

    // Update state with all the utxos in a bill
    pub fn put_bills_opts(&self, bills: &Bills) {
        for (_, bill) in bills.inner() {
            self.put_bill_opts(bill);
        }
    }
}

// Contract API methods
impl<B: Balances> State<B> {
    /// Try to take input UTXO's for jobcontracts
    /// 
    /// Jobs can only be created using goldcoin
    pub fn get_workptr_utxos(
        &self,
        jobctr: &JobContract,
    ) -> AgentResult<Vec<(TxOptRef, TxOpt)>> {
        // Get goldcoin utxo list, which is the only currency that work can be done with
        let state = self;

        // This is safe because we only take inputs from an
        // incomplete transaction
        let bill = jobctr.bill();

        let bill_ipts = state.remove_ipts_with_bill(&bill)?;

        // Unlock each input coin
        for (_, utxo) in bill_ipts.iter() {
            if let Err(e) = jobctr.unlock_utxo(&utxo) {
                // Revert removed utxos
                state.revert_bill_ipts(&bill, bill_ipts);
                return Err(e);
            }
        }

        // Check sum of opts in first bill is equal to workptr spent
        let ipt_sum = bill_ipts.iter()
            .fold(
                WU::default(), 
                |acc, (_, opt)| acc + opt.amount()
            );

        if ipt_sum != jobctr.work().ipts().size.into() {
            // Revert removed utxos
            state.revert_bill_ipts(&bill, bill_ipts);
            return Err(format!(
                "Err: Workptr work size is not equal to Tx ipts specified"
            ))
        }

        Ok(bill_ipts)
    }

    
    /// Revert jobcontract utxos
    pub fn revert_jobctr_utxos(
        &self,  
        ref_opts: Vec<(TxOptRef, TxOpt)>,
    ) {
        let mut balances = self.get_mut_coin_balance_list();

        // Add each output to the corresponding
        // owner's balance
        for (ipt, opt) in ref_opts.into_iter().rev() {
            balances.put(ipt.clone(), opt);
        }
    }

    // Subtracts transaction inputs from the global state
    // If inputs could not be found, a double spend error is assumed.
    pub fn get_txctr_utxos(&self, txctr: &TxContract) -> AgentResult<Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)>> {
        // Get the referenced utxos for each transaction.
        // If any issues occur, rollback the removed utxos
        let state = self;
        let bills = txctr.bills();

        // Fetch Bill ipts and their corresponding referenced opts
        let bill_ipts = state.remove_ipt_with_bills(bills)?;

        for (tid, bill_ipt) in bill_ipts.iter() {
            // Bills should always contain a bill with tid
            // because the tid was derived from the bill.
            let bill = bills.inner().get(&tid.id()).unwrap();

            // Check that tx ipts sum is the same as opts sum
            if let Err(e) = state.compare_ipts_and_opts(bill, bill_ipt) {
                state.revert_remove_ipts_with_bills(bill_ipts);
                return Err(e);
            }

            // Check if txctr owns utxos
            for (_, utxo) in bill_ipt {
                if let Err(e) = txctr.unlock_utxo(&utxo) {
                    state.revert_remove_ipts_with_bills(bill_ipts);
                    return Err(e);
                }

            }
        }

        Ok(bill_ipts)
    }

    pub fn revert_txctr_utxos(
        &self, 
        bill_ipts: Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)>,
    ) {
        self.revert_remove_ipts_with_bills(bill_ipts);
    }

    pub fn remove_ctr_ipt(&self, ctr: &Contract) -> AgentResult<()> {
        // Remove contract ipts from state
        match ctr {
            Contract::JOB(jobctr) => {
                self.get_workptr_utxos(jobctr)?;
            },
            Contract::TX(txctr) => {
                self.get_txctr_utxos(txctr)?;
            },
            _ => ()
        }

        Ok(())
    }

    // Update state with ctr full
    pub fn update_ctr_full(&self, ctr: &Contract) -> AgentResult<()> {
        self.remove_ctr_ipt(ctr)?;

        self.add_ctr_opt(ctr)
    }

    /// Update state with ctr
    /// This only done
    /// when adding new finalized blocks
    pub fn add_ctr_opt(&self, ctr: &Contract) -> AgentResult<()> {
        let state = self;

        match ctr {
            Contract::JOB(jobctr) => {
                let bills = jobctr.bills();
                state.put_bills_opts(&bills);
            }
            Contract::TX(txctr) => {
                let bills = txctr.bills();
                state.put_bills_opts(bills);
            }

            // Pin or unpin a voter utxo
            // Pinned utxos cannot be spent but can be used to vote
            // Unpinned utxos can be spent but cannot be used to vote
            // This contract unpins a voter utxo and puts it in the 
            // default balance
            Contract::VOTER(voter_ctr) => {
                let Voter {ipt} = voter_ctr.voter();
                let mut voter_list = state.get_mut_voter_list();

                // Get utxo from voter list if it exists
                // and unpin
                let Some(utxo) = voter_list.get(*ipt) else {
                    return Ok(());
                };

                // Unlock utxo
                if let Err(e) = voter_ctr.unlock_utxo(&utxo) {
                    voter_list.put(*ipt, utxo);
                    return Err(e);
                }

                // Add utxo to default coin state so that it can be spent
                state.get_mut_coin_balance_list().put(*ipt, utxo);
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use marketplace_helpers::objects::{IdHash, WU};
    use marketplace_primitives::par_exec::{
        contract::voter::{Voter, VoterContract}, Contract, Tx, TxIdentifier, TxOpt, TxOptRef,
    };
    use marketplace_wallet::Owner;

    use super::*;

    // DefaultBalances should store, retrieve, remove, and sum UTXOs for an owner.
    #[test]
    fn default_balances_store_and_remove_utxos() {
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let reference = TxOptRef::new([1; 32], 0);
        let amount = WU::try_from(17_000).unwrap();
        let output = TxOpt::new(lock, amount);
        let mut balances = DefaultBalances::new();

        balances.put(reference, output);
        assert_eq!(balances.len(), 1);
        assert_eq!(balances.balance(lock), amount);
        assert_eq!(balances.get(reference), Some(output));
        assert_eq!(balances.len(), 0);
        assert_eq!(balances.balance(lock), WU::default());
    }

    // State should place transaction outputs in the coin balance sheet by output index.
    #[test]
    fn putting_transaction_outputs_updates_coin_balance() {
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let amount = WU::try_from(23_000).unwrap();
        let tx = Tx::new(
            1,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(lock, amount)]),
        );
        let state = State::<DefaultBalances>::new();

        let bill = Bill::new(vec![tx.clone()], TxIdentifier::COIN);
        state.put_bill_opts(&bill);

        assert_eq!(state.get_gdc_balance(lock), amount);
        let reference = TxOptRef::new(tx.id(), 0);
        assert_eq!(
            state.get_mut_coin_balance_list().get(reference),
            Some(TxOpt::new(lock, amount))
        );
    }

    // Removing transaction inputs should preserve enough data to restore them after a failure.
    #[test]
    fn get_and_revert_transaction_inputs_restores_utxos() -> AgentResult<()> {
        let owner = Owner::new_sig();
        let lock = owner.as_lock();
        let reference = TxOptRef::new([3; 32], 0);
        let output = TxOpt::new(lock, WU::try_from(12_000).unwrap());
        let tx = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(vec![reference]),
            Some(vec![TxOpt::new(lock, output.amount())]),
        );
        let state = State::<DefaultBalances>::new();
        state.get_mut_coin_balance_list().put(reference, output);
        let bill = Bill::new(vec![tx.clone()], TxIdentifier::COIN);
        let removed = state.remove_ipts_with_bill(&bill)?;
        assert_eq!(removed.len(), 1);
        assert_eq!(state.get_gdc_balance(lock), WU::default());

        state.revert_bill_ipts(&bill, removed);
        assert_eq!(state.get_gdc_balance(lock), output.amount());
        Ok(())
    }

    // Coin outputs locked to a voter are pinned and cannot be reserved as ordinary transaction
    // inputs.
    #[test]
    fn putting_voter_output_pins_utxo_outside_spendable_coin_balance() -> AgentResult<()> {
        let owner = Owner::new_sig();
        let lock = owner.as_voter_lock();
        let amount = WU::try_from(19_000).unwrap();
        let funding = Tx::new(
            1,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(lock, amount)]),
        );
        let reference = TxOptRef::new(funding.id(), 0);
        let state = State::<DefaultBalances>::new();
        let funding_bill = Bill::new(vec![funding.clone()], TxIdentifier::COIN);
        state.put_bill_opts(&funding_bill);

        assert_eq!(state.get_voter_list().total(), amount);
        assert_eq!(state.get_voter_list().voter_balance(lock)?, amount);
        assert!(state.get_voter_list().is_pinned(reference));
        assert!(!state.get_mut_coin_balance_list().check(reference));

        let attempted_spend = Tx::new(
            2,
            TxIdentifier::COIN,
            Some(vec![reference]),
            Some(vec![TxOpt::new(owner.as_lock(), amount)]),
        );
        let attempted_bill = Bill::new(vec![attempted_spend], TxIdentifier::COIN);
        assert!(state.remove_ipts_with_bill(&attempted_bill).is_err());
        assert_eq!(state.get_voter_list().total(), amount);
        assert_eq!(state.get_voter_list().voter_balance(lock)?, amount);
        Ok(())
    }

    // Failed unpin authorization must preserve the pin; a valid owner can unpin the same UTXO for
    // spending.
    #[test]
    fn voter_contract_requires_owner_auth_and_moves_unpinned_utxo_to_coin_balance() -> AgentResult<()> {
        let owner = Owner::new_sig();
        let other_owner = Owner::new_sig();
        let voter_lock = owner.as_voter_lock();
        let amount = WU::try_from(21_000).unwrap();
        let funding = Tx::new(
            1,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(voter_lock, amount)]),
        );
        let reference = TxOptRef::new(funding.id(), 0);
        let mut state = State::<DefaultBalances>::new();
        let funding_bill = Bill::new(vec![funding.clone()], TxIdentifier::COIN);
        state.put_bill_opts(&funding_bill);

        let unauthorized = Contract::VOTER(VoterContract::new(
            Voter { ipt: reference },
            &other_owner,
        ));
        assert!(state.add_ctr_opt(&unauthorized).is_err());
        assert_eq!(state.get_voter_list().total(), amount);
        assert!(state.get_voter_list().is_pinned(reference));
        assert_eq!(state.get_gdc_balance(voter_lock), WU::default());

        let authorized = Contract::VOTER(VoterContract::new(
            Voter { ipt: reference },
            &owner,
        ));
        state.add_ctr_opt(&authorized)?;

        assert_eq!(state.get_voter_list().total(), WU::default());
        assert!(!state.get_voter_list().is_pinned(reference));
        assert_eq!(state.get_gdc_balance(voter_lock), amount);

        let spend = Tx::new(
            2,
            TxIdentifier::COIN,
            Some(vec![reference]),
            Some(vec![TxOpt::new(owner.as_lock(), amount)]),
        );
        let spend_bill = Bill::new(vec![spend], TxIdentifier::COIN);
        assert_eq!(state.remove_ipts_with_bill(&spend_bill)?.len(), 1);
        Ok(())
    }

    // A token balance query should distinguish an unknown currency from an empty balance.
    #[test]
    fn unknown_token_balance_returns_an_error() {
        let owner = Owner::new_sig();
        let state = State::<DefaultBalances>::new();

        assert!(state.get_token_balance([4; 32], owner.as_lock()).is_err());
    }
}
