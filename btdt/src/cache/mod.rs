//! A cache manages keys and associated data, and might use a storage to store that data.
//!
//! This module defines the `Cache` trait and provides implementations of it in its submodules.

use crate::error::IoPathResult;
use crate::util::close::Close;
use rkyv::{Archive, Deserialize, Serialize};
use std::io::{Read, Write};

pub mod blob_id;
pub mod cache_dispatcher;
pub mod local;
mod meta;
pub mod remote;

/// A cache manages keys and associated data.
///
/// Data can be stored under one or more keys, and retrieved by any of those keys.
/// If a key is reused, the data will be overwritten for that key.
///
/// For reading and writing data, [Cache::Reader] and [Cache::Writer] are returned, respectively.
/// This allows interacting with the data without loading the full content into memory.
/// However, as a written data must become available atomically, the `Writer` must implement
/// [Close] to finalize the write operation.
pub trait Cache {
    /// The type of reader returned by this cache.
    type Reader: Read;

    /// The type of writer returned by this cache.
    type Writer: Write + Close;

    /// Returns a reader for the data stored under the first given key found in the cache. If none
    /// of the keys is found, `Ok(None)` is returned.
    fn get<'a>(&self, keys: &[&'a str]) -> IoPathResult<Option<CacheHit<'a, Self::Reader>>>;

    /// Returns a writer for the data to be stored under all the given keys.
    ///
    /// If a key already exists, its data will be overwritten.
    ///
    /// The writer must be finalized by calling [Close::close] to make the data available
    /// atomically.
    fn set(&self, keys: &[&str], compression: Compression) -> IoPathResult<Self::Writer>;
}

/// Returned on a successful cache get operation.
pub struct CacheHit<'a, Reader: Read> {
    /// Cache key that was hit.
    pub key: &'a str,

    /// Reader for the cached data.
    pub reader: Reader,

    /// (Approximate) size of the cached data in bytes.
    pub size_hint: Option<u64>,

    /// Compression used to store the cached data.
    pub compression: Compression,
}

/// How cached data is compressed.
#[derive(Archive, Copy, Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[rkyv(compare(PartialEq), attr(derive(Debug)))]
#[repr(C)]
pub enum Compression {
    Uncompressed,
    Brotli,
    Gzip,
}

impl Compression {
    pub fn mime_structured_syntax_suffix(&self) -> &'static str {
        match self {
            Compression::Uncompressed => "",
            Compression::Brotli => "+brotli",
            Compression::Gzip => "+gzip",
        }
    }
}

impl TryFrom<&str> for Compression {
    type Error = &'static str;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "" => Ok(Compression::Uncompressed),
            "+brotli" => Ok(Compression::Brotli),
            "+gzip" => Ok(Compression::Gzip),
            _ => Err("invalid compression"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Compression;

    #[test]
    fn test_compression_structured_syntax_suffix_roundtrip() {
        for compression in [
            Compression::Uncompressed,
            Compression::Brotli,
            Compression::Gzip,
        ] {
            let suffix = compression.mime_structured_syntax_suffix();
            let parsed = Compression::try_from(suffix).unwrap();
            assert_eq!(compression, parsed);
        }
    }
}
