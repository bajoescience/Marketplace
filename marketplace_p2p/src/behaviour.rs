

use libp2p::{self, gossipsub, autonat, identify, kad, ping, request_response, swarm::NetworkBehaviour};

use crate::codec::BorshCodec;

#[derive(NetworkBehaviour)]
pub struct MarketplaceBehaviour {
    pub gossipsub: gossipsub::Behaviour,
    pub identify: identify::Behaviour,
    pub kad: kad::Behaviour<kad::store::MemoryStore>,
    pub ping: ping::Behaviour,
    pub req_res: request_response::Behaviour<BorshCodec>,
    pub autonat: autonat::Behaviour,
}