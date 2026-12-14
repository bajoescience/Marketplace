use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::objects::{Epoch, ID};
use marketplace_primitives::{par_exec::{JobContract, ResultPtr, TxContract}, sync_final::{Block, BlockHeader, Proposal, Validated, blockinfo::BlockInfo}};
use marketplace_wallet::{Key};
use tokio::sync::oneshot;

// Message has different variants for all types
#[derive(Debug, BorshSerialize, BorshDeserialize)]
pub enum ProtocolMessage {
    Job(JobContract),
    Result(ResultPtr, Key),
    Tx(TxContract),
    Proposal(Proposal),
    Validator(Validated),
}

// Network requests
#[derive(Debug, BorshSerialize, BorshDeserialize)]
pub enum NetworkRequest {
    // Get proposal using block id
    GetBlock(ID),
    GetBlockInfo(Epoch),
    GetBlockHeader(Epoch),
    GetLatestBlockHeader
}

// Network Responses
#[derive(Debug, BorshSerialize, BorshDeserialize)]
pub enum NetworkResponse {
    Block(Block),
    BlockInfo(BlockInfo),
    BlockHeader(BlockHeader),
    BadRequest,
    NotFound,
    ERROR
}

// Informs a marketlace node about something
#[derive(Debug, BorshSerialize, BorshDeserialize)]
pub enum NetworkMessage {
    Message{
        message: ProtocolMessage, 
        peer_id: Vec<u8>,
    },
    Request {
        peer: Vec<u8>,
        req: NetworkRequest,
        req_id: String
    },
}

// Commands sent from core to message
#[derive(Debug)]
pub enum NetworkCommand {
    Broadcast(ProtocolMessage),

    // Subsucribe to a job to listen for results
    SubscribeJobResults(ID),

    // Unsubscribe from a job
    UnsubscribeJobResults(ID),

    Request {
        peer: Vec<u8>,
        request: NetworkRequest,

        // Reply through this channel
        reply: oneshot::Sender<NetworkResponse>,
    },

    // Only a node that received the request
    // can send a response as a network command
    Response {
        req_id: String,
        res: NetworkResponse
    }
}