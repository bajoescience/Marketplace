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

#[cfg(test)]
mod tests {
    use borsh::BorshDeserialize;

    use super::*;

    // NetworkRequest variants must survive a Borsh round trip without changing IDs or indices.
    #[test]
    fn network_request_serialization_round_trip() {
        let requests = [
            NetworkRequest::GetBlock([1; 32]),
            NetworkRequest::GetBlockInfo(7),
            NetworkRequest::GetBlockHeader(8),
            NetworkRequest::GetLatestBlockHeader,
        ];

        for request in requests {
            let bytes = borsh::to_vec(&request).unwrap();
            let restored = NetworkRequest::try_from_slice(&bytes).unwrap();
            assert_eq!(
                std::mem::discriminant(&restored),
                std::mem::discriminant(&request),
            );
        }
    }

    // NetworkMessage request data must retain peer, request ID, and request payload.
    #[test]
    fn network_message_request_round_trip() {
        let message = NetworkMessage::Request {
            peer: vec![3, 2, 1],
            req: NetworkRequest::GetBlockInfo(12),
            req_id: "request-12".into(),
        };
        let bytes = borsh::to_vec(&message).unwrap();
        let restored = NetworkMessage::try_from_slice(&bytes).unwrap();

        assert!(matches!(
            restored,
            NetworkMessage::Request {
                peer,
                req: NetworkRequest::GetBlockInfo(12),
                req_id,
            } if peer == vec![3, 2, 1] && req_id == "request-12"
        ));
    }
}