use std::{collections::HashMap, format};

use arrayvec::ArrayVec;
use borsh::{BorshDeserialize, BorshSerialize};
use marketplace_helpers::{
    functions,
    objects::{AgentResult, ID},
};

// Consensus trait to prove what it means
// for a whiteroom to agree
pub trait WRVote: PartialEq {
    fn as_vote(&self) -> ID;

    // Number of votes self owns
    fn votes(&self) -> usize;
}

#[derive(BorshSerialize, BorshDeserialize, Debug, Clone)]
pub struct Whiteroom<T, const MAX: usize>
where
    T: WRVote + BorshSerialize + BorshDeserialize,
{
    list: ArrayVec<T, MAX>,

    // A voter may weigh more than one votes, so that has to be taken into account
    votes: HashMap<ID, usize>,

    // Expected Whiteroom size (usually 25)
    expected: usize,
}

impl<T, const MAX: usize> Whiteroom<T, MAX>
where
    T: WRVote + BorshSerialize + BorshDeserialize,
{
    /// Initialize
    pub fn new() -> Whiteroom<T, MAX> {
        Self {
            list: ArrayVec::new(),

            // Each
            votes: HashMap::new(),
            expected: functions::expected_wr_from_max(MAX),
        }
    }

    /// Create an instance from bytes
    pub fn from(bytes: &[u8]) -> Result<Self, std::io::Error> {
        borsh::from_slice(bytes)
    }

    /// Serialize whiteroom
    pub fn serialize(&self) -> Vec<u8> {
        borsh::to_vec(&self).expect("Illegal: Error Serializing Whiteroom")
    }
}

// Getter methods
impl<T, const MAX: usize> Whiteroom<T, MAX>
where
    T: WRVote + BorshSerialize + BorshDeserialize,
{
    /// Check if whiteroom is full
    /// by amount of votes, not amount of individual whiteroom members
    ///
    /// This means if the members contribute varying amount of votes, the whiteroom can
    /// be full before it reaches maximum voter capacity
    ///
    /// Although once capacity is reached, then the whiteroom is always full
    pub fn is_full(&self) -> bool {
        self.list.is_full() || (self.len() >= self.list.capacity())
    }
    // Whiteroom member count
    pub fn len(&self) -> usize {
        self.members().map(|voter| voter.votes()).sum()
    }

    // Whiteroom members
    pub fn members(&self) -> impl Iterator<Item = &T> {
        self.list.iter()
    }

    // Owned whiteroom members
    pub fn owned_members(&mut self) -> impl Iterator<Item = T> {
        self.list.drain(..)
    }

    // Gwt winning members
    pub fn winners(&self) -> impl Iterator<Item = &T> {
        self.members().filter(|member| {
            if let Some(winning_vote) = self.winning_vote() {
                member.as_vote() == *winning_vote.0
            } else {
                false
            }
        })
    }

    // Checks if current members have reached consensus
    pub fn is_consensus(&self) -> bool {
        // Expected whiteroom size
        let exp_size = self.expected;

        // Check if winning vote has greater count than threshold
        if let Some(winner) = self.winning_vote() {
            if *winner.1 >= functions::bft_thresh(exp_size) {
                return true;
            }
        }

        false
    }

    /// Check if consensus is still possible
    ///
    /// returns true if possible
    ///
    /// and false if not possible
    pub fn can_consensus(&self) -> bool {
        // Whiteroom can only reach consensus when less than 2
        // results reach effective threshold which is 1 / 3
        // of nodes
        let exp_size = self.expected;

        let effective_thresh = exp_size - functions::bft_thresh(exp_size);

        let count = self
            .votes
            .iter()
            .filter(|&(_, vote)| *vote > effective_thresh)
            .count();

        if count < 2 { true } else { false }
    }

    // Get winning votes
    pub fn winning_vote(&self) -> Option<(&ID, &usize)> {
        self.votes.iter().max_by_key(|&(_, vote)| *vote)
    }
}

// Setter methods
impl<T, const MAX: usize> Whiteroom<T, MAX>
where
    T: WRVote + BorshSerialize + BorshDeserialize,
{
    // Add a new whiteroom member
    pub fn add_member(&mut self, member: T) -> AgentResult<usize> {
        if self.list.is_full() {
            return Err(format!("Error: Whiteroom is already full"));
        }

        // Ensure no duplicates
        if self.list.contains(&member) {
            return Err(format!("Error: Duplicate Whiterooom Member"));
        }

        // Increase whiteroom member vote's count
        *self.votes.entry(member.as_vote()).or_insert(0) += member.votes();

        self.list.push(member);
        Ok(self.len())
    }
}

#[cfg(test)]
mod tests {
    use std::assert_eq;

    use super::*;
    use marketplace_helpers::objects::CONTRACT_WHITEROOM_SIZE;

    const MAX: usize = functions::max_wr_size_from_expected(CONTRACT_WHITEROOM_SIZE);

    #[derive(PartialEq, BorshDeserialize, BorshSerialize)]
    // (number, vote)
    pub struct TestMember(u8, ID);

    impl WRVote for TestMember {
        fn as_vote(&self) -> ID {
            self.1
        }

        fn votes(&self) -> usize {
            1
        }
    }

    // Add a member to a whiteroom
    #[test]
    fn add_member_whiteroom() -> AgentResult<()> {
        let member = TestMember(0, functions::dum_bytes());

        let mut whiteroom = Whiteroom::<_, MAX>::new();

        whiteroom.add_member(member)?;

        assert_eq!(whiteroom.len(), 1);
        Ok(())
    }

    // Add duplicate members should fail
    #[test]
    fn add_dup_member_whiteroom() -> AgentResult<()> {
        // Duplicate members
        let member0 = TestMember(0, functions::dum_bytes());

        let member = TestMember(0, functions::dum_bytes());

        let mut whiteroom = Whiteroom::<_, MAX>::new();

        whiteroom.add_member(member0)?;

        let err = whiteroom.add_member(member).unwrap_err();

        assert_eq!(err, "Error: Duplicate Whiterooom Member");
        Ok(())
    }

    // Test whiteroom consensus should work
    #[test]
    fn is_consensus_whiteroom() -> AgentResult<()> {
        let mut wr = Whiteroom::<_, MAX>::new();
        let expected = functions::expected_wr_from_max(MAX);
        let threshold = functions::bft_thresh(expected);

        // A vote below the current BFT threshold must not be treated as consensus.
        for i in 0..threshold - 1 {
            let member = TestMember(u8::try_from(i).unwrap(), [0; 32]);
            wr.add_member(member)?;
        }
        assert!(!wr.is_consensus());

        // Reaching the threshold should make the shared vote consensual.
        for i in threshold - 1..threshold {
            let member = TestMember(u8::try_from(i).unwrap(), [0; 32]);
            wr.add_member(member)?;
        }
        assert!(wr.is_consensus());

        Ok(())
    }

    // Test whiteroom non-consensus should fail
    #[test]
    fn is_non_consensus_whiteroom() -> AgentResult<()> {
        let mut wr = Whiteroom::<_, MAX>::new();
        let expected = functions::expected_wr_from_max(MAX);
        let effective_threshold = expected - functions::bft_thresh(expected);
        let votes_per_split = effective_threshold + 1;

        // Two disagreeing votes above the effective threshold make consensus impossible.
        for i in 0..votes_per_split {
            let member = TestMember(u8::try_from(i).unwrap(), [0; 32]);
            wr.add_member(member)?;
        }

        for i in votes_per_split..votes_per_split * 2 {
            let member = TestMember(u8::try_from(i).unwrap(), [5; 32]);
            wr.add_member(member)?;
        }

        assert_eq!(*wr.winning_vote().unwrap().1, votes_per_split);
        assert!(!wr.is_consensus());
        assert!(!wr.can_consensus());
        Ok(())
    }
}
