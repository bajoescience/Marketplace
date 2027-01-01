use std::{path::Path};
use ant_core::data::{Client, ClientConfig};

use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::{functions, objects::{ID, StdResult, WorkSize}};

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
        // Connect to bootstrap peers
        let client_config = ClientConfig::default();
        let client = Client::connect(
            &["1.2.3.4:12000".parse()?], 
            client_config
        ).await?;

        Ok(Self { client })
    }

    /// Download the stall file from autonomi
    /// and return the file path
    pub async fn fetch_stall(&self, address: ID) -> StdResult<String> {
        let data_map = self.client.data_map_fetch(&address).await?;

        let stall_file_string = format!("guest/{}", functions::from_bytes(&address));

        let stall_file_path = Path::new(&stall_file_string);

        self.client.file_download(&data_map, stall_file_path).await?;

        Ok(stall_file_string)
    }
}

#[cfg(test)]
mod tests {
    use borsh::BorshDeserialize;
    use marketplace_helpers::objects::WU;

    use super::Stall;

    fn test_stall() -> Stall {
        Stall {
            blob: vec![0, 1, 2, 255],
            description: "test guest".into(),
            gas: marketplace_helpers::objects::WorkSize::build(
                WU::try_from(10_000).unwrap(),
            )
            .unwrap(),
            version: "test-version".into(),
        }
    }

    // A fetched stall must survive serialization with every execution field intact.
    #[test]
    fn stall_serialization_round_trip_preserves_fields() {
        let stall = test_stall();
        let bytes = borsh::to_vec(&stall).unwrap();
        let restored = Stall::try_from_slice(&bytes).unwrap();

        assert_eq!(restored.blob, stall.blob);
        assert_eq!(restored.description, stall.description);
        assert_eq!(restored.gas, stall.gas);
        assert_eq!(restored.version, stall.version);
    }

    // Malformed stored stall data must fail decoding instead of producing a partial stall.
    #[test]
    fn stall_deserialization_rejects_truncated_data() {
        assert!(Stall::try_from_slice(&[0, 0, 0]).is_err());
    }
}