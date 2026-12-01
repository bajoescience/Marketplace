use libp2p::PeerId;
use marketplace_helpers::objects::AgentResult;
use tokio::sync::{mpsc, oneshot};

use crate::{ProtocolMessage, message::{NetworkCommand, NetworkMessage, NetworkRequest, NetworkResponse}};

// Channel used by core to send events
pub struct NetworkHandle {
    pub outbound: mpsc::Sender<NetworkCommand>
}

impl NetworkHandle {
    // Broadcast protocol messages
    pub async fn broadcast(&self, message: ProtocolMessage) -> AgentResult<()> 
    {
        self.outbound
        .send(NetworkCommand::Broadcast(message))
        .await
        .map_err(|err| err.to_string())
    }

    // Request from peer and wait for a response
    pub async fn request(&self, peer: Vec<u8>, req: NetworkRequest) -> 
        AgentResult<NetworkResponse> 
    {
        // Channel to send and receive request
        let (reply_tx, reply_rx) = oneshot::channel();

        // Send request
        self.outbound
            .send(
                NetworkCommand::Request { peer, request: req, reply: reply_tx }
            ).await.map_err(|err| err.to_string())?;

        // Wait for response
        reply_rx
            .await
            .map_err(|err| err.to_string())
    }

    pub async fn respond(&self, res: NetworkResponse, req_id: String) -> AgentResult<()> {
        self
            .outbound
            .send(NetworkCommand::Response { req_id, res })
            .await
            .map_err(|err| err.to_string())
    }
}

// Channels owned by network side
pub struct NetworkChannels {
    pub inbound: mpsc::Sender<NetworkMessage>,
    pub outbound: mpsc::Receiver<NetworkCommand>
}

// Create the two communication channels
pub fn channels(cap: usize) -> (
    NetworkHandle,
    mpsc::Receiver<NetworkMessage>,
    NetworkChannels
) {
    // Outbound channel
    let (out_tx, out_rx) = mpsc::channel(cap);

    // Inbound channel
    let (in_tx, in_rx) = mpsc::channel(cap);

    (
        NetworkHandle {outbound: out_tx}, 
        in_rx, 
        NetworkChannels {inbound: in_tx, outbound: out_rx}
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // A request must complete with the response delivered through its oneshot reply channel.
    #[tokio::test]
    async fn request_returns_its_response() {
        let (handle, _core_inbound, mut network_channels) = channels(1);
        let peer = PeerId::random().to_bytes();
        let peer_clone = peer.clone();

        let request_task = tokio::spawn(async move {
            handle
                .request(peer_clone, NetworkRequest::GetBlockInfo(3))
                .await
        });

        match network_channels.outbound.recv().await {
            Some(NetworkCommand::Request {
                peer: encoded_peer,
                request: NetworkRequest::GetBlockInfo(3),
                reply,
            }) => {
                assert_eq!(encoded_peer, peer);
                reply.send(NetworkResponse::NotFound).unwrap();
            }
            _ => panic!("expected GetBlockInfo request command"),
        }

        assert!(matches!(
            request_task.await.unwrap(),
            Ok(NetworkResponse::NotFound)
        ));
    }

    // Closing the network command channel must fail a request instead of leaving it waiting.
    #[tokio::test]
    async fn request_fails_when_network_command_channel_is_closed() {
        let (handle, _core_inbound, network_channels) = channels(1);
        drop(network_channels);

        let result = handle
            .request(PeerId::random().to_bytes(), NetworkRequest::GetBlockInfo(3))
            .await;

        assert!(result.is_err());
    }
}