mod blockchain;
mod job;
mod mempool;
pub mod state;

pub use blockchain::Blockchain;
pub use job::Jobs;
pub use mempool::Mempool;
pub use state::{Balances, DefaultBalances, State};

#[cfg(test)]
mod tests {
    use marketplace_helpers::objects::IdHash;
    use marketplace_wallet::Owner;

    use crate::{DefaultBalances, Jobs, Mempool, State};

    // The crate should expose its primary ledger state and coordination types.
    #[test]
    fn public_ledger_types_can_be_constructed() {
        let state = State::<DefaultBalances>::new();
        let jobs = Jobs::new();
        let mempool = Mempool::new();
        let owner = Owner::new_sig();

        assert_eq!(
            state.get_gdc_balance(owner.as_lock()),
            marketplace_helpers::objects::WU::default()
        );
        assert!(mempool.get_winner_proposal().is_none());
        drop(jobs);
    }

    // The publicly re-exported blockchain API should initialize and expose genesis.
    #[test]
    fn public_blockchain_api_initializes_genesis() {
        let path = std::env::temp_dir().join(format!(
            "marketplace_ledger_public_api_{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let chain = crate::Blockchain::<DefaultBalances>::init(&path).unwrap();
        let genesis = chain.genesis_block().unwrap();

        assert_eq!(chain.len(), 1);
        assert_eq!(chain.latest_header().id(), genesis.id());

        drop(chain);
        std::fs::remove_file(path).unwrap();
    }
}
