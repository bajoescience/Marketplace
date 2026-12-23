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