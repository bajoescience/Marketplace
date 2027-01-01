use std::{collections::HashMap, eprintln, format, fs::{self, OpenOptions}, io::{Read, Write}, path::Path, println};
use futures::StreamExt;

use libp2p::{Multiaddr, PeerId, StreamProtocol, Swarm, SwarmBuilder, autonat, gossipsub::{self, Event, ValidationMode}, identify, identity::Keypair, kad, multiaddr::Protocol, noise, ping, request_response::{self, ResponseChannel}, swarm::SwarmEvent, yamux};
use marketplace_helpers::objects::{ID, IdHash, StdResult};
use tokio::sync::oneshot;

use crate::{NetworkMessage, behaviour::{MarketplaceBehaviour, MarketplaceBehaviourEvent}, channel::NetworkChannels, codec::BorshCodec, message::{NetworkCommand, NetworkRequest, NetworkResponse, ProtocolMessage}};

fn load_or_create_identity(path: impl AsRef<Path>) -> StdResult<Keypair> {
    let path = path.as_ref();

    let keypair = if path.exists() {
        // Extract keypair from file
        let mut bytes = Vec::new();
        let mut file = OpenOptions::new().read(true).open(path)?;
        file.read_to_end(&mut bytes)?;

        let kp = Keypair::from_protobuf_encoding(&bytes)?;

        // Wipe raw key bytes from memory
        bytes.clear();

        kp

    } else {
        let kp = Keypair::generate_ed25519();

        // Serialize to raw bytes
        let mut bytes = kp.to_protobuf_encoding()?;

        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);

        let mut file = options.open(path)?;
        file.write_all(&bytes)?; 

        // Wipe keypair from memory
        bytes.clear();
        kp
    };

    Ok(keypair)
}

fn build_swarm(host: &str, keypair_file_path: impl AsRef<Path>) -> StdResult<Swarm<MarketplaceBehaviour>> {
    let mut swarm = SwarmBuilder::with_existing_identity(
        load_or_create_identity(keypair_file_path)?
    )
        .with_tokio()
        .with_tcp(
            Default::default(), 
            noise::Config::new, 
            yamux::Config::default
        )?
        .with_behaviour(|key| {
            let peer_id = PeerId::from(key.public());

            let gossipsub_config = gossipsub::ConfigBuilder::default()
                .validation_mode(ValidationMode::Strict)
                .build()?;

            let gossipsub = gossipsub::Behaviour::new(
                gossipsub::MessageAuthenticity::Signed(key.clone()), 
                gossipsub_config
            )?;

            let identify = identify::Behaviour::new(
                identify::Config::new(
                    "/marketplace/1.0.0".to_string(), 
                    key.public()
                )
            );

            let kad_config = kad::Config::new(
                StreamProtocol::new("/marketplace/kad/1.0.0")
            );

            let mut kad = kad::Behaviour::with_config(
                peer_id, 
                kad::store::MemoryStore::new(peer_id),
                kad_config
            );

            // Each node participates in the DHT
            kad.set_mode(Some(kad::Mode::Server));

            let ping = ping::Behaviour::default();

            let req_res = request_response::Behaviour::with_codec(
                BorshCodec::default(), 
                [(
                    StreamProtocol::new("/marketplace/req-res"),
                    request_response::ProtocolSupport::Full
                )], 
                request_response::Config::default()
            );

            // Construct autonat
            let autonat = autonat::Behaviour::new(
                peer_id, 
                autonat::Config::default()
            );

            Ok(
                MarketplaceBehaviour {
                    gossipsub,
                    identify,
                    kad,
                    ping,
                    req_res,
                    autonat
                }
            )
        })?
        .build();

    // Marketplace address
    swarm.listen_on(
        format!("/ip4/0.0.0.0/tcp/{}", host).parse()?
        // .parse()?
    )?;

    Ok(swarm)
}

// Check if current node is a bootstrap opt
pub struct MarketplaceNetwork {
    swarm: libp2p::Swarm<MarketplaceBehaviour>,

    // Store response channel of received requests until 
    // response is handled by Core
    pending_responses: HashMap<String, ResponseChannel<NetworkResponse>>,

    // Store requests channels sent to other peers to be awaited
    pending_requests: HashMap<String, oneshot::Sender<NetworkResponse>>
}

impl MarketplaceNetwork {
    pub fn new(
        host: &str, 
        keypair_file_path: impl AsRef<Path>, 
        is_bootstrap: bool,
        bootstrap_nodes: Vec<String>,
    ) -> StdResult<Self> {
        let mut swarm = build_swarm(host, keypair_file_path)?;

        // Susbcribe to global topic to listen to messages
        swarm
            .behaviour_mut()
            .gossipsub
            .subscribe(&global_topic())?;

        let mut network = Self {
            swarm,
            pending_responses: HashMap::new(),
            pending_requests: HashMap::new(),
        };

        // Add Bootstrap peers to peers only if 
        // we are not already a bootstrap peer
        if !is_bootstrap {
            for addr in &bootstrap_nodes {
                network.add_peer(addr)?;
            }
        }

        Ok(network)
    }
}

// Getter methods
impl MarketplaceNetwork {
    pub fn address(&self) -> Vec<Multiaddr> {
        let peer_id = *self.swarm.local_peer_id();

        self.swarm
            .listeners()
            .map(|addr| {
                let mut addr = addr.clone();

                // Add peer_id to address
                addr.push(
                    Protocol::P2p(peer_id)
                );

                addr
            })
            .collect()
    }
}

impl MarketplaceNetwork {
    // Connect to a peer
    pub fn add_peer(&mut self, address: &str) -> StdResult<()> {
        let address: Multiaddr = address.parse()?;

        // Get bootstrap peerID
        let peer = address.iter().find_map(|protocol| {
            match protocol {
                Protocol::P2p(peer_id) => Some(peer_id),
                _=> None
            }
        })
        .ok_or("Peer address must include /p2p/<peer-id>")?;

        // Do not connect to ourselves
        if peer == *self.swarm.local_peer_id() {
            return Ok(());
        }

        // Seed the routing table with bootstrap node
        let result = self.swarm
            .behaviour_mut()
            .kad
            .add_address(&peer, address.clone());

        println!("Added Bootstrap peer to DHT: {result:?}\n");

        // Establish connection
        self.swarm.dial(address)?;

        match self.swarm
            .behaviour_mut()
            .kad
            .bootstrap() {
                Ok(_) => println!("Kademlia bootstrap initiated"),
                Err(e) => eprintln!("Kademlia bootstrap failed: {e}")
            }

        Ok(())
    }

    async fn swarm_event_reqres(
        &mut self,
        e: <request_response::Behaviour<BorshCodec> as ::libp2p::swarm::derive_prelude::NetworkBehaviour>::ToSwarm,
        network_channels: &NetworkChannels
    ) -> StdResult<()> {
        match e {
            request_response::Event::Message { 
                peer, 
                message, .. 
            } => {
                match message {
                    request_response::Message::Request { 
                        request, 
                        channel,
                        request_id
                    } => {
                        let req_id = request_id.to_string();

                        // Store response channel
                        self.pending_responses
                            .insert(req_id.clone(), channel);

                        // Process request and send response
                        network_channels
                            .inbound
                            .send(
                                NetworkMessage::Request { 
                                    peer: peer.to_bytes(), 
                                    req: request, 
                                    req_id
                                }
                            ).await?;
                    },

                    request_response::Message::Response { 
                        request_id, 
                        response 
                    } => {
                        // Forward response to Core.
                        if let Some(reply) = self.pending_requests.remove(&request_id.to_string()) {
                            if reply.send(response).is_err() {
                                eprintln!("Original requester is no longer waiting");
                            };
                        } else {
                            eprintln!("Error: No pending onshot channel for response");
                        };

                        println!(
                            "Received response {request_id:?} from {peer}"
                        );
                    }
                }
            },

            request_response::Event::OutboundFailure { 
                peer, 
                request_id, 
                error, 
                .. 
            } => {
                if let Some(reply) = self.pending_requests.remove(&request_id.to_string()) {
                    let _ = reply.send(NetworkResponse::ERROR);
                }

    eprintln!("Outbound request failed: {error}");
                eprintln!(
                    "Request {request_id:?} to {peer} failed: {error}"
                );
            }

            request_response::Event::InboundFailure {
                peer,
                error,
                ..
            } => {
                eprintln!("Inbound request from {peer} failed: {error}");
            }

            _ => {},
        }

        Ok(())
    }
    
    fn swarm_event_autonat(&mut self, e: autonat::Event) {
        println!("AutoNAT event: {e:?}\n");

        let autonat = &self.swarm.behaviour().autonat;

        // Check if node is behind a NAT
        println!(
            "Reachability status: {:?}\n",
            autonat.nat_status()
        );

        // How many consistent observations
        println!(
            "AutoNAT confidence: {}\n",
            autonat.confidence()
        );

        // If address is public, print it
        println!(
            "Detected public address: {:?}",
            autonat.public_address()
        );
    }

    pub async fn run(mut self, mut channels: NetworkChannels) -> StdResult<()> {
        loop {
            tokio::select! {
                event = self.swarm.select_next_some() => {
                    match event {
                        SwarmEvent::Behaviour(MarketplaceBehaviourEvent::Gossipsub(
                            Event::Message {
                                message,
                                propagation_source,
                                ..
                            })
                        ) => {
                            let received: ProtocolMessage =
                                borsh::from_slice(&message.data)?;

                            channels
                                .inbound
                                .send(
                                    NetworkMessage::Message {
                                        message: received, 
                                        peer_id: propagation_source.to_bytes(),
                                    }
                                ).await?;
                        }

                        // Handle req and res events
                        SwarmEvent::Behaviour(MarketplaceBehaviourEvent::ReqRes(event)) => {
                            self.swarm_event_reqres(event, &channels).await?
                        }

                        // Handle identify events
                        // to add to DHT
                        SwarmEvent::Behaviour(MarketplaceBehaviourEvent::Identify(
                            identify::Event::Received { peer_id, info, .. }
                        )) => {
                            println!("Identified peer: {peer_id}\n");

                            for addr in info.listen_addrs {
                                println!("Peer {peer_id} listens on {addr}\n");

                                let result = self.swarm
                                    .behaviour_mut()
                                    .kad
                                    .add_address(&peer_id, addr);

                                println!("Kadmelia address update: {result:?}\n")
                            }
                        }

                        SwarmEvent::Behaviour(
                            MarketplaceBehaviourEvent::Autonat(event)
                        ) => {
                            self.swarm_event_autonat(event)
                        }

                        SwarmEvent::NewListenAddr { address, .. } => {
                            let mut address = address;

                            address.push(
                                Protocol::P2p(*self.swarm.local_peer_id())
                            );

                            println!("Listening on {address}\n");
                        }

                        SwarmEvent::ConnectionEstablished {
                            peer_id, ..
                        } => {
                            println!("Connected to {peer_id}\n");
                        }

                        SwarmEvent::ConnectionClosed {
                            peer_id, ..
                        } => {
                            println!("Disconnected from {peer_id}\n");
                        }

                        _ => {}
                    }
                }

                command = channels.outbound.recv() => {
                    let Some(command) = command else {
                        break;
                    };

                    self.handle_command(command)?;
                }
            }
        }

        Ok(())
    }

    /// Handle commands coming from the Core
    pub fn handle_command(&mut self, command: NetworkCommand) -> StdResult<()> {
        match command {
            NetworkCommand::Broadcast(message) => {
                let bytes = message.serialize();

                // Publish messages
                match self.swarm
                    .behaviour_mut()
                    .gossipsub
                    .publish(global_topic(), bytes.clone()) {
                        Ok(_) => {},
                        Err(gossipsub::PublishError::NoPeersSubscribedToTopic) => {
                            eprintln!("No peers subscribed to global results topic\n");
                        },
                        Err(e) => return Err(e.into())
                    };

                // If message is a result, publish it to job topic
                if let ProtocolMessage::Result(result, _) = &message {
                    match self.swarm
                        .behaviour_mut()
                        .gossipsub
                        .publish(job_topic(&result.work_id()), bytes
                    ) {
                        Ok(_) => {},
                        Err(gossipsub::PublishError::NoPeersSubscribedToTopic) => {
                            eprintln!("No peers subscribed to global results topic\n");
                        },
                        Err(e) => return Err(e.into())
                    };
                }
            },
            NetworkCommand::SubscribeJobResults(job_id) => {
                self.swarm
                    .behaviour_mut()
                    .gossipsub
                    .subscribe(&job_topic(&job_id))?;
            },
            NetworkCommand::UnsubscribeJobResults(job_id) => {
                self.swarm
                    .behaviour_mut()
                    .gossipsub
                    .unsubscribe(&job_topic(&job_id));
            },
            NetworkCommand::Request { 
                request, 
                peer, 
                reply 
            } => {
                let peer_id = PeerId::from_bytes(&peer)?;

                let req_id = self.swarm
                    .behaviour_mut()
                    .req_res
                    .send_request(
                        &peer_id,
                        request
                    );

                // Add reply channel to pending requests
                // to pass response to later
                self.pending_requests.insert(req_id.to_string(), reply);
            },
            NetworkCommand::Response { req_id, res } => {
                // If channel exists, send response
                if let Some(channel) = self.pending_responses.remove(&req_id) {
                    let result = self.swarm
                        .behaviour_mut()
                        .req_res
                        .send_response(
                            channel, 
                            res
                        );
                    if let Err(_) = result {
                        eprintln!("Error: Response channel has closed\n")
                    }
                } else {
                    eprintln!("No pending response channel for request\n");
                }
            }
        }

        Ok(())
    }
}

// Main topics for marketplace messages
pub fn global_topic() -> gossipsub::IdentTopic {
    gossipsub::IdentTopic::new("marketplace/mainnet/messages")
}

pub fn job_topic(id: &ID) -> gossipsub::IdentTopic {
    gossipsub::IdentTopic::new(format!(
        "marketplace/mainnet/jobs/{}",
        hex::encode(id)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        channel,
        message::{NetworkRequest, NetworkResponse},
    };
    use std::{fs, path::PathBuf, time::Duration};

    fn test_keypair_path(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "marketplace_p2p_{name}_{}.key",
            std::process::id(),
        ));
        let _ = fs::remove_file(&path);
        path
    }

    // A node must subscribe to the global topic to receive ordinary marketplace messages.
    #[tokio::test]
    async fn swarm_subscribes_to_global_messages() -> StdResult<()> {
        let keypair_path = test_keypair_path("global_topic");
        let network = MarketplaceNetwork::new("0", &keypair_path, false, Vec::new())?;
        let global_hash = global_topic().hash();

        assert!(
            network
                .swarm
                .behaviour()
                .gossipsub
                .topics()
                .any(|topic| topic == &global_hash),
            "swarm did not subscribe to the global marketplace topic"
        );
        fs::remove_file(keypair_path).ok();
        Ok(())
    }

    // Concurrent requests to one peer must receive the response matching each request ID.
    #[test]
    fn concurrent_requests_receive_correlated_responses() -> StdResult<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_stack_size(16 * 1024 * 1024)
            .enable_all()
            .build()?;

        runtime.block_on(async {
        let requester_keypair = test_keypair_path("concurrent_requester");
        let responder_keypair = test_keypair_path("concurrent_responder");
        let mut requester =
            MarketplaceNetwork::new("0", &requester_keypair, false, Vec::new())?;
        let mut responder =
            MarketplaceNetwork::new("0", &responder_keypair, false, Vec::new())?;

        let responder_address = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let SwarmEvent::NewListenAddr { address, .. } =
                    responder.swarm.select_next_some().await
                {
                    break address;
                }
            }
        })
        .await
        .expect("responder did not start listening");
        let responder_peer = *responder.swarm.local_peer_id();
        let mut dial_address = responder_address;
        dial_address.push(libp2p::multiaddr::Protocol::P2p(responder_peer.into()));
        requester.add_peer(&dial_address.to_string())?;

        let (requester_handle, _requester_inbound, requester_channels) = channel::channels(8);
        let (responder_handle, mut responder_inbound, responder_channels) = channel::channels(8);
        let requester_task = tokio::spawn(requester.run(requester_channels));
        let responder_task = tokio::spawn(responder.run(responder_channels));

        let first_request_handle = crate::channel::NetworkHandle {
            outbound: requester_handle.outbound.clone(),
        };
        let second_request_handle = crate::channel::NetworkHandle {
            outbound: requester_handle.outbound.clone(),
        };
        let first_request = tokio::spawn(async move {
            first_request_handle
                .request(responder_peer.to_bytes(), NetworkRequest::GetBlockInfo(7))
                .await
        });
        let second_request = tokio::spawn(async move {
            second_request_handle
                .request(responder_peer.to_bytes(), NetworkRequest::GetBlock([42; 32]))
                .await
        });

        let mut requests = Vec::new();
        for _ in 0..2 {
            match tokio::time::timeout(Duration::from_secs(5), responder_inbound.recv())
                .await
                .expect("timed out waiting for an inbound request")
            {
                Some(NetworkMessage::Request { req, req_id, .. }) => {
                    requests.push((req, req_id));
                }
                other => panic!("expected inbound request, got {other:?}"),
            }
        }

        for (request, request_id) in requests.into_iter().rev() {
            let response = match request {
                NetworkRequest::GetBlockInfo(7) => NetworkResponse::NotFound,
                NetworkRequest::GetBlock(id) if id == [42; 32] => NetworkResponse::NotFound,
                other => panic!("unexpected request: {other:?}"),
            };
            responder_handle.respond(response, request_id).await?;
        }

        let results = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(first_request, second_request)
        })
        .await
        .expect("requests did not complete after responses were sent");
        assert!(matches!(
            results.0.unwrap(),
            Ok(NetworkResponse::NotFound)
        ));
        assert!(matches!(
            results.1.unwrap(),
            Ok(NetworkResponse::NotFound)
        ));

        requester_task.abort();
        responder_task.abort();
        let _ = requester_task.await;
        let _ = responder_task.await;
        fs::remove_file(requester_keypair).ok();
        fs::remove_file(responder_keypair).ok();
        Ok(())
        })
    }

    // A failed outbound request must resolve the pending caller with the error response.
    #[tokio::test]
    async fn outbound_failure_completes_request_with_error_response() -> StdResult<()> {
        let keypair_path = test_keypair_path("outbound_failure");
        let network = MarketplaceNetwork::new("0", &keypair_path, false, Vec::new())?;
        let (handle, _inbound, network_channels) = channel::channels(1);
        let network_task = tokio::spawn(network.run(network_channels));

        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            handle.request(PeerId::random().to_bytes(), NetworkRequest::GetBlockInfo(0)),
        )
        .await;

        network_task.abort();
        let _ = network_task.await;
        fs::remove_file(keypair_path).ok();

        assert!(
            matches!(outcome, Ok(Ok(NetworkResponse::ERROR))),
            "outbound request failure did not resolve with an error response"
        );
        Ok(())
    }
}