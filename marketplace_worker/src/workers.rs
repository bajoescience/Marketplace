use std::{collections::HashMap, format, println, sync::mpsc, thread::{self}, todo};

use marketplace_helpers::{functions, objects::AgentResult};
use marketplace_primitives::par_exec::{JobContract, ResultPtr};

use marketplace_wallet::{Crypto, Key, Owner};
use tokio::sync::mpsc as tokio_mpsc;

type Task = Box<dyn FnOnce(Owner) -> AgentResult<(ResultPtr, Key)> + Send + 'static>;

fn handle_job(job: JobContract, owner: Owner) -> AgentResult<(ResultPtr, Key)> {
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

    // Execute job
    todo!()
}

pub struct WorkerPool {
    owner: Owner,
    workers: Vec<Worker>,
    senders: HashMap<usize, mpsc::Sender<(Task, Owner)>>,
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

    /// Represent a job as a closure
    /// which is called a task
    pub fn task(&self, job: JobContract) -> Task
    {
        let task = Box::new(move |owner| {
            handle_job(job, owner)
        });

        task
    }

    /// Execute a Job by sending a WorkPtr
    /// to every worker in the WorkerPool
    /// 
    /// Every worker has a new identity for a job, that identity
    /// is sent to the worker along with it's task
    pub fn execute(&self, job: JobContract) {
        for (worker_id, sender) in self.senders.iter() {
            // Let worker seed
            let seed = functions::seed(&worker_id.to_be_bytes(), &job.id());

            let worker_owner = self.owner.child_sig(&seed);

            let job = self.task(job.clone());

            sender.send((job, worker_owner)).unwrap();
        }
    }
}

struct Worker {
    id: usize,
    thread: thread::JoinHandle<bool>,
}

impl Worker {
    /// Create a new worker
    /// 
    /// Worker can be referenced by it's id
    fn new(
        id: usize, 
        receiver: mpsc::Receiver<(Task, Owner)>,
        pool_sender: tokio_mpsc::Sender<(ResultPtr, Key)>,
    ) -> Self {

        let thread = thread::spawn(move || {
            loop {
                let (task, owner) = receiver.recv().unwrap();

                println!("Worker {id} got a job; executing.");
                
                if let Ok(result) = task(owner) {
                    // Send result back to pool
                    pool_sender.blocking_send(result).unwrap();
                };
            }
        });

        Self {
            id,
            thread
        }
    } 
}
