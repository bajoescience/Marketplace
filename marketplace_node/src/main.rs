use std::{fs, path::PathBuf, println, sync::Arc, vec};

use marketplace_core::Core;
use marketplace_helpers::{
    functions,
    objects::{AgentResult, IdHash, WU, WorkSize},
};
use marketplace_ledger::{Blockchain, DefaultBalances, State};
use marketplace_p2p::Message;
use marketplace_primitives::{
    par_exec::{ExecuteTime, JobContract, TxOptRef, WorkPtr}, sync_final::Block,
};
use marketplace_wallet::{Owner};

use tokio::task::JoinSet;

#[tokio::main]
async fn main() -> AgentResult<()> {
    // Utxo state
    let state = State::<DefaultBalances>::new();

    // Node identity used to vote on blocks
    let owner = Owner::new_sig();

    // Test
    let genesis_block = Block::test_genesis(&owner, WU::GDB());

    // Blockchain
    let path = test_db("main");
    let chain = Arc::new(Blockchain::test(
        &path, 
        state,
        genesis_block.clone()
    ).unwrap());

    let core = Core::new(Arc::clone(&chain), owner.clone());


    let mut set = JoinSet::new();

    for i in 2..2200000 {
        let core_clone = Arc::clone(&core);

        // Add Workptr message
        let msg = new_job(&owner, &genesis_block);

        set.spawn(async move {
            (i, core_clone.handle_message(&msg).await)
        });
    }

    while let Some(res) = set.join_next().await {
        if let (i, Err(e)) = res.unwrap() {
            println!("Attempt {} is {}", i, e);
        }
    }

    
    println!("{}", chain.len());

    Ok(())
}

fn test_db(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "marketplace_ledger_{name}_{}_{:?}.db",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_file(&path);
    path
}

fn new_job(owner: &Owner, block: &Block) -> Message {
    let work_addr = functions::dum_bytes();
    let money_size = WorkSize::build(WU::GDB()).unwrap();

    let txs = block.body().ctrs().get(0).unwrap().txs();
    let tx = txs.get(0).unwrap();

    let ipts = vec![TxOptRef::new(tx.id(), 0)];
    let remainder = owner.as_lock();

    let workptr = WorkPtr::new(
        work_addr,
        money_size,
        ipts,
        remainder,
        *block.header(),
        ExecuteTime::NOW,
    );

    // Sign workptr using owner
    let key = owner.sign(&workptr.id());

    let mut jobctr = JobContract::new(workptr);
    jobctr.add_auth(owner.as_lock(), key);

    Message::Job(jobctr)
}