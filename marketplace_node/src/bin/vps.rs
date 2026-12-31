//! # VPS binary
//! 
//! This binary is for a standalone marketplace network runner
//! that runs on a VPS and handles bootstrap responsibilities

use clap::Parser;
use marketplace_helpers::objects::StdResult;
use marketplace_node::Args;
use marketplace_p2p::network::MarketplaceNetwork;

#[tokio::main]
async fn main() -> StdResult<()> {
    let args = Args::parse();

    // Host
    // First program input
    let host: String = args.host;

    // Second program input
    let is_bootstrap: bool = args.is_bootstrap;

    // Network identity
    // Third program input
    let network_identity_path = args.network_keypair_file;

    // Get marketplace network channels
    let (_network_handle, mut core_inbound, network_channels) = 
        marketplace_p2p::channel::channels(512);

    // Create network
    let network = MarketplaceNetwork::new(
        &host, 
        network_identity_path,
        is_bootstrap,
        vec![]
    )?;
        

    // Start network task
    let network_task = tokio::spawn(async move {
        if let Err(e) = network.run(network_channels).await {
            eprintln!("Network has stopped: {}\n", e)
        }
    });

    println!("\n The Marketplace node is now live\n");

    // Loop
    while let Some(_) = core_inbound.recv().await {}

    network_task.abort();

    let _ = network_task.await;

    Ok(())
}