use marketplace_helpers::objects::StdResult;
use marketplace_primitives::par_exec::{JobContract, ResultPtr};
use marketplace_wallet::Key;
use tokio::sync::mpsc::{self, Receiver};

/// What Core uses to communicate to Worker
pub struct WorkerHandle {
    pub outbound: mpsc::Sender<JobContract>,
}

impl WorkerHandle {
    pub async fn send_job(&self, job: JobContract) -> StdResult<()> {
        self.outbound
            .send(job)
            .await?;

        Ok(())
    }
}

// What Worker uses to communicate with Core
pub struct WorkerChannels {
    pub inbound: mpsc::Receiver<JobContract>,
    pub outbound: mpsc::Sender<(ResultPtr, Key)>,
}

// Create two communication channels
pub fn channels(cap: usize) -> (WorkerHandle, Receiver<(ResultPtr, Key)>, WorkerChannels) {
    // Outbound: Worker -> Core
    let (out_tx, out_rx) = mpsc::channel(cap);

    // Inbound: Core -> Worker
    let (in_tx, in_rx) = mpsc::channel(cap);

    let worker_handle = WorkerHandle {
        outbound: in_tx,
    };

    let worker_channels = WorkerChannels {
        inbound: in_rx,
        outbound: out_tx,
    };

    (worker_handle, out_rx, worker_channels)
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, sync::Arc};

    use marketplace_helpers::objects::{WU, WorkSize};
    use marketplace_primitives::{
        par_exec::{ExecuteTime, JobContract, WorkIpt, WorkPtr, work::WorkPtrIpts},
        sync_final::Block,
    };
    use marketplace_wallet::Owner;

    use super::*;

    fn test_job(address: u8) -> JobContract {
        let owner = Owner::new_sig();
        let gas = WorkSize::build(WU::try_from(10_000).unwrap()).unwrap();
        JobContract::new(WorkPtr::new(
            WorkIpt {
                ipt: vec![address],
                gas,
                stall: [address; 32],
            },
            WorkPtrIpts {
                utxos: Vec::new(),
                size: gas,
            },
            owner.as_lock(),
            *Block::genesis().header(),
            ExecuteTime::NOW,
        ))
    }

    // Sending a job through the public handle must deliver the same job to the worker channel.
    #[tokio::test]
    async fn send_job_reaches_worker_inbound() {
        let (handle, _results, mut worker_channels) = channels(1);
        let job = test_job(1);
        let expected_id = job.id();

        handle.send_job(job).await.unwrap();

        assert_eq!(
            worker_channels.inbound.recv().await.unwrap().id(),
            expected_id
        );
    }

    // Concurrent callers must deliver each submitted job exactly once without cross-channel loss.
    #[tokio::test]
    async fn concurrent_job_senders_deliver_every_job() {
        let count = 32;
        let (handle, _results, mut worker_channels) = channels(count);
        let handle = Arc::new(handle);
        let jobs: Vec<_> = (0..count)
            .map(|index| test_job(index as u8))
            .collect();
        let expected_ids: HashSet<_> = jobs.iter().map(JobContract::id).collect();
        let send_tasks: Vec<_> = jobs
            .into_iter()
            .map(|job| {
                let handle = Arc::clone(&handle);
                tokio::spawn(async move { handle.send_job(job).await })
            })
            .collect();

        for task in send_tasks {
            task.await.unwrap().unwrap();
        }

        let mut received_ids = HashSet::new();
        for _ in 0..count {
            received_ids.insert(worker_channels.inbound.recv().await.unwrap().id());
        }

        assert_eq!(received_ids, expected_ids);
    }

    // Sending after the worker receiver is dropped must report channel closure to the caller.
    #[tokio::test]
    async fn send_job_reports_closed_worker_channel() {
        let (handle, _results, worker_channels) = channels(1);
        drop(worker_channels);

        assert!(handle.send_job(test_job(2)).await.is_err());
    }
}