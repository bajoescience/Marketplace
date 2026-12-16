pub mod proposer;
pub mod validator;

use marketplace_helpers::objects::{AgentResult, ID};
use marketplace_wallet::Lock;
use marketplace_wallet::voting::Role;

pub use self::proposer::{Proposal, Proposer};
pub use self::validator::{Validated, Validator};

pub trait Voter {
    fn owner(&self) -> Lock;

    fn get_vrf_opt(&self, seed: &[u8]) -> AgentResult<ID>;

    // Describes how many rounds of voter has passed
    fn role(&self) -> Role;
}

#[cfg(test)]
mod tests {
}
