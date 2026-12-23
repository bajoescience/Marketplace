use std::{env, eprintln, fs, path::PathBuf, println, sync::Arc, vec};

use marketplace_core::Core;
use marketplace_helpers::{
    functions, objects::{IdHash, StdResult, WU, WorkSize},
};
use marketplace_ledger::{Blockchain, DefaultBalances};
use marketplace_p2p::{NetworkMessage, ProtocolMessage, network::MarketplaceNetwork};
use marketplace_primitives::{
    par_exec::{ExecuteTime, JobContract, TxOptRef, WorkIpt, WorkPtr, work::WorkPtrIpts}, sync_final::Block,
};
use marketplace_wallet::{Owner, Wallet};
use marketplace_worker::DefaultWorker;
use tokio::{runtime::Builder, sync::RwLock};

fn main() -> StdResult<()> {
    let runtime = Builder::new_multi_thread()
        .thread_stack_size(4 * 1024 * 1024)
        .enable_all()
        .build()?;

    runtime.block_on(async {
        let mut args = env::args();

        // Program name
        args.next();

        // Host
        // First program input
        let host: String = args.next().expect(
            "\nUsage: Program_name --host --node_owner_keypair_file  --network_identity_keypair_file\n"
        );

        // Marketplace Node Wallet
        // Second program input
        let node_identity_path = args.next().unwrap_or(
            String::from("keys/node_wallet_keypair.bin")
        );

        // Network identity
        // Third program input
        let network_identity_path = args.next().unwrap_or(
            String::from("keys/network_keypair.bin")
        );

        // Get marketplace network channels
        let (network_handle, mut core_inbound, network_channels) = 
            marketplace_p2p::channel::channels(512);

        // Create network
        let network = MarketplaceNetwork::new(
            &host, 
            network_identity_path
        )?;

        println!("\n The Marketplace node is now live\n");
        

        // Start network task
        let network_task =tokio::spawn(async move {
            if let Err(e) = network.run(network_channels).await {
                eprintln!("Network has stopped: {}\n", e)
            }
        });

        // Node identity used to vote on blocks and work
        let owner = Owner::SIG(
            Wallet::load_or_create_wallet(node_identity_path)?
        );

        // Initialize Marketplace Worker
        let (worker_handle, mut result_inbound, worker_channel) = 
            marketplace_worker::channel::channels(512);

        let worker = DefaultWorker::new(owner.clone());

        // Run Marketplace Worker
        let worker_task = tokio::spawn(async move {
            worker.run(worker_channel).await
        });

        // Test
        let genesis_block = Block::test_genesis(&owner);

        // Blockchain
        let path = test_db("main");
        let chain = Arc::new(RwLock::new(Blockchain::<DefaultBalances>::test(
            &path, 
            genesis_block.clone()
        ).unwrap()));

        let core = Core::new(
            Arc::clone(&chain), 
            owner.clone(), 
            network_handle,
            Some(worker_handle)
        );

        // Spawn task to listen for results from worker
        let worker_core_clone = Arc::clone(&core);
        let worker_results_task = tokio::spawn(async move {
            while let Some((result, key)) = result_inbound.recv().await {

                if let Err(e) = worker_core_clone.publish_resultpr(result, key).await {
                    eprintln!("{}", e);
                };
            }
        });

        while let Some(msg) = core_inbound.recv().await {
            let core_clone = Arc::clone(&core);

            // Handle multiple events in parallel
            tokio::spawn(async move {
                match msg {
                    NetworkMessage::Message { message, peer_id } => {
                        if let Err(e) = core_clone.handle_message(message, peer_id).await {
                            eprintln!("Message error: {}\n", e)
                        }
                    },
                    NetworkMessage::Request { 
                        req, 
                        req_id,
                        ..
                    } => {
                        // Handle request
                        if let Err(e) = core_clone.handle_request(req, req_id).await {
                            eprintln!("{}\n", e)
                        };
                    },
                }
            });
        }

        network_task.abort();
        worker_task.abort();
        worker_results_task.abort();

        let _ = network_task.await;
        let _ = worker_task.await;
        let _ = worker_results_task.await;

        Ok(())
    })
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

fn new_job(owner: &Owner, block: &Block) -> ProtocolMessage {
    let work_ipt = functions::dum_bytes().to_vec();
    let money_size = WorkSize::build(WU::GDB()).unwrap();

    let txs = block.body().ctrs().get(0).unwrap().txs();
    let tx = txs.get(0).unwrap();
    let tx_opt = tx.opts().get(0).unwrap();
    let gas = WorkSize::build(tx_opt.amount()).unwrap();

    let ipts = WorkPtrIpts {
        utxos: vec![TxOptRef::new(tx.id(), 0)],
        size: gas
    };
    let remainder = owner.as_lock();

    let workptr = WorkPtr::new(
        WorkIpt {
            gas,
            stall: functions::dum_bytes(),
            ipt: work_ipt
        },
        ipts,
        remainder,
        *block.header(),
        ExecuteTime::NOW,
    );

    // Sign workptr using owner
    let key = owner.sign(&workptr.id());

    let mut jobctr = JobContract::new(workptr);
    jobctr.add_auth(owner.as_lock(), key);

    ProtocolMessage::Job(jobctr)
}