pub mod proposer;
pub mod validator;

use marketplace_helpers::objects::{AgentResult, ID};
use marketplace_wallet::Lock;

use crate::sync_final::BlockHeader;

pub use self::proposer::{Proposal, Proposer};
pub use self::validator::{Validated, Validator};

pub trait Voter {
    fn owner(&self) -> Lock;

    fn get_vrf_opt(&self, seed: &[u8]) -> AgentResult<ID>;
}

#[cfg(test)]
mod tests {
}
