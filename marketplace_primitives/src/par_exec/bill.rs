//! # Bill
//!
//! A list of related transactions to be finalized by the network

use std::{collections::HashMap, vec};

use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::objects::{AgentResult, ID, IdHash, WU};
use marketplace_wallet::{Lock, Owner};

use crate::{Verify, par_exec::{Tx, TxIdentifier, TxOpt, TxOptRef}};

/// Store a list of bills
/// 
/// The key in the hashmap is the hash of the
/// transaction identifier
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Bills (HashMap<ID, Bill>);

impl Bills {
    pub fn new() -> Self {
        Self(HashMap::new())
    }

    pub fn add_bill(&mut self, tid: TxIdentifier, bill: Bill) {
        self.0.insert(tid.id(), bill);
    }

    // Initialize genesis Bill for currencies
    pub fn genesis() -> Self {
        let mut bills = HashMap::new();
        let gtt_tid = Tx::gtt().tid();

        // Genesis bills
        bills.insert(TxIdentifier::COIN.id(), Bill::gdc_genesis());
        bills.insert(gtt_tid.id(), Bill::gtt_genesis());

        Self(bills)
    }

    // Initialize test genesis bill
    pub fn test_genesis(owner: &Owner, amount: WU) -> Self {
        let mut bills = HashMap::new();

        bills.insert(TxIdentifier::COIN.id(), Bill::test_genesis(owner, amount));
        
        Self(bills)
    }

    pub fn inner(&self) -> &HashMap<ID, Bill> {
        &self.0
    }

    pub fn mut_inner(&mut self) -> &mut HashMap<ID, Bill> {
        &mut self.0
    }
}

#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Bill{
    txs: Vec<Tx>,
    tid: TxIdentifier,
}

impl Bill {
    pub fn new(bill: Vec<Tx>, tid: TxIdentifier) -> Self {
        Self {
            txs: bill,
            tid
        }
    }

    // Initialize genesis Bill for gdc
    pub fn gdc_genesis() -> Self {
        Self {
            txs: vec![Tx::genesis()],
            tid: TxIdentifier::COIN
        }
    }

    // Initialize genesis bill for GTT
    pub fn gtt_genesis() -> Self {
        let tx = Tx::gtt();
        Self {
            tid: tx.tid(),
            txs: vec![tx]
        }
    }

    // Initialize test genesis bill
    pub fn test_genesis(owner: &Owner, amount: WU) -> Self {
        Self {
            txs: vec![Tx::test_genesis(owner, amount)],
            tid: TxIdentifier::COIN
        }
    }

    pub fn get_tx_fees(&self) -> (TxIdentifier, Vec<(TxOptRef, TxOpt)>) {
        let mut fee_utxos = Vec::new();

        for tx in &self.txs {
            for (i, opt) in tx.opts().iter().enumerate() {
                if let Lock::FEES = opt.lock() {
                    let ipt = TxOptRef::new(tx.id(), i);

                    fee_utxos.push((ipt, opt.clone()));
                }
            }
        }

        (self.tid, fee_utxos)
    }
}

// Getter methods
impl Bill {
    pub fn get_txs(&self) -> &Vec<Tx> {
        &self.txs
    }

    pub fn get_tid(&self) -> TxIdentifier {
        self.tid
    }

    /// Get all the  bill utxo opts
    pub fn opts(&self) -> Vec<(TxOptRef, TxOpt)> {
        self.ipts_and_opts().1
    }

    /// Get all the bill utxo ipts
    pub fn ipts(&self) -> Vec<TxOptRef> {
        self.ipts_and_opts().0
    }

    /// Get all utxos in transactions
    /// 
    /// Some utxos created in a tx may be spent
    /// by a later transaction in the contract
    /// those utxos are not included in the outputs
    /// 
    /// In the same way, Some transactions may spend opts from previous 
    /// tx in the bill, so we hae to account for that
    pub fn ipts_and_opts(&self) -> (Vec<TxOptRef>, Vec<(TxOptRef, TxOpt)>) {
        let mut opts = HashMap::new();

        let mut ipts = Vec::new();

        for tx in self.get_txs() {
            // Remove all inputs from the tx_opts
            // and add any remaining ipts into
            // the ipts cache
            for ipt in tx.ipts() {
                if let None = opts.remove(&ipt.id()) {
                    ipts.push(ipt.clone());
                };
            }

            // Add all outputs to the tx_opts cache
            for (index, opt) in tx.opts().iter().enumerate() {
                let ipt = TxOptRef::new(tx.id(), index);

                opts.insert(ipt.id(), (ipt, opt.clone()));
            }
        }

        (
            ipts,
            opts.into_iter().map(|(_, v)| v).collect()
        )
    }
}

// Setter methods
impl Bill {
    /// This method adds a new bill
    /// 
    /// Ensure every tx added to this bill
    /// share the same TxIdentifier
    pub fn add_tx(&mut self, tx: Tx) -> AgentResult<()> {
        if tx.tid() != self.tid {
            return Err(format!(
                "Bill Append Error: Tx does not match bill TxIdentifier"
            ))
        }

        self.txs.push(tx);
        Ok(())
    }
}

impl Verify for Bill {
    fn verify(&self) -> marketplace_helpers::objects::AgentResult<()> {
        for tx in self.get_txs() {
            tx.verify()?
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::par_exec::{Bill, Bills, Tx, TxIdentifier};
    use marketplace_helpers::objects::IdHash;

    // A bill should retain the transactions supplied to its constructor.
    #[test]
    fn new_bill_exposes_its_transactions() {
        let bill = Bill::new(vec![Tx::genesis()], TxIdentifier::COIN);

        assert_eq!(bill.get_txs().len(), 1);
        assert!(bill.get_txs()[0].is_coin());
    }

    // The GDC genesis bill should contain only the initial coin transaction.
    #[test]
    fn gdc_genesis_bill_contains_initial_coin_transaction() {
        let bill = Bill::gdc_genesis();

        assert_eq!(bill.get_txs().len(), 1);
        assert!(matches!(bill.get_txs()[0].tid(), TxIdentifier::COIN));
        assert_eq!(bill.get_tid(), TxIdentifier::COIN);
    }

    // The GTT genesis bill should keep its token transaction under its own identifier.
    #[test]
    fn gtt_genesis_bill_contains_initial_token_transaction() {
        let bill = Bill::gtt_genesis();

        assert_eq!(bill.get_txs().len(), 1);
        assert!(matches!(
            bill.get_txs()[0].tid(),
            TxIdentifier::TOKEN(Some(_))
        ));
        assert_eq!(bill.get_tid(), bill.get_txs()[0].tid());
    }

    // The bills genesis collection should keep the coin and token bills separate.
    #[test]
    fn genesis_collection_contains_separate_coin_and_token_bills() {
        let bills = Bills::genesis();
        let gdc = bills
            .inner()
            .get(&TxIdentifier::COIN.id())
            .expect("GDC genesis bill should be present");
        let gtt = bills
            .inner()
            .values()
            .find(|bill| matches!(bill.get_tid(), TxIdentifier::TOKEN(Some(_))))
            .expect("GTT genesis bill should be present");

        assert_eq!(bills.inner().len(), 2);
        assert_eq!(gdc.get_txs().len(), 1);
        assert!(matches!(gdc.get_tid(), TxIdentifier::COIN));
        assert_eq!(gtt.get_txs().len(), 1);
        assert!(matches!(gtt.get_txs()[0].tid(), TxIdentifier::TOKEN(Some(_))));
    }
}
