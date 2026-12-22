use std::{collections::HashMap, println, sync::{mpsc}, thread::{self}, todo};

use marketplace_primitives::par_exec::{ResultPtr, WorkPtr};

use tokio::sync::mpsc as tokio_mpsc;

type Task = Box<dyn FnOnce() -> ResultPtr + Send + 'static>;

fn handle_job(job: WorkPtr) -> ResultPtr {
    todo!()
}

pub struct WorkerPool {
    workers: Vec<Worker>,
    senders: HashMap<usize, mpsc::Sender<Task>>,
}

impl WorkerPool {
    /// Create a new Marketplace Worker pool
    /// 
    /// The size is the number of workers
    /// 
    /// # Panics
    /// 
    /// This method panics if size is 0
    pub fn new(size: usize) -> (Self, tokio_mpsc::Receiver<ResultPtr>) {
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
            workers,
            senders,
        };

        (pool, pool_receiver)
    }

    /// Represent a job as a closure
    /// which is called a task
    pub fn task(&self, job: WorkPtr) -> Task
    {
        let task = Box::new(move || {
            handle_job(job)
        });

        task
    }

    /// Execute a Job by sending a WorkPtr
    /// to every worker in the WorkerPool
    pub fn execute(&self, job: WorkPtr) {
        for (_, sender) in self.senders.iter() {
            let job = self.task(job.clone());

            sender.send(job).unwrap();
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
        receiver: mpsc::Receiver<Task>,
        pool_sender: tokio_mpsc::Sender<ResultPtr>,
    ) -> Self {

        let thread = thread::spawn(move || {
            loop {
                let job = receiver.recv().unwrap();

                println!("Worker {id} got a job; executing.");
                
                let result = job();

                // Send result back to pool
                pool_sender.blocking_send(result).unwrap();
            }
        });

        Self {
            id,
            thread
        }
    } 
}
