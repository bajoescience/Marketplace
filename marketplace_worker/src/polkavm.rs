use std::{format, fs, path::Path};

use marketplace_helpers::objects::StdResult;
use marketplace_primitives::par_exec::{WorkIpt, WorkPtr};
use polkavm::{CallError, Config, Engine, GasMeteringKind, Linker, Module, ModuleConfig, ProgramBlob};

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

fn handle_call_error(call_err: CallError) -> String {
    match call_err {
        CallError::NotEnoughGas => { 
            format!("Not enough gas")
        },
        _ => format!("Error ")
    }
}

pub fn execute_guest(guest_path: impl AsRef<Path>, workptr: WorkPtr) -> StdResult<()> {
    // Get inputs
    let WorkIpt { 
        ipt, 
        stall, 
        gas
    } = workptr.work_ipt();

    // Parse guest program
    let raw_blob = fs::read(guest_path)?;
    let blob = ProgramBlob::parse(raw_blob.into())?;

    let vm_config = Config::from_env()?;
    let engine = Engine::new(&vm_config)?;

    let mut module_config = ModuleConfig::new();
    module_config.set_gas_metering(Some(GasMeteringKind::Async));

    let module = Module::from_blob(&engine, &module_config, blob)?;

    let mut linker = Linker::<()>::new();

    // Instantiate the module
    let instance_pre = linker.instantiate_pre(&module)?;

    let mut instace = instance_pre.instantiate()?;
    instace.set_gas(Into::into(*gas));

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
    let opt_info = instace.call_typed_and_get_result::<u64, _>(
        &mut (), 
        "execute", 
        (ipt_ptr, ipt.len() as u32)
    ).map_err(|err| {
        handle_call_error(err)
    })?;

    let opt_ptr = opt_info as u32;
    let opt_len = (opt_info >> 32) as u32;

    let result = instace.read_memory(opt_ptr, opt_len)?;

    // Get remianing gas if any
    let spent_gas = instace.gas();

    Ok(())
}