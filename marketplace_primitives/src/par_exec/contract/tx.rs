use std::collections::{HashMap, hash_map::Entry};

use borsh::{BorshDeserialize, BorshSerialize};

use marketplace_helpers::{functions, objects::{AgentResult, GENESIS_AMOUNT, ID, IdHash}};
use marketplace_wallet::{Key, Lock, Owner};

use crate::{
    Verify, par_exec::{Bill, Tx, TxIdentifier, TxOpt, TxOptRef},
};

#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct TxContract {
    bill: Bill,

    // Authenticate TxContract
    // Stores <Lock.id(), Key>
    // After signing bill
    auth: HashMap<ID, Key>,
}

impl TxContract {
    pub fn new(bill: Bill) -> Self {
        Self {
            bill,
            auth: HashMap::new(),
        }
    }

    // Create new instance with auth
    pub fn new_with_auth(bill: Bill, auth: HashMap<ID, Key>) -> Self {
        Self { bill, auth }
    }

    // Initialize genesis JobContract for goldcoin
    pub fn genesis() -> Self {
        Self {
            bill: Bill::genesis(),
            auth: HashMap::new(),
        }
    }

    // Initialize test genesis contract
    pub fn test_genesis(owner: &Owner) -> Self {
        Self {
            bill: Bill::test_genesis(owner, GENESIS_AMOUNT),
            auth: HashMap::new()
        }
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

    // Get all utxos in transactions
    pub fn all_utxos(&self) -> Vec<TxOpt> {
        self
            .get_txs()
            .iter()
            .map(|tx| tx.opts().iter())
            .flatten()
            .map(|opt| *opt)
            .collect()
    }

    // Get all gdc utxos only
    pub fn gdc_utxos(&self) -> Vec<TxOpt> {
        self
            .get_txs()
            .iter()
            .filter_map(|tx| {
                if let TxIdentifier::COIN = tx.tid() {
                    Some(tx.opts().iter())
                } else {
                    None
                }
            })
            .flatten()
            .map(|opt| *opt)
            .collect()
    }

    // Get tx fees
    pub fn gdc_tx_fees(&self) -> HashMap<ID, (TxIdentifier, Vec<(TxOptRef, TxOpt)>)> {
        let mut fees: HashMap<ID, (TxIdentifier, Vec<(TxOptRef, TxOpt)>)> = HashMap::new();

        // Get txopts grouped by Tx identifier
        for tx in self.get_txs() {
            // Store fee utxos
            let mut utxos = Vec::new();

            for (i, opt) in tx.opts().iter().enumerate() {
                if let Lock::FEES = opt.lock() {
                    let ipt = TxOptRef::new(tx.id(), i);

                    utxos.push((ipt, opt.clone()));
                }
            }

            match fees.entry(tx.tid().id()) {
                Entry::Occupied(mut entry) => {
                    entry
                        .get_mut()
                        .1
                        .extend_from_slice(&utxos);
                },
                Entry::Vacant(entry) => {
                    entry.insert((tx.tid().clone(), utxos));
                },
            }
        }

        fees
    }
}

// Getter methods
impl TxContract {
    pub fn id(&self) -> ID {
        self.bill.id()
    }

    pub fn bill(&self) -> &Bill {
        &self.bill
    }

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
}

// Setter methods
impl TxContract {
    pub fn get_txs(&self) -> &Vec<Tx> {
        self.bill.get_txs()
    }
}

impl Verify for TxContract {
    fn verify(&self) -> AgentResult<()> {
        for tx in self.bill.get_txs().iter() {
            // Verify the structure of the Tx
            tx.verify()?;
        }

        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use std::vec;

    use marketplace_helpers::objects::{IdHash, WU};
    use marketplace_wallet::Owner;

    use crate::par_exec::{
        TxIdentifier,
        tx::{TxOpt, TxOptRef},
    };

    use super::*;

    // New txcontract
    #[test]
    fn verify_new_tx_contract() -> AgentResult<()> {
        let owner = Owner::new_sig();

        let ipts = vec![TxOptRef::new([255; 32], 0)];

        let opts = Some(vec![TxOpt::new(
            owner.as_lock(),
            WU::try_from(20000).unwrap(),
        )]);

        let tx = Tx::new(0, TxIdentifier::COIN, Some(ipts), opts);

        let bill = Bill::new(vec![tx]);
        let key = owner.sign(&bill.id());

        let mut txctr = TxContract::new(bill);

        txctr.add_auth(owner.as_lock(), key);

        txctr.verify()
    }

    // All-UTXO and GDC-only accessors must behave consistently for mixed currency transactions.
    #[test]
    fn gdc_utxos_only_include_coin_transactions() {
        let owner = Owner::new_sig();
        let coin = Tx::new(
            0,
            TxIdentifier::COIN,
            None,
            Some(vec![TxOpt::new(owner.as_lock(), WU::try_from(1000).unwrap())]),
        );
        let token = Tx::new(
            0,
            TxIdentifier::TOKEN(None),
            None,
            Some(vec![TxOpt::new(owner.as_lock(), WU::try_from(2000).unwrap())]),
        );
        let txctr = TxContract::new(Bill::new(vec![coin, token]));

        assert_eq!(txctr.all_utxos().len(), 2);
        assert_eq!(txctr.gdc_utxos().len(), 1);
        assert_eq!(txctr.gdc_utxos()[0].amount(), WU::try_from(1000).unwrap());
    }
}
