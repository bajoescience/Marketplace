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

use marketplace_helpers::{functions, objects::{StdResult}};
use marketplace_primitives::par_exec::{JobContract, ResultPtr};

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
    pub async fn new(owner: Owner, pool_size: usize) -> StdResult<Self> {
        let storage = AutonomiRunner::build().await
            .inspect_err(|err| eprintln!("Autonomi Error {err}"))?;
        let (pool, receiver) = WorkerPool::new(pool_size, owner);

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
                eprintln!(
                    "Error: Stall {} could not be fetched",
                    functions::from_bytes(&stall_address)
                );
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

        let res = tokio::try_join!(
            async {
                let res = Self::listen(pool, storage, inbound).await;
                eprintln!("listen finished: ok={}", res.is_ok());
                res
            },
            async {
                let res = Self::send(receiver, outbound).await;
                eprintln!("send finished: ok={}", res.is_ok());
                res
            }
        );

        if let Err(e) = res {
            eprintln!("worker manager failed: {e:?}");
        }
    }

}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, time::Duration};

    use marketplace_helpers::objects::{IdHash, WU, WorkSize};
    use marketplace_primitives::{
        par_exec::{ResultInfo, ResultPtr},
    };
    use marketplace_wallet::{Crypto, Key, Owner};
    use tokio::sync::mpsc;

    use super::DefaultWorker;

    fn test_result(owner: &Owner, index: u8, proof: &marketplace_wallet::crypto::WRProof) -> (ResultPtr, Key) {
        let result = ResultPtr::new(
            [index; 32],
            ResultInfo::new(
                Ok(vec![index]),
                WorkSize::build(WU::try_from(10_000).unwrap()).unwrap(),
            ),
            proof.clone(),
            owner.as_wr_lock(),
        );
        let key = owner.sign(&result.id());
        (result, key)
    }

    // The result relay should forward every concurrently submitted result and close cleanly.
    #[tokio::test]
    async fn send_forwards_concurrent_worker_results() {
        let owner = Owner::new_sig();
        let proof = Crypto::new(&owner)
            .attempt_wr(&[7; 32], 1)
            .expect("test proof generation failed");
        let count = 16;
        let (worker_tx, worker_rx) = mpsc::channel(count);
        let (core_tx, mut core_rx) = mpsc::channel(count);
        let relay = tokio::spawn(DefaultWorker::send(worker_rx, core_tx));

        let producers: Vec<_> = (0..count)
            .map(|index| {
                let sender = worker_tx.clone();
                let (result, key) = test_result(&owner, index as u8, &proof);
                tokio::spawn(async move { sender.send((result, key)).await })
            })
            .collect();
        drop(worker_tx);

        for producer in producers {
            producer.await.unwrap().unwrap();
        }

        tokio::time::timeout(Duration::from_secs(2), relay)
            .await
            .expect("result relay did not finish after all producers closed")
            .unwrap()
            .unwrap();

        let mut received_ids = HashSet::new();
        while let Some((result, key)) = core_rx.recv().await {
            assert!(result.witness().unlock(&key, &result.id()).is_ok());
            received_ids.insert(result.work_id());
        }
        assert_eq!(received_ids.len(), count);
    }

    // A closed Core result channel must be surfaced rather than silently dropping a worker result.
    #[tokio::test]
    async fn send_reports_closed_core_channel() {
        let owner = Owner::new_sig();
        let proof = Crypto::new(&owner)
            .attempt_wr(&[8; 32], 1)
            .expect("test proof generation failed");
        let (result, key) = test_result(&owner, 4, &proof);
        let (worker_tx, worker_rx) = mpsc::channel(1);
        let (core_tx, core_rx) = mpsc::channel(1);
        drop(core_rx);
        worker_tx.send((result, key)).await.unwrap();

        assert!(DefaultWorker::send(worker_rx, core_tx).await.is_err());
    }
}
