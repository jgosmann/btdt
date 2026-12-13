//! A cache dispatcher to dispatch to different cache implementations.

use crate::cache::local::LocalCache;
use crate::cache::remote::RemoteCache;
use crate::cache::{Cache, CacheHit, Compression};
use crate::error::IoPathResult;
use crate::storage::filesystem::FilesystemStorage;
use crate::storage::in_memory::InMemoryStorage;
use crate::util::close::Close;
use std::io;
use std::io::{Read, Write};

/// A cache dispatcher allows to dispatch to different cache implementations using a common type.
pub enum CacheDispatcher {
    /// Dispatches to a local cache with in-memory storage.
    InMemory(LocalCache<InMemoryStorage>),
    /// Dispatches to a local cache with filesystem storage.
    Filesystem(LocalCache<FilesystemStorage>),
    /// Dispatches to a remote cache.
    Remote(Box<RemoteCache>),
}

impl Cache for CacheDispatcher {
    type Reader = Box<dyn Read + Send>;
    type Writer = CacheWriter;

    fn get<'a>(&self, keys: &[&'a str]) -> IoPathResult<Option<CacheHit<'a, Self::Reader>>> {
        Ok(match self {
            Self::InMemory(cache) => cache.get(keys)?.map(
                |CacheHit {
                     key,
                     reader,
                     size_hint,
                     compression,
                 }| CacheHit {
                    key,
                    reader: Box::new(reader) as Box<dyn Read + Send>,
                    size_hint,
                    compression,
                },
            ),
            Self::Filesystem(cache) => cache.get(keys)?.map(
                |CacheHit {
                     key,
                     reader,
                     size_hint,
                     compression,
                 }| CacheHit {
                    key,
                    reader: Box::new(reader) as Box<dyn Read + Send>,
                    size_hint,
                    compression,
                },
            ),
            CacheDispatcher::Remote(cache) => cache.get(keys)?.map(
                |CacheHit {
                     key,
                     reader,
                     size_hint,
                     compression,
                 }| CacheHit {
                    key,
                    reader: Box::new(reader) as Box<dyn Read + Send>,
                    size_hint,
                    compression,
                },
            ),
        })
    }

    fn set(&self, keys: &[&str], compression: Compression) -> IoPathResult<Self::Writer> {
        match self {
            Self::InMemory(cache) => cache.set(keys, compression).map(CacheWriter::InMemory),
            Self::Filesystem(cache) => cache.set(keys, compression).map(CacheWriter::Filesystem),
            CacheDispatcher::Remote(cache) => cache.set(keys, compression).map(CacheWriter::Remote),
        }
    }
}

/// Writer returned by the [CacheDispatcher].
pub enum CacheWriter {
    InMemory(<LocalCache<InMemoryStorage> as Cache>::Writer),
    Filesystem(<LocalCache<FilesystemStorage> as Cache>::Writer),
    Remote(<RemoteCache as Cache>::Writer),
}

impl Write for CacheWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::InMemory(writer) => writer.write(buf),
            Self::Filesystem(writer) => writer.write(buf),
            CacheWriter::Remote(writer) => writer.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::InMemory(writer) => writer.flush(),
            Self::Filesystem(writer) => writer.flush(),
            CacheWriter::Remote(writer) => writer.flush(),
        }
    }
}

impl Close for CacheWriter {
    fn close(self) -> io::Result<()> {
        match self {
            Self::InMemory(writer) => writer.close(),
            Self::Filesystem(writer) => writer.close(),
            CacheWriter::Remote(writer) => writer.close(),
        }
    }
}
