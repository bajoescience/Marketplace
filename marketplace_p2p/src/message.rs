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

#[cfg(test)]
mod tests {
    use super::*;

    // Messages must survive Borsh encoding because the network transmits their serialized form.
    #[test]
    fn transaction_message_round_trips_through_borsh() {
        let message = Message::Tx(TxContract::genesis());
        let encoded = borsh::to_vec(&message).unwrap();
        let decoded = Message::try_from_slice(&encoded).unwrap();

        assert!(matches!(&decoded, Message::Tx(_)));
        assert_eq!(borsh::to_vec(&decoded).unwrap(), encoded);
    }
}
