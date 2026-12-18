use marketplace_helpers::objects::StdResult;
use marketplace_primitives::par_exec::{ResultPtr, WorkPtr};
use tokio::sync::mpsc;

/// What Core uses to communicate to Worker
pub struct WorkerHandle {
    pub inbound: mpsc::Receiver<ResultPtr>,
    pub outbound: mpsc::Sender<WorkPtr>,
}

impl WorkerHandle {
    pub async fn send_job(&self, job: WorkPtr) -> StdResult<()> {
        self.outbound
            .send(job)
            .await?;

        Ok(())
    }
}

// What Worker uses to communicate with Core
pub struct WorkerChannels {
    pub inbound: mpsc::Receiver<WorkPtr>,
    pub outbound: mpsc::Sender<ResultPtr>,
}

// Create two communication channels
pub fn channels(cap: usize) -> (WorkerHandle, WorkerChannels) {
    // Outbound: Worker -> Core
    let (out_tx, out_rx) = mpsc::channel(cap);

    // Inbound: Core -> Worker
    let (in_tx, in_rx) = mpsc::channel(cap);

    let worker_handle = WorkerHandle {
        inbound: out_rx,
        outbound: in_tx,
    };

    let worker_channels = WorkerChannels {
        inbound: in_rx,
        outbound: out_tx,
    };

    (worker_handle, worker_channels)
}