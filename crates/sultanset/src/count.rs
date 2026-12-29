use crate::{Domain, Error};
use num_bigint::BigUint;
use std::fmt;

/// Unsigned cardinality or endpoint. Operations check it against the declared
/// domain, whose inclusive upper endpoint may require 1,025 bits.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Count(pub(crate) BigUint);

impl From<u64> for Count {
    fn from(value: u64) -> Self {
        Self(value.into())
    }
}

impl Count {
    /// Construct an exact count, including sums wider than a single u64.
    /// Like `Count::from(u64)`, this does not impose a domain limit.
    pub fn from_u128(value: u128) -> Self {
        Self(value.into())
    }

    /// Read an unsigned big-endian endpoint up to the inclusive domain length.
    pub fn from_be_bytes(domain: Domain, bytes: &[u8]) -> Result<Self, Error> {
        Self::checked(domain, BigUint::from_bytes_be(bytes))
    }

    /// The numeric value of a key already checked against its domain.
    pub(crate) fn from_key(key: &[u8]) -> Self {
        Self(BigUint::from_bytes_be(key))
    }

    pub(crate) fn checked(domain: Domain, value: BigUint) -> Result<Self, Error> {
        if value > domain.length().0 {
            return Err(Error::CountOutOfRange);
        }
        Ok(Self(value))
    }

    /// Encode the unsigned value in big-endian order. Zero occupies one byte.
    pub fn to_be_bytes(&self) -> Vec<u8> {
        self.0.to_bytes_be()
    }

    pub(crate) fn key(&self, len: usize) -> Vec<u8> {
        let bytes = self.to_be_bytes();
        let mut key = vec![0; len];
        key[len - bytes.len()..].copy_from_slice(&bytes);
        key
    }

    /// Convert to a 64-bit unsigned integer, returning [`Error::CountOverflow`] on overflow.
    pub fn try_u64(&self) -> Result<u64, Error> {
        u64::try_from(&self.0).map_err(|_| Error::CountOverflow)
    }

    /// Convert to a native index, returning [`Error::CountOverflow`] on overflow.
    pub fn try_usize(&self) -> Result<usize, Error> {
        usize::try_from(&self.0).map_err(|_| Error::CountOverflow)
    }
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}
