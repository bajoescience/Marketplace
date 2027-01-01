use std::{
    error::Error,
    fmt, format,
    iter::Sum,
    ops::{Add, Div, Mul, Sub},
    time::Duration,
    write,
};

use borsh::{BorshDeserialize, BorshSerialize};

use num_format::{Locale, ToFormattedString};

use super::functions;

/// Epoch type
pub type Epoch = u64;

/// Epoch duration time in milliseconds
pub const EPOCH_DURATION: Epoch = 1000;

/// Proposal and Validator waiting duration in milliseconds
pub const VOTER_DURATION: Epoch = 30 * 1000;

/// Expected whiteroom Size
pub const CONTRACT_WHITEROOM_SIZE: usize = (3 * 8) + 1;

/// VDF constant
pub const VDF_CONSTANT: u128 = 100;

/// time to job expiration in seconds
pub const JOB_TIMEOUT: u64 = 24 * 60 * 60;

// Define type of Work address
pub type WorkAddr = ID;

#[derive(Debug)]
pub enum ValueError {
    ExceedsMaximum,
    BelowMinimum,
}

/// # Work Units `WU`
///
/// `WU` the standard integer mesaurement in the marketplace.
///
/// ## Goldbar ()
///
/// 1 gdb = 3 * 10^15 WU
///
/// ```
/// use marketplace_helpers::objects::WU;
///
/// let one_gdb = WU::GDB();
/// ```
///
/// ## Goldcoin (gdc)
///
/// 1 gdc = 3 * 10^12 WU
///
/// ```
/// use marketplace_helpers::objects::WU;
///
/// let one_gdc = WU::GDC();
/// ```
///
/// ## Goldscent (gds)
///
/// 1 gds = 3 * 10^9 WU
///
/// ```
/// use marketplace_helpers::objects::WU;
///
/// let one_gds = WU::GDS();
/// ```

#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd)]
pub struct WU(u128);

impl WU {
    pub fn inner(&self) -> u128 {
        self.0
    }

    // WU single
    pub fn single() -> WU {
        WU(1)
    }

    pub fn ten_fold(&self) -> Self {
        Self(self.0 * 10)
    }

    // 1 goldbar
    pub fn GDB() -> Self {
        WU(3 * 10u128.pow(15))
    }

    // 1 goldcoin
    pub fn GDC() -> Self {
        WU(3 * 10u128.pow(12))
    }

    // 1 goldscent
    pub fn GDS() -> Self {
        WU(3 * 10u128.pow(9))
    }
}

// The default value of WU is 0
impl Default for WU {
    /// Returns default value 0
    ///
    /// # Example
    ///
    /// ```
    /// use marketplace_helpers::objects::WU;
    ///
    /// let x = WU::default();
    ///
    /// assert_eq!(x, WU::try_from(0).unwrap());
    /// ```

    fn default() -> Self {
        WU(0)
    }
}

impl fmt::Display for WU {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.to_formatted_string(&Locale::en))
    }
}

impl TryFrom<u128> for WU {
    type Error = ValueError;
    fn try_from(value: u128) -> Result<Self, Self::Error> {
        if value > u128::MAX {
            return Err(ValueError::ExceedsMaximum);
        }

        Ok(Self(value))
    }
}

impl Add for WU {
    type Output = WU;

    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0 + rhs.0)
    }
}

impl Sub for WU {
    type Output = WU;

    fn sub(self, rhs: Self) -> Self::Output {
        Self(self.0 - rhs.0)
    }
}

impl Mul for WU {
    type Output = WU;

    fn mul(self, rhs: Self) -> Self::Output {
        Self(self.0 * rhs.0)
    }
}

impl Div for WU {
    type Output = WU;

    fn div(self, rhs: Self) -> Self::Output {
        Self(self.0 / rhs.0)
    }
}

impl Sum for WU {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(WU::default(), |sum, val| sum + val)
    }
}

/// Genesis price
/// Change for tests 
pub const GENESIS_AMOUNT: WU = WU(3 * 10u128.pow(12));

// Job minimum work size
pub const MIN_WORK_SIZE: WU = WU(10000);

// Maximum job work size
pub const MAX_WORK_SIZE: WU = WU(3 * 10u128.pow(15));

// Default type of hash
pub type ID = [u8; 32];

// Trait that satisfies being a whiteroom member/witness
pub trait Member {
    fn id(&self) -> ID;

    fn job_id(&self) -> ID;
}

// Hash trait
pub trait IdHash: Sized {
    fn id(&self) -> ID;

    fn serialize(&self) -> Vec<u8>;

    fn from_bytes(bytes: &[u8]) -> Result<Self, std::io::Error>;
}

impl<T> IdHash for T
where
    T: BorshSerialize + BorshDeserialize,
{
    fn id(&self) -> ID {
        // Serialize message into bytes
        let bytes = borsh::to_vec(&self).expect("Job message serialization failed");

        // Hash serialized bytes and return
        functions::hash(&bytes)
    }

    /// Create block from block bytes
    fn from_bytes(bytes: &[u8]) -> Result<Self, std::io::Error> {
        borsh::from_slice(bytes)
    }

    // Serialize
    fn serialize(&self) -> Vec<u8> {
        borsh::to_vec(&self).expect("Illegal: Error Serializing Object")
    }
}

pub trait Hash {
    fn hash(&self) -> ID;
}

// Type of work
#[derive(BorshSerialize, BorshDeserialize, Debug)]
pub struct Stall {
    pub id: ID,
    pub cost: WU,
}

// Clear error message
pub type AgentResult<T> = Result<T, String>;

pub type StdResult<T> = Result<T, Box<dyn Error + 'static + Send + Sync>>;

/// VRF threshold
pub type VRF_T = ID;

// Work size
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone, Copy, PartialOrd)]
pub struct WorkSize(WU);

impl WorkSize {
    pub fn build(size: WU) -> AgentResult<Self> {
        if size < MIN_WORK_SIZE {
            return Err(format!(
                "Error: Work Size must be greater than or equal to 10000"
            ));
        } else if size > MAX_WORK_SIZE {
            return Err(format!(
                "Error: Work Size must be less than or equal to {}",
                MAX_WORK_SIZE
            ));
        } else {
            Ok(WorkSize(size))
        }
    }

    pub fn into(self) -> WU {
        self.0
    }
}

impl PartialEq for WorkSize {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Into<i64> for WorkSize {
    fn into(self) -> i64 {
        // the max worksize is not greater than 
        // the max i64 anyway.
        self.into().inner() as i64
    }
}

impl From<i64> for WorkSize {
    fn from(value: i64) -> Self {
        Self(WU(value as u128))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trying to create more than max WU
    #[test]
    #[should_panic]
    fn wu_has_max() {
        let num = 2u128.pow(128);

        WU::try_from(num).unwrap();
    }

    // Test Work size
    #[test]
    fn test_work_size() {
        let bad_size = WU::try_from(200).unwrap();
        let good_size = WU::try_from(30000).unwrap();

        assert!(WorkSize::build(bad_size).is_err());
        assert!(WorkSize::build(good_size).is_ok());
    }

    // Work-unit constants should follow the documented decimal denominations.
    #[test]
    fn work_unit_denominations_and_scaling() {
        assert_eq!(WU::GDS().inner(), 3_000_000_000);
        assert_eq!(WU::GDC().inner(), 3_000_000_000_000);
        assert_eq!(WU::GDB().inner(), 3_000_000_000_000_000);
        assert_eq!(WU::single().ten_fold().inner(), 10);
    }

    // WorkSize should include the documented minimum and maximum endpoints.
    #[test]
    fn work_size_accepts_inclusive_limits() {
        assert!(WorkSize::build(MIN_WORK_SIZE).is_ok());
        assert!(WorkSize::build(MAX_WORK_SIZE).is_ok());
    }

    // WorkSize should reject amounts exceeding its maximum.
    #[test]
    fn work_size_rejects_amount_above_maximum() {
        let too_large = WU::try_from(MAX_WORK_SIZE.inner() + 1).unwrap();

        assert!(WorkSize::build(too_large).is_err());
    }

    // WU arithmetic and display should preserve values and use grouped decimal formatting.
    #[test]
    fn work_unit_arithmetic_sum_and_display() {
        let first = WU::try_from(1_200).unwrap();
        let second = WU::try_from(300).unwrap();

        assert_eq!((first + second).inner(), 1_500);
        assert_eq!((first - second).inner(), 900);
        assert_eq!((first * second).inner(), 360_000);
        assert_eq!((first / second).inner(), 4);
        assert_eq!([first, second].into_iter().sum::<WU>().inner(), 1_500);
        assert_eq!(WU::try_from(1_234_567).unwrap().to_string(), "1,234,567");
    }
}
