pub mod message;
pub mod behaviour;
pub mod network;
pub mod channel;
pub mod codec;

pub use self::message::{NetworkMessage, ProtocolMessage, NetworkCommand};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::NetworkResponse;

    // The crate root must re-export request, protocol, and command message types.
    #[test]
    fn public_message_types_are_available() {
        let request = message::NetworkRequest::GetLatestBlockHeader;
        let response = message::NetworkResponse::BadRequest;
        let network_message = NetworkMessage::Request {
            peer: vec![1],
            req: request,
            req_id: "request-id".into(),
        };

        assert!(matches!(network_message, NetworkMessage::Request { .. }));
        assert!(matches!(response, NetworkResponse::BadRequest));
        assert!(matches!(NetworkCommand::SubscribeJobResults([7; 32]), NetworkCommand::SubscribeJobResults(_)));
    }
}
