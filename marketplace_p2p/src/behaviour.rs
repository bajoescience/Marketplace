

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

#[cfg(test)]
mod tests {
    use super::MarketplaceBehaviour;
    use libp2p::swarm::NetworkBehaviour;

    // The combined marketplace behaviour must remain a valid libp2p NetworkBehaviour type.
    #[test]
    fn marketplace_behaviour_type_is_available() {
        fn assert_network_behaviour<T: NetworkBehaviour>() {}
        assert_network_behaviour::<MarketplaceBehaviour>();
    }
}