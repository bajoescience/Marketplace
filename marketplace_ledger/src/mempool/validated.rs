use std::{collections::HashMap};

use marketplace_helpers::objects::AgentResult;
use marketplace_primitives::{par_exec::Whiteroom, sync_final::voter::validator::ValidatedWR};
use super::WHITEROOM_MAX;

pub struct ValidatorCache {
    // Validators
    validators: Whiteroom<ValidatedWR, WHITEROOM_MAX>,

    // Validator round
    round: usize,

    // Store received validators
    // not in the same round
    // to be fetched later
    round_cache: HashMap<usize, Vec<ValidatedWR>>
}

impl ValidatorCache {
    pub fn new() -> Self {
        Self {
            validators: Whiteroom::new(),
            round: 0,
            round_cache: HashMap::new(),
        }
    }
}

// Getter methods
impl ValidatorCache {
    pub fn validators(&self) -> &Whiteroom<ValidatedWR, WHITEROOM_MAX> {
        &self.validators
    }

    pub fn round(&self) -> usize {
        self.round
    }

    pub fn is_consensus(&self) -> bool {
        self.validators.is_consensus()
    }

    pub fn can_consensus(&self) -> bool {
        self.validators.can_consensus()
    }
}

// Setter methods
impl ValidatorCache {
    /// Update the validators by 
    /// - Replacing the validator committee with a new one
    /// - Updating the validator round count by 1
    /// - populate committee with validators belonging to round stored in round cache
    pub fn update_round(&mut self) {
        // Clear validators
        self.validators = Whiteroom::new();
        self.round += 1;

        if let Some((_, round_entry)) = self.round_cache.remove_entry(&self.round) {
            // Get any validated stored for that round
            for validator in round_entry {
                self.add_validator(validator).unwrap()
            }
        };
    }

    // Add validator
    pub fn add_validator(&mut self, validator: ValidatedWR) -> AgentResult<()> {
        // Check if validator matches round
        let validator_round = validator.validated.round();

        if validator_round != self.round {
            let entry = self.round_cache
                .entry(validator_round)
                .or_insert(Vec::new());

            entry.push(validator);
        } else {
            self.validators.add_member(validator)?;
        }
        Ok(())
    }
}

