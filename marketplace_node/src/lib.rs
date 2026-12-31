use clap::Parser;

#[derive(Parser)]
pub struct Args {
    #[arg(short = 'H', long)]
    pub host: String,

    /// Indicates if node is a bootstrap node
    #[arg(long)]
    pub is_bootstrap: bool,

    /// Identity of Core which owns any money made by the node
    #[arg(short, long, default_value = "keys/node_wallet_keypair.bin")]
    pub core_keypair_file: String,

    /// Network identity
    #[arg(short, long, default_value = "keys/network_keypair.bin")]
    pub network_keypair_file: String,
}