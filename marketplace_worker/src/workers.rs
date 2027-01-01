use std::{collections::{HashMap, VecDeque}, format, pin::Pin, println, rc::Rc, sync::{Arc, Mutex, mpsc}, thread::{self}, todo};

use futures_lite::future;
use marketplace_helpers::{functions, objects::{AgentResult, IdHash}};
use marketplace_primitives::par_exec::{JobContract, ResultPtr};

use marketplace_wallet::{Crypto, Key, Owner};
use tokio::sync::mpsc as tokio_mpsc;
use async_executor::LocalExecutor;

type Task = Pin<Box<dyn Future<Output = AgentResult<(ResultPtr, Key)>>  + Send + 'static>>;

async fn handle_job(
    job: JobContract, 
    stall_path: String,
    owner: Owner, 
    pool_sender: tokio_mpsc::Sender<(ResultPtr, Key)>
) -> AgentResult<(ResultPtr, Key)> {

    // Check if chosen for the Job
    // else return None
    let wr_seed  = functions::wr_seed(
        &job.id(), 
        &owner.pk()
    );

    // Attempt Whiteroom
    let crypto = Crypto::new(&owner);

    let wr_proof = crypto.attempt_wr(&wr_seed, job.vdf_diff())?;

    // Check if worker has gained WR membership
    // by checking if the VRF output is lower than threshold
    let vrf_opt = Crypto::wr_prove(&wr_proof, &wr_seed, job.vdf_diff())?;

    // If not chosen, return None
    if !(vrf_opt < job.blk_hdr().vrf_t()) {
        return Err(format!(
            "Err: Worker not chosen for Job {}",
            functions::from_bytes(&job.id())
        ))
    }

    let result = crate::polkavm::execute_guest(job.work(), stall_path)
        .await
        .map_err(|err| err.to_string())?;

    let result = ResultPtr::new(
        job.id(), 
        result, 
        wr_proof, 
        owner.as_wr_lock()
    );

    let key = owner.sign(&result.id());

    // Send result back to pool
    pool_sender.blocking_send((result, key)).unwrap();

    // Execute job
    todo!()
}

pub struct WorkerPool {
    owner: Owner,
    workers: Vec<Worker>,
    senders: HashMap<usize, mpsc::Sender<(JobContract, String, Owner)>>,
}

impl WorkerPool {
    /// Create a new Marketplace Worker pool
    /// 
    /// The size is the number of workers
    /// 
    /// The owner is the proving secret key used by the workers
    /// to receive pay on jobs
    /// 
    /// # Panics
    /// 
    /// This method panics if size is 0
    pub fn new(size: usize, owner: Owner) -> (Self, tokio_mpsc::Receiver<(ResultPtr, Key)>) {
        // Worker size must not be zero
        assert!(size > 0);

        // Store init workers and their senders
        let mut workers = Vec::with_capacity(size);
        let mut senders = HashMap::with_capacity(size);

        // Receiver channel from workers
        let (pool_sender, pool_receiver) = tokio_mpsc::channel(512);

        for worker_id in 0..size {
            // Channel to send to workers
            let (sender, receiver) = mpsc::channel();

            // Store each worker
            // and add clone a sender to allow
            // workers to send job results
            workers.push(
                Worker::new(worker_id, receiver, pool_sender.clone())
            );

            // Store each sender
            senders.insert(worker_id, sender);
        }

        let pool = Self {
            owner,
            workers,
            senders,
        };

        (pool, pool_receiver)
    }

    /// Execute a Job by sending a WorkPtr
    /// to every worker in the WorkerPool
    /// 
    /// Every worker has a new identity for a job, that identity
    /// is sent to the worker along with it's task
    pub fn execute(&self, job: JobContract, stall_path: String) {
        for (worker_id, sender) in self.senders.iter() {
            // Let worker seed
            let seed = functions::seed(&worker_id.to_be_bytes(), &job.id());

            let worker_owner = self.owner.child_sig(&seed);

            sender.send((job.clone(), stall_path.clone(), worker_owner)).unwrap();
        }
    }
}

struct Worker {
    id: usize,

    // Listening thread
    listen_thread: thread::JoinHandle<()>,

    // Runtime thread
    rt_thread: thread::JoinHandle<()>,

    // Tasks queue
    queue: Arc<Mutex<VecDeque<Task>>>
}

impl Worker {
    /// Create a new worker
    /// 
    /// Worker can be referenced by it's id
    fn new(
        id: usize, 
        receiver: mpsc::Receiver<(JobContract, String, Owner)>,
        pool_sender: tokio_mpsc::Sender<(ResultPtr, Key)>,
    ) -> Self {

        // List of running tasks
        let queue = Arc::new(Mutex::new(VecDeque::new()));

        let queue_clone = Arc::clone(&queue);

        // Listening thread that receives tasks and stores it.
        let listen_thread = thread::spawn(move || {
            loop {
                let (job, stall, owner) = receiver.recv()
                    .inspect_err(|e| eprintln!("Worker Receiver crashed with error {e}")).unwrap();

                let task = Self::task(
                    job,
                    stall, 
                    owner, 
                    pool_sender.clone()
                );

                // Add task to cache
                {
                    queue_clone.lock()
                        .expect("Worker could not acquire tasks queue lock")
                        .push_back(task);
                }
            }
        });

        // Runtime thread that executes tasks
        let queue_clone = Arc::clone(&queue);

        let rt_thread = thread::spawn(move || {
            // Setup lightweight runtime
            let local_ex = Rc::new(LocalExecutor::new());
            let ex_clone = Rc::clone(&local_ex);

            future::block_on(local_ex.run(async move {
                loop {
                    // Fetch task from queue
                    let task_opt = {
                        queue_clone.lock()
                        .expect("Worker could not acquire tasks queue lock")
                        .pop_front()
                    };

                    // If not task in queue, continue
                    // But first yield control back to runtime to resume
                    // any pasued tasks
                    let Some(task) = task_opt else {
                        future::yield_now().await;
                        continue;
                    };

                    println!("Worker {id} got a job; executing.");

                    // Execute task
                    // If task is interrupted (e.g VM interrupts), the task returns
                    // control to the runtime, which take another task from
                    // queue and tries to execute it, until that task interrupts
                    // and handsover to the runtime
                    ex_clone.spawn(async move {
                        task.await
                    }).detach();
                }
            }));
        });

        Self {
            id,
            listen_thread,
            rt_thread,
            queue
        }
    }

    /// Represent a job as a closure
    /// which is called a task
    pub fn task(
        job: JobContract, 
        stall_path: String, 
        owner: Owner, 
        pool_sender: tokio_mpsc::Sender<(ResultPtr, Key)>
    ) -> Task {
        let task = Box::pin(async move {
            handle_job(job, stall_path, owner, pool_sender).await
        });

        task
    } 
}

#[cfg(test)]
mod tests {
    use std::fs;

    use marketplace_helpers::{
        functions,
        objects::{WU, WorkSize},
    };
    use marketplace_primitives::{
        par_exec::{ExecuteTime, JobContract, WorkIpt, WorkPtr, work::WorkPtrIpts},
        sync_final::Block,
    };
    use marketplace_wallet::{Crypto, Owner};

    use crate::Stall;

    use super::{Worker, WorkerPool};

    fn selected_test_job() -> (JobContract, Owner) {
        let header = *Block::genesis().header();
        let gas = WorkSize::build(WU::try_from(10_000).unwrap()).unwrap();

        for _ in 0..16 {
            let owner = Owner::new_sig();
            let work = WorkPtr::new(
                WorkIpt {
                    ipt: vec![1],
                    gas,
                    stall: [9; 32],
                },
                WorkPtrIpts {
                    utxos: Vec::new(),
                    size: gas,
                },
                owner.as_lock(),
                header,
                ExecuteTime::NOW,
            );
            let job = JobContract::new(work);
            let seed = functions::wr_seed(&job.id(), &owner.pk());
            let proof = Crypto::new(&owner)
                .attempt_wr(&seed, job.vdf_diff())
                .expect("test worker proof generation failed");
            let output = Crypto::wr_prove(&proof, &seed, job.vdf_diff())
                .expect("test worker proof verification failed");

            if output < header.vrf_t() {
                return (job, owner);
            }
        }

        panic!("could not select a test worker for the genesis threshold");
    }

    // A selected worker must report malformed guest bytes and must not publish a result.
    #[tokio::test]
    async fn worker_task_reports_malformed_guest_without_result() {
        let (job, owner) = selected_test_job();
        let (pool_sender, mut results) = tokio::sync::mpsc::channel(1);
        let stall = Stall {
            blob: vec![0],
            description: "invalid test program".into(),
            gas: WorkSize::build(WU::try_from(10_000).unwrap()).unwrap(),
            version: "test".into(),
        };
        let stall_path = std::env::temp_dir().join(format!(
            "marketplace_worker_task_malformed_{}.stall",
            std::process::id(),
        ));
        fs::write(&stall_path, borsh::to_vec(&stall).unwrap()).unwrap();

        let outcome = Worker::task(
            job,
            stall_path.to_string_lossy().into_owned(),
            owner,
            pool_sender,
        )
        .await;

        assert!(outcome.is_err());
        assert!(results.try_recv().is_err());
        fs::remove_file(stall_path).ok();
    }

    // A zero-sized worker pool must be rejected before creating worker threads.
    #[test]
    #[should_panic]
    fn worker_pool_rejects_zero_workers() {
        let _ = WorkerPool::new(0, Owner::new_sig());
    }
}
