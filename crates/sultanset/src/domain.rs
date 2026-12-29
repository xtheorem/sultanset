use crate::{Count, Error};
use num_bigint::BigUint;
use std::ops::Range;

/// Unsigned addresses in [0, length). Width determines the encoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Domain {
    width: usize,
    // Full length is the only endpoint that needs an extra bit. Canonicalize
    // it to None. Fixed storage keeps domains Copy and lookups allocation-free.
    end: Option<[u8; 128]>,
}

impl Domain {
    /// Use all 2^width addresses at a width of 1 through 1,024 bits.
    pub fn new(width: usize) -> Result<Self, Error> {
        if !(1..=1024).contains(&width) {
            return Err(Error::InvalidWidth);
        }
        Ok(Self { width, end: None })
    }

    /// Declare a possibly empty prefix of the full-width universe.
    pub fn with_len(width: usize, length: impl Into<Count>) -> Result<Self, Error> {
        let mut domain = Self::new(width)?;
        let length = length.into();
        let full = domain.length();
        if length > full {
            return Err(Error::CountOutOfRange);
        }
        if length < full {
            let bytes = length.to_be_bytes();
            let mut end = [0; 128];
            end[128 - bytes.len()..].copy_from_slice(&bytes);
            domain.end = Some(end);
        }
        Ok(domain)
    }

    /// Number of available addresses, also the exclusive upper endpoint.
    pub fn length(&self) -> Count {
        Count(match &self.end {
            Some(end) => BigUint::from_bytes_be(end),
            None => BigUint::from(1u8) << self.width,
        })
    }

    /// Half-open range spanning every address in this domain.
    pub fn all(&self) -> Range<Count> {
        Count::from(0)..self.length()
    }

    pub(crate) fn full_width(&self) -> bool {
        self.end.is_none()
    }

    /// Number of live bits in each address.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Key length in bytes, including high padding.
    pub fn byte_len(&self) -> usize {
        self.width.div_ceil(8)
    }

    /// Borrow an unsigned, right-aligned, fixed-width big-endian key.
    pub fn address(self, bytes: &[u8]) -> Result<Address<'_>, Error> {
        self.check(bytes)?;
        Ok(Address {
            domain: self,
            bytes,
        })
    }

    pub(crate) fn check(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() != self.byte_len() {
            return Err(Error::WrongLength);
        }
        let padding = 8 * bytes.len() - self.width();
        if padding != 0 && bytes[0] > u8::MAX >> padding {
            return Err(Error::NonzeroPadding);
        }
        if let Some(end) = &self.end
            && bytes >= &end[128 - bytes.len()..]
        {
            return Err(Error::OutOfDomain);
        }
        Ok(())
    }

    pub(crate) fn validate<K: AsRef<[u8]>>(self, keys: &[K]) -> Result<Vec<&[u8]>, Error> {
        let mut checked = Vec::new();
        checked
            .try_reserve_exact(keys.len())
            .map_err(|_| Error::Capacity)?;
        for key in keys {
            let bytes = key.as_ref();
            self.check(bytes)?;
            checked.push(bytes);
        }
        Ok(checked)
    }
}

/// A checked key retains its logical width, even when two widths share a byte length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address<'a> {
    domain: Domain,
    bytes: &'a [u8],
}

impl<'a> Address<'a> {
    /// Domain against which the address was validated.
    pub fn domain(self) -> Domain {
        self.domain
    }

    /// Borrow the original fixed-width big-endian key.
    pub fn as_bytes(self) -> &'a [u8] {
        self.bytes
    }

    /// Return the next key or [`Error::AddressOverflow`] at the last address.
    pub fn successor_bytes(self) -> Result<Vec<u8>, Error> {
        let mut next = self.bytes.to_vec();
        for byte in next.iter_mut().rev() {
            let (value, carry) = byte.overflowing_add(1);
            *byte = value;
            if !carry {
                self.domain
                    .address(&next)
                    .map_err(|_| Error::AddressOverflow)?;
                return Ok(next);
            }
        }
        Err(Error::AddressOverflow)
    }
}
