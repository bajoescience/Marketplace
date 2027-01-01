use std::{format, fs};

use marketplace_helpers::objects::{IdHash, StdResult, WorkSize};
use marketplace_primitives::par_exec::{ResultError, ResultInfo, WorkIpt, WorkPtr};
use polkavm::{CallError, Config, Engine, GasMeteringKind, Linker, Module, ModuleConfig, ProgramBlob};

use crate::Stall;

/// Host functions that the guest program has access to.
pub trait HostFn {

}

/// Guest functions that the host has access to.
pub trait GuestFn {
    // Take an input, and executes, and returns an output
    fn execute(input: &[u8]) -> Vec<u8>;

    // Allocate memory inside the guest
    // and return a pointer to the memory
    fn allocate(size: u32) -> u32;
    
}

pub async fn execute_guest(workptr: &WorkPtr, stall_path: String) -> StdResult<ResultInfo> {
    // Get inputs
    let WorkIpt { 
        ipt,  
        gas,
        ..
    } = workptr.work_ipt();
    let gas = Into::into(*gas);

    // Parse guest program
    let stall_bytes = fs::read(&stall_path)?;
    let stall = Stall::from_bytes(&stall_bytes)?;

    let blob = ProgramBlob::parse(stall.blob.into())?;

    let vm_config = Config::from_env()?;
    let engine = Engine::new(&vm_config)?;

    let mut module_config = ModuleConfig::new();
    module_config.set_gas_metering(Some(GasMeteringKind::Async));

    let module = Module::from_blob(&engine, &module_config, blob)?;

    let linker = Linker::<()>::new();

    // Instantiate the module
    let instance_pre = linker.instantiate_pre(&module)?;

    let mut instace = instance_pre.instantiate()?;

    // Add gas to be spent
    instace.set_gas(gas);

    // Allocate memory for the inputs
    let ipt_ptr = instace.call_typed_and_get_result::<u32, _>(
        &mut (), 
        "allocate", 
        (ipt.len() as u32,)
    ).map_err(|_| {
        format!("Error Could not allocate memory for job inputs")
    })?;

    // Write inputs into guest memory
    instace.write_memory(ipt_ptr, ipt)?;

    // Execute the guest program the the execute function
    // API exposed by the guest
    let opt_info = match instace.call_typed_and_get_result::<u64, _>(
        &mut (), 
        "execute", 
        (ipt_ptr, ipt.len() as u32)
    ) {
        Ok(opt_info) => opt_info,
        Err(e) => {
            if let CallError::NotEnoughGas = e {
                return Ok(ResultInfo::new(
                    Err(ResultError::InsufficientGas), 
                    WorkSize::from(gas - instace.gas())
                ))
            } else {
                return Ok(ResultInfo::new(
                    Err(ResultError::ExecutionFailed), 
                    WorkSize::from(gas - instace.gas())
                ))
            };
        }
    };

    let opt_ptr = opt_info as u32;
    let opt_len = (opt_info >> 32) as u32;

    // Get result bytes from guest
    let result = instace.read_memory(opt_ptr, opt_len)?;

    Ok(ResultInfo::new(
        Ok(result), 
        WorkSize::from(gas - instace.gas())
    ))
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::Arc, time::Duration};

    use marketplace_helpers::objects::{WU, WorkSize};
    use marketplace_primitives::{
        par_exec::{ExecuteTime, WorkIpt, work::WorkPtrIpts},
        sync_final::Block,
    };
    use marketplace_wallet::Owner;

    use crate::Stall;

    use super::execute_guest;

    fn test_workptr() -> marketplace_primitives::par_exec::WorkPtr {
        let owner = Owner::new_sig();
        let gas = WorkSize::build(WU::try_from(10_000).unwrap()).unwrap();

        marketplace_primitives::par_exec::WorkPtr::new(
            WorkIpt {
                ipt: vec![1, 2, 3],
                gas,
                stall: [9; 32],
            },
            WorkPtrIpts {
                utxos: Vec::new(),
                size: gas,
            },
            owner.as_lock(),
            *Block::genesis().header(),
            ExecuteTime::NOW,
        )
    }

    fn malformed_stall_path() -> String {
        let stall = Stall {
            blob: vec![0],
            description: "invalid test program".into(),
            gas: WorkSize::build(WU::try_from(10_000).unwrap()).unwrap(),
            version: "test".into(),
        };
        let path = std::env::temp_dir().join(format!(
            "marketplace_worker_malformed_{}.stall",
            std::process::id(),
        ));
        fs::write(&path, borsh::to_vec(&stall).unwrap()).unwrap();
        path.to_string_lossy().into_owned()
    }

    // Guest execution must reject malformed program bytes as an error, not panic.
    #[tokio::test]
    async fn malformed_program_is_reported_as_execution_error() {
        let workptr = test_workptr();

        let stall_path = malformed_stall_path();
        assert!(execute_guest(&workptr, stall_path.clone()).await.is_err());
        fs::remove_file(stall_path).ok();
    }

    // Concurrent malformed guest executions must each complete with an error without corrupting shared input.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_malformed_programs_fail_independently() {
        let workptr = Arc::new(test_workptr());
        let stall_path = malformed_stall_path();
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let workptr = Arc::clone(&workptr);
                let stall_path = stall_path.clone();
                tokio::spawn(async move {
                    execute_guest(&workptr, stall_path).await.is_err()
                })
            })
            .collect();

        for task in tasks {
            assert!(
                tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .expect("guest execution task stalled")
                    .expect("guest execution task panicked")
            );
        }
        fs::remove_file(stall_path).ok();
    }
}