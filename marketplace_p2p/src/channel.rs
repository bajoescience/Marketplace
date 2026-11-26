use marketplace_helpers::objects::ID;
use tokio::sync::mpsc;

use crate::Message;

// Commands sent from core to message
pub enum NetworkCommand {
    Broadcast(Message),

    // Subsucribe to a job to listen for results
    SubscribeJobResults(ID),

    // Unsubscribe from a job
    UnsubscribeJobResults(ID)
}

// Channels used by core to send events
pub struct NetworkHandle {
    pub outbound: mpsc::Sender<NetworkCommand>
}

impl NetworkHandle {
    pub async fn broadcast(&self, message: Message) -> 
        Result<(), tokio::sync::mpsc::error::SendError<NetworkCommand>> 
    {
        self.outbound
        .send(NetworkCommand::Broadcast(message))
        .await
    }
}

// Channels owned by network side
pub struct NetworkChannels {
    pub inbound: mpsc::Sender<Message>,
    pub outbound: mpsc::Receiver<NetworkCommand>
}

// Create the two communication channels
pub fn channels(cap: usize) -> (
    NetworkHandle,
    mpsc::Receiver<Message>,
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
    use marketplace_primitives::par_exec::TxContract;

    // The channel pair must route outbound commands and inbound network messages to their consumers.
    #[tokio::test]
    async fn channels_route_messages_in_both_directions() {
        let (handle, mut core_inbound, mut network_channels) = channels(1);

        assert!(
            handle
                .broadcast(Message::Tx(TxContract::genesis()))
                .await
                .is_ok()
        );
        assert!(matches!(
            network_channels.outbound.recv().await,
            Some(NetworkCommand::Broadcast(Message::Tx(_)))
        ));

        assert!(
            network_channels
                .inbound
                .send(Message::Tx(TxContract::genesis()))
                .await
                .is_ok()
        );
        assert!(matches!(core_inbound.recv().await, Some(Message::Tx(_))));
    }
}