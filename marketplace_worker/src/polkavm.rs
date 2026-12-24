use std::{format, fs, path::Path};

use borsh::{BorshDeserialize, BorshSerialize};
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

pub async fn execute_guest(workptr: &WorkPtr, stall: Stall) -> StdResult<ResultInfo> {
    // Get inputs
    let WorkIpt { 
        ipt,  
        gas,
        ..
    } = workptr.work_ipt();
    let gas = Into::into(*gas);

    // Parse guest program
    let blob = ProgramBlob::parse(stall.blob.into())?;

    let vm_config = Config::from_env()?;
    let engine = Engine::new(&vm_config)?;

    let mut module_config = ModuleConfig::new();
    module_config.set_gas_metering(Some(GasMeteringKind::Async));

    let module = Module::from_blob(&engine, &module_config, blob)?;

    let mut linker = Linker::<()>::new();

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
    ).map_err(|err| {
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