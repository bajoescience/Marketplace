//! # Worker
//!
//! A library that handles VDF execution,
//! and Work execution using a
//! RISC-V Virtual Machine
mod channel;

pub trait Worker {}

/// Default worker manager 
/// which stores 25 running workers
pub struct WorkerAdmin {

}  
