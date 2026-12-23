//! # Worker
//!
//! A library that handles VDF execution,
//! and Work execution using a
//! RISC-V Virtual Machine
pub mod channel;
pub mod workers;
pub mod polkavm;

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
    receiver: tokio_mpsc::Receiver<(ResultPtr, Key)>
}

impl DefaultWorker {
    pub fn new(owner: Owner) -> Self {
        let (pool, receiver) = WorkerPool::new(CONTRACT_WHITEROOM_SIZE, owner);

        Self {
            pool,
            receiver
        }
    }

    /// Listen to jobs and execute them
    pub async fn listen(
        pool: WorkerPool, 
        mut inbound: tokio::sync::mpsc::Receiver<JobContract>,
    ) -> StdResult<()> {
        while let Some(job) = inbound.recv().await {
            pool.execute(job);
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

        let Self { pool, receiver } = self;

        let _ = tokio::try_join!(
            Self::listen(pool, inbound),
            Self::send(receiver, outbound)
        );
    }

}
