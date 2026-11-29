use tokio::sync::mpsc;

use crate::message::{NetworkCommand, NetworkMessage};

// Channel used by core to send events
pub struct NetworkHandle {
    pub outbound: mpsc::Sender<NetworkCommand>
}

impl NetworkHandle {
    // Broadcast protocol messages
    pub async fn broadcast(&self, command: NetworkCommand) -> 
        Result<(), tokio::sync::mpsc::error::SendError<NetworkCommand>> 
    {
        self.outbound
        .send(command)
        .await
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