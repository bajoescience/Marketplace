use std::collections::{HashMap, hash_map::Entry};

use borsh::{BorshDeserialize, BorshSerialize};

use marketplace_helpers::{functions, objects::{AgentResult, GENESIS_AMOUNT, ID, IdHash}};
use marketplace_wallet::{Key, Lock, Owner};

use crate::{
    Verify, par_exec::{Bill, TxIdentifier, TxOpt, TxOptRef, bill::{Bills}},
};

#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct TxContract {
    bills: Bills,

    // Authenticate TxContract
    // Stores <Lock.id(), Key>
    // After signing bill
    auth: HashMap<ID, Key>,
}

impl TxContract {
    pub fn new() -> Self {
        Self {
            bills: Bills::new(),
            auth: HashMap::new()
        }
    }

    pub fn new_from_bills(bills: Bills) -> Self {
        Self {
            bills,
            auth: HashMap::new(),
        }
    }

    // Create new instance with auth
    pub fn new_with_auth(bills: Bills, auth: HashMap<ID, Key>) -> Self {
        Self { bills, auth }
    }

    // Initialize genesis JobContract for goldcoin
    pub fn genesis() -> Self {
        Self {
            bills: Bills::genesis(),
            auth: HashMap::new(),
        }
    }

    // Initialize test genesis contract
    pub fn test_genesis(owner: &Owner) -> Self {
        Self {
            bills: Bills::test_genesis(owner, GENESIS_AMOUNT),
            auth: HashMap::new()
        }
    }

    // Get all opts in contract
    pub fn get_all_opts(&self) -> Vec<(TxOptRef, TxOpt)> {
        self.bills
            .inner()
            .iter()
            .map(|(_, bill)| bill.opts())
            .flatten()
            .collect()
    } 

    pub fn get_bill_opts(&self, tid: TxIdentifier) -> Option<Vec<(TxOptRef, TxOpt)>> {
        let Some(bill) = self.bills.inner().get(&tid.id()) else {
            return None;
        };

        Some(bill.opts())
    }

    // Get all gdc utxos only
    pub fn gdc_utxos(&self) -> Option<Vec<(TxOptRef, TxOpt)>> {
        let Some(bill) = self.bills.inner().get(&TxIdentifier::COIN.id()) else {
            return None;
        };

        Some(bill.opts())
    }

    // Get tx fees
    pub fn get_tx_fees(&self) -> Vec<(TxIdentifier, Vec<(TxOptRef, TxOpt)>)> {
        let mut fees = Vec::new();

        for (_, bill) in self.bills().inner() {
            fees.push(bill.get_tx_fees());
        }

        fees
    }
}

// Getter methods
impl TxContract {
    pub fn id(&self) -> ID {
        self.bills.id()
    }

    pub fn bills(&self) -> &Bills {
        &self.bills
    }

    /// Fetch a bill if it exists
    pub fn bill(&self, tid: TxIdentifier) -> Option<&Bill> {
        self.bills.inner().get(&tid.id())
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
    // force parameter will overide any previous associated keys
    pub fn add_auth(&mut self, lock: Lock, key: Key) {
        match self.auth.entry(lock.id()) {
            Entry::Vacant(entry) => {
                entry.insert(key);
            }
            Entry::Occupied(_) => {}
        }
    }

    // Add a bill to the Txcontract
    pub fn add_bill(&mut self, tid:TxIdentifier, bill: Bill) {
        self.bills.add_bill(tid, bill);
    }
}

impl Verify for TxContract {
    fn verify(&self) -> AgentResult<()> {
        for (_, bill) in self.bills()
            .inner() 
        {
            // Verify the structure of the Tx
            bill.verify()?;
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
        Tx, TxIdentifier, tx::{TxOpt, TxOptRef},
    };

    use super::*;

    // New txcontract
    #[test]
    fn verify_new_tx_contract() -> AgentResult<()> {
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

        txctr.verify()
    }
}
