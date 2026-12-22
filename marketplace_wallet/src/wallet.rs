use std::{
    error::Error, format, fs::File, io::{Read, Write}, path::Path,
};

use marketplace_helpers::objects::{AgentResult, StdResult};
use rand::rngs::OsRng;

use schnorrkel::{KEYPAIR_LENGTH, Keypair, SecretKey, derive::{ChainCode, Derivation}};

use crate::{
    helpers::{
        functions,
        objects::{Hash, ID},
    },
    owner::Key,
};

/// # Wallet
///
/// `Wallet` is a single cryptographic key pair
#[derive(Clone)]
pub struct Wallet {
    key: Keypair,
}

impl Wallet {
    /// Create a new Wallet by
    /// initializing a new assymetric key pair
    pub fn new() -> Self {
        let keypair = Keypair::generate_with(OsRng);

        Self { key: keypair }
    }

    /// Create a new wallet and add it to a file
    /// named `keypair.bin`
    ///
    /// **NOTE: Never Expose Your keypair File That Contains Your Private Key.**
    pub fn new_keypair_file(path: impl AsRef<Path>) -> StdResult<Self> {
        let wallet = Wallet::new();

        // Serialize to raw bytes (secret key + public key)
        let mut bytes = wallet.keypair().to_bytes().to_vec();

        let mut file = File::create(path)?;
        file.write_all(&bytes)?;

        bytes.clear();

        Ok(wallet)
    }

    /// Build wallet from keypair file
    pub fn keypair_from_file(path: impl AsRef<Path>) -> StdResult<Self> {
        let mut file = File::open(path)?;
        let mut bytes = Vec::new();

        file.read_to_end(&mut bytes)?;

        // Get keypair
        let keypair = Keypair::from_bytes(&bytes).map_err(|err| err.to_string())?;
        bytes.clear();

        Ok(Self { key: keypair })
    }

    /// Load or Create a new wallet using a file path
    pub fn load_or_create_wallet(path: impl AsRef<Path>) -> StdResult<Self> {
        let path = path.as_ref();

        if path.exists() {
            Self::keypair_from_file(path)
        } else {
            Self::new_keypair_file(path)
        }
    }

    /// Create a new wallet with an existing private key
    pub fn build_from(keypair_byte: &[u8; KEYPAIR_LENGTH]) -> AgentResult<Self> {
        let Ok(signing_key) = Keypair::from_bytes(keypair_byte) else {
            return Err(format!("Error: Couldn't convert keypair bytes to Wallet"));
        };

        Ok(Self { key: signing_key })
    }

    /// Get Key pair
    pub fn keypair(&self) -> &Keypair {
        &self.key
    }

    /// Get secret key
    pub fn secret(&self) -> &SecretKey {
        &self.key.secret
    }

    /// Generate child public key using root keypair
    pub fn child_keypair(&self, seed: &[u8]) -> Self {
        let root_kp = self.keypair();

        let (child_secret, _) = root_kp
            .secret
            .hard_derive_mini_secret_key(None, seed);

        let child_kp = child_secret.expand_to_keypair(schnorrkel::ExpansionMode::Uniform);

        Wallet { key: child_kp }

    }

    /// Sign a message
    pub fn sign(&self, msg: &[u8]) -> Key {
        // TODO: Optionally pad message hash
        let context = schnorrkel::signing_context(b"");
        let sig = self.key.sign(context.bytes(msg));

        // Public key
        let pub_key = self.pubkey_bytes();

        // object to verify message
        Key::SIG(sig.to_bytes(), pub_key)
    }

    /// Public key
    pub fn pubkey_bytes(&self) -> ID {
        self.key.public.to_bytes()
    }

    // Get wallet address by hashing public key
    // and adding a checksum
    pub fn address(&self) -> Vec<u8> {
        let addr = self.hash();

        // Get checksum by hashing address
        // and taking first 4 bytes
        functions::generate_address_and_checksum(&addr)
    }
}

// TODO: Create Wallet address by hashing public key
// and adding a checksum.
impl Hash for Wallet {
    fn hash(&self) -> ID {
        let pub_key = self.pubkey_bytes();
        functions::hash(&pub_key)
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_eq, error::Error, panic};

    use schnorrkel::{PublicKey, Signature};

    use super::*;

    // Initialize new message
    fn message() -> ID {
        [67u8; 32]
    }

    // Signing a message with a wallet should produce a signature verifiable by its public key.
    #[test]
    fn sign_using_wallet() -> Result<(), Box<dyn Error + 'static>> {
        let wallet = Wallet::new();

        // Sign message
        let Key::SIG(sig, pubkey) = wallet.sign(&message()) else {
            panic!("Error Signing message");
        };

        let sig = Signature::from_bytes(&sig).unwrap();

        // Confirm signature
        let verifying_key = PublicKey::from_bytes(&pubkey).unwrap();

        let ctx = schnorrkel::signing_context(b"");
        assert!(verifying_key.verify(ctx.bytes(&message()), &sig).is_ok());

        Ok(())
    }

    // Rebuilding a wallet from its serialized keypair should preserve its public identity.
    #[test]
    fn build_from_keypair_preserves_public_key() -> AgentResult<()> {
        let wallet = Wallet::new();
        let keypair_bytes = wallet.keypair().to_bytes();

        let restored = Wallet::build_from(&keypair_bytes)?;

        assert_eq!(restored.pubkey_bytes(), wallet.pubkey_bytes());
        assert_eq!(restored.hash(), wallet.hash());
        Ok(())
    }

    // Wallet addresses should contain the public-key hash followed by a four-byte checksum.
    #[test]
    fn address_contains_hash_and_checksum() {
        let wallet = Wallet::new();
        let address = wallet.address();

        assert_eq!(address.len(), 36);
        assert_eq!(&address[..32], &wallet.hash());
    }
}
