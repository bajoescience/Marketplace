use std::sync::Arc;
use autonomi::{Client, XorName, data::DataAddress};

use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::objects::{ID, IdHash, StdResult, WorkSize};


// Store a Guest Program data in a retreivable way
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Stall {
    pub blob: Vec<u8>,

    /// Describe what stall does
    pub description: String,

    /// Amount of gas needed to run program
    pub gas: WorkSize,

    /// Version
    pub version: String,
}

// Connects to an autonomi client and fetches
// a stall
pub struct AutonomiRunner {
    client: Client
}

impl AutonomiRunner {
    pub async fn build() -> StdResult<Self> {
        let client = Client::init().await?;

        Ok(Self { client })
    }

    pub async fn fetch_stall(&self, address: ID) -> StdResult<Stall> {
        let address = DataAddress::new(XorName(address));

        let stall_bytes = self.client
            .data_get_public(&address)
            .await?;

        let stall = Stall::from_bytes(&stall_bytes)?;

        Ok(stall)
    }
}