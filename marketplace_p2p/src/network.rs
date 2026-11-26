use std::{error::Error, format};
use futures::StreamExt;

use libp2p::{PeerId, Swarm, SwarmBuilder, gossipsub::{self, Event, ValidationMode}, identify, kad, noise, ping, swarm::SwarmEvent, yamux};
use marketplace_helpers::objects::{ID, IdHash, StdResult};

use crate::{Message, behaviour::{MarketplaceBehaviour, MarketplaceBehaviourEvent}, channel::{NetworkChannels, NetworkCommand}};

pub fn build_swarm(host: &str) -> StdResult<Swarm<MarketplaceBehaviour>> {
    let mut swarm = SwarmBuilder::with_new_identity()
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

            let kad = kad::Behaviour::new(
                peer_id, 
                kad::store::MemoryStore::new(peer_id)
            );

            let ping = ping::Behaviour::default();

            Ok::<_, Box<dyn Error + Send + Sync>>(
                MarketplaceBehaviour {
                    gossipsub,
                    identify,
                    kad,
                    ping,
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

pub struct MarketplaceNetwork {
    swarm: libp2p::Swarm<MarketplaceBehaviour>
}

impl MarketplaceNetwork {
    pub fn new(host: &str) -> StdResult<Self> {
        let mut swarm = build_swarm(host)?;

        swarm
            .behaviour_mut()
            .gossipsub
            .subscribe(&global_topic())?;

        Ok(Self {
            swarm
        })
    }

    pub async fn run(mut self, mut channels: NetworkChannels) -> StdResult<()> {
        loop {
            tokio::select! {
                event = self.swarm.select_next_some() => {
                    match event {
                        SwarmEvent::Behaviour(MarketplaceBehaviourEvent::Gossipsub(
                            Event::Message {
                                message,
                                ..
                            })
                        ) => {
                            let received: Message =
                                borsh::from_slice(&message.data)?;

                            channels.inbound.send(received).await?;
                        }

                        SwarmEvent::NewListenAddr { address, .. } => {
                            println!("Listening on {address}");
                        }

                        SwarmEvent::ConnectionEstablished {
                            peer_id, ..
                        } => {
                            println!("Connected to {peer_id}");
                        }

                        SwarmEvent::ConnectionClosed {
                            peer_id, ..
                        } => {
                            println!("Disconnected from {peer_id}");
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
                            eprintln!("No peers subscribed to global results topic");
                        },
                        Err(e) => return Err(e.into())
                    };

                // If message is a result, publish it to job topic
                if let Message::Result(result, _) = &message {
                    match self.swarm
                        .behaviour_mut()
                        .gossipsub
                        .publish(job_topic(&result.work_id()), bytes
                    ) {
                        Ok(_) => {},
                        Err(gossipsub::PublishError::NoPeersSubscribedToTopic) => {
                            eprintln!("No peers subscribed to global results topic");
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

    // A node must subscribe to the global topic to receive ordinary marketplace messages.
    #[tokio::test]
    async fn swarm_subscribes_to_global_messages() -> StdResult<()> {
        let network = MarketplaceNetwork::new("0")?;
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
        Ok(())
    }
}