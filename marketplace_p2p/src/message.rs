use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_primitives::{par_exec::{JobContract, ResultPtr, TxContract}, sync_final::{Proposal, Validated}};
use marketplace_wallet::{Key};

// Message has different variants for all types
// This includes the following
// Job: To create a new job on network,
// Result: To add job results to an existing job in network,
// Block: To add a new Block to a job in the network,
// Confirm: To confirm the chosen block.
#[derive(Debug, BorshSerialize, BorshDeserialize)]
pub enum Message {
    Job(JobContract),
    Result(ResultPtr, Key),
    Tx(TxContract),
    Proposal(Proposal),
    Validator(Validated),
}
