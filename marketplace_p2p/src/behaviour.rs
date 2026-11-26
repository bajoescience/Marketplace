use libp2p::{self, gossipsub, identify, kad, ping, swarm::NetworkBehaviour};

#[derive(NetworkBehaviour)]
pub struct MarketplaceBehaviour {
    pub gossipsub: gossipsub::Behaviour,
    pub identify: identify::Behaviour,
    pub kad: kad::Behaviour<kad::store::MemoryStore>,
    pub ping: ping::Behaviour,
}