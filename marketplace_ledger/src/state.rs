//! # State
//!
//! A module that handles
//! storing, and updating
//! UTXO state

use std::{cell::{Ref, RefCell, RefMut}, collections::HashMap, format};

use marketplace_helpers::{
    functions,
    objects::{AgentResult, ID, IdHash, WU},
};
use marketplace_primitives::par_exec::{Contract, Tx, TxIdentifier, TxOpt, TxOptRef};
use marketplace_wallet::{Lock};

// Helper functin to revert utxo
pub fn revert_utxo<B: Balances>(ref_opts: Vec<(TxOptRef, TxOpt)>, mut balances: RefMut<'_, B>) {
    for (ipt, utxo) in ref_opts.into_iter().rev() {
        balances.put(ipt, utxo);
    }
}

/// Balances trait defines a set of methods
/// that use a custom data structure to handle the adding
/// and removing of UTXOs to the Balance sheet for each Token type.
pub trait Balances: Clone {
    /// Create a new balance instance to be used
    /// for every new token to store it's UTXO state
    fn new() -> Self;

    /// Get a UTXO using a reference and the Token type
    /// which returns a UTXO Option.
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
                "Err: owner {} is not a Voter",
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
    pub fn get_mut_voter_list(&mut self) -> RefMut<'_, VoterState<B>> {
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

    pub fn get_tx_balances(&self, tx: &Tx) -> AgentResult<RefMut<'_, B>> {
        let balances = match tx.tid() {
            TxIdentifier::COIN => self.get_mut_coin_balance_list(),
            TxIdentifier::TOKEN(tid) => {
                let tid = tid.expect("Illegal: Token ID must exist");

                if tx.acc_id() == tid {
                    RefMut::filter_map(
                        self.tokens(), 
                        |m| {
                        Some(&mut m.entry(tid).or_insert((B::new(), tx.opt_sum())).0)
                    }).map_err(|_| format!("Error: Could not fetch token list"))?
                } else {
                    return Err(format!(
                        "Error: Token {} does not exist",
                        functions::from_bytes(&tid)
                    ));
                }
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
    pub fn get_token_balance(&self, tid: ID, owner: Lock) -> AgentResult<WU> {
        let tokens = self.tokens();

        let Some(list) = tokens.get(&tid) else {
            return Err(format!("Error: Token does not exist"));
        };

        Ok(list.0.balance(owner))
    }
}

impl<B: Balances> State<B> {
    /// Attempt to remove UTXO from state
    pub fn get_ref_opts(
        &self,
        tx: &Tx,
    ) -> AgentResult<Vec<(TxOptRef, TxOpt)>> {
        let mut balances = self.get_tx_balances(tx)?;

        // Keep track of used TxIO
        let mut ref_opts = Vec::new();

        // Get Tx outputs referenced by inputs in transaction
        for ipt in tx.ipts().iter() {
            let Some(opt) = balances.get(*ipt) else {
                // If reference utxo could not be found, return
                // all removed UTXO's and return error
                revert_utxo(ref_opts, balances);

                return Err(format!(
                    "Error: UTXO addressed by {} could not be found in Tx {}",
                    functions::from_bytes(&ipt.id()),
                    functions::from_bytes(&tx.id())
                ));
            };

            // Add utxo to ref_opts
            ref_opts.push((*ipt, opt));

            // Ensure utxo is not a pinned voter
            // which cannot be spent
            if let Lock::VOTER(_) = opt.lock() {
                if self.get_voter_list().is_pinned(*ipt) {
                    // Drop this version of balances
                    self.revert_ref_opts(tx, ref_opts, Some(balances));

                    return Err(format!(
                        "Err: utxo {} is a pinned voter",
                        functions::from_bytes(&ipt.id())
                    ));
                };  
            }
        }

        // Check if sum of tx ipts and opts is equal
        let ipt_sum = ref_opts.iter()
            .fold(
                WU::default(), 
                |acc, (_, opt)| acc + opt.amount()
            );

        // If ipts is not eual to opts, revert and return err
        if ipt_sum != tx.opt_sum() {
            revert_utxo(ref_opts, balances);

            return Err(format!(
                "Err: Tx ipts and opts not equal"
            ));
        }

        Ok(ref_opts)
    }

    // Revert outputs gotten from state given any error
    pub fn revert_ref_opts(
        &self, 
        tx: &Tx, 
        ref_opts: Vec<(TxOptRef, TxOpt)>,
        balances: Option<RefMut<'_, B>>
    ) {
        let mut balances = match balances {
            Some(balances) => balances,
            None => self.get_tx_balances(tx)
                .expect("Illegal: Token should be created by inputs first before outputs")
        };

        // Add each output to the corresponding
        // owner's balance
        for (ipt, opt) in ref_opts.into_iter().rev() {
            balances.put(ipt.clone(), opt);
        }
    }

    pub fn revert_jobctr_utxos(&self, utxos: Vec<(TxOptRef, TxOpt)>) {
        let mut balances = self.get_mut_coin_balance_list();

        // Return utxo taken by a job back to state
        for (utxo_ref, utxo) in utxos.into_iter().rev() {
            balances.put(utxo_ref, utxo);
        }
    }

    // Add utxo to state
    pub fn put_opts(&self, tx: &Tx) {
        let mut balances = self
            .get_tx_balances(tx)
            .expect("Illegal: Token should exist, but not found");

        // Add each input back to the state
        for (index, utxo) in tx.opts().iter().enumerate() {
            let ipt = TxOptRef::new(tx.id(), index);
            balances.put(ipt, utxo.clone());
        }
    }

    /// Update state with ctr
    /// This only done
    /// when adding new finalized blocks
    pub fn update_state_with_ctr(&mut self, ctr: &Contract) -> AgentResult<()> {
        match ctr {
            Contract::JOB(jobctr) => {
                let tx = jobctr.get_tx();
                self.put_opts(&tx);

                // Update voter list
                // using inputs and outputs from transaction
                self.get_mut_voter_list().update_voters(&tx);
            }
            Contract::TX(txctr) => {
                for tx in txctr.get_txs() {
                    self.put_opts(tx);

                    // Update voter list
                    // using inputs and outputs from transaction
                    self.get_mut_voter_list().update_voters(tx);
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use marketplace_helpers::objects::{IdHash, WU};
    use marketplace_primitives::par_exec::{Tx, TxIdentifier, TxOpt, TxOptRef};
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

        state.put_opts(&tx);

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
        let removed = state.get_ref_opts(&tx)?;
        assert_eq!(removed.len(), 1);
        assert_eq!(state.get_gdc_balance(lock), WU::default());

        state.revert_ref_opts(&tx, removed, None);
        assert_eq!(state.get_gdc_balance(lock), output.amount());
        Ok(())
    }

    // If the transaction's outputs do not conserve input value, get_ref_opts
    // must restore every input already removed from state.
    #[test]
    fn unbalanced_transaction_restores_all_inputs() -> AgentResult<()> {
        let first_owner = Owner::new_sig();
        let second_owner = Owner::new_sig();
        let first_lock = first_owner.as_lock();
        let second_lock = second_owner.as_lock();
        let refs = [TxOptRef::new([5; 32], 0), TxOptRef::new([6; 32], 0)];
        let amounts = [
            WU::try_from(12_000).unwrap(),
            WU::try_from(13_000).unwrap(),
        ];
        let tx = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(refs.to_vec()),
            Some(vec![TxOpt::new(
                first_lock,
                amounts[0] + amounts[1] - WU::try_from(1).unwrap(),
            )]),
        );
        let state = State::<DefaultBalances>::new();
        {
            let mut balances = state.get_mut_coin_balance_list();
            for ((reference, amount), owner) in refs.iter().zip(amounts.iter()).zip(
                [&first_owner, &second_owner].iter(),
            ) {
                balances.put(*reference, TxOpt::new(owner.as_lock(), *amount));
            }
        }

        assert!(state.get_ref_opts(&tx).is_err());
        assert_eq!(state.get_gdc_balance(first_lock), amounts[0]);
        assert_eq!(state.get_gdc_balance(second_lock), amounts[1]);

        let balanced_tx = Tx::new(
            1,
            TxIdentifier::COIN,
            Some(refs.to_vec()),
            Some(vec![TxOpt::new(first_lock, amounts[0] + amounts[1])]),
        );
        let reserved = state.get_ref_opts(&balanced_tx)?;
        assert_eq!(reserved.len(), refs.len());
        assert_eq!(state.get_gdc_balance(first_lock), WU::default());
        assert_eq!(state.get_gdc_balance(second_lock), WU::default());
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
