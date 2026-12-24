//! # Worker
//!
//! A library that handles VDF execution,
//! and Work execution using a
//! RISC-V Virtual Machine
pub mod channel;
pub mod workers;
pub mod polkavm;
pub mod storage;

pub use self::storage::{AutonomiRunner, Stall};

use marketplace_wallet::{Key, Owner};
use tokio::sync::mpsc as tokio_mpsc;

use marketplace_helpers::objects::{CONTRACT_WHITEROOM_SIZE, StdResult};
use marketplace_primitives::par_exec::{JobContract, ResultPtr, WorkPtr};

use crate::{channel::WorkerChannels, workers::WorkerPool};
pub trait Worker {}

/// Default worker manager 
/// which stores 25 running workers
pub struct DefaultWorker {
    pool: WorkerPool,

    /// Autonomi client to fetch stalls to execute
    storage: AutonomiRunner,

    receiver: tokio_mpsc::Receiver<(ResultPtr, Key)>
}

impl DefaultWorker {
    pub async fn new(owner: Owner) -> StdResult<Self> {
        let (pool, receiver) = WorkerPool::new(CONTRACT_WHITEROOM_SIZE, owner);
        let storage = AutonomiRunner::build().await?;

        Ok(Self {
            pool,
            storage,
            receiver
        })
    }

    /// Listen to jobs and execute them
    pub async fn listen(
        pool: WorkerPool,
        storage: AutonomiRunner, 
        mut inbound: tokio::sync::mpsc::Receiver<JobContract>,
    ) -> StdResult<()> {
        while let Some(job) = inbound.recv().await {
            // Fetch stall from autonomi
            let stall_address = job.work().work_ipt().stall();

            if let Ok(stall) = storage.fetch_stall(stall_address).await {
                pool.execute(job, stall);
            } else {
                eprintln!("Error: Stall {} could not be fetched", stall_address);
            };

            
        }

        Ok(())
    }

    /// Send the result of executed jobs
    pub async fn send(
        mut results: tokio_mpsc::Receiver<(ResultPtr, Key)>,
        outbound: tokio::sync::mpsc::Sender<(ResultPtr, Key)>,
    ) -> StdResult<()> {
        while let Some(result) = results.recv().await {
            outbound.send(result).await?;
        };

        Ok(())
    }

    pub async fn run(self, worker_channels: WorkerChannels) {
        let WorkerChannels {inbound, outbound} = worker_channels;

        let Self { pool, receiver, storage } = self;

        let _ = tokio::try_join!(
            Self::listen(pool, storage, inbound),
            Self::send(receiver, outbound)
        );
    }

}
