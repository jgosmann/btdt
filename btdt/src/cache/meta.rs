//! Serialization and deserialization of metadata for cache entries.

use crate::cache::Compression;
use crate::cache::blob_id::BlobId;
use chrono::{DateTime, Utc};
use rkyv::ser::writer::IoWriter;
use rkyv::util::Align;
use rkyv::{Archive, Serialize, rancor};
use std::error::Error;
use std::fmt::{Debug, Display, Formatter};
use std::marker::PhantomPinned;
use std::pin::Pin;
use std::ptr::NonNull;

#[derive(Archive, Clone, Debug, Serialize, PartialEq)]
#[rkyv(compare(PartialEq), attr(derive(Debug)))]
#[repr(C)]
struct MetaV1 {
    version: u16,
    blob_id: BlobId,
    latest_access: i64,
    latest_access_nsecs: u32,
}

#[derive(Archive, Clone, Debug, Serialize, PartialEq)]
#[rkyv(compare(PartialEq), attr(derive(Debug)))]
#[repr(C)]
struct MetaV2Ext {
    compression: Compression,
}

impl MetaV1 {
    pub fn new(version: u16, blob_id: BlobId, latest_access: DateTime<Utc>) -> Self {
        Self {
            version,
            blob_id,
            latest_access: latest_access.timestamp(),
            latest_access_nsecs: latest_access.timestamp_subsec_nanos(),
        }
    }
}

impl MetaV2Ext {
    pub fn new(compression: Compression) -> Self {
        Self { compression }
    }
}

const META_V1_SIZE: usize = size_of::<ArchivedMetaV1>();
const META_V2_SIZE: usize = META_V1_SIZE + size_of::<ArchivedMetaV2Ext>();

pub const META_MAX_SIZE: usize = META_V2_SIZE;

#[derive(Debug)]
pub struct Meta<T> {
    data: T,
    archive_view: NonNull<ArchivedMetaV1>,
    compression: Compression,
    _pin: PhantomPinned,
}

// safety: Send is not implemented automatically for Meta because of the NonNull field.
// However, the data is owned by the Meta struct, and thus the NonNull field cannot be aliased.
// Thus, send is safe.
unsafe impl<T: Send> Send for Meta<T> {}

impl Meta<Align<[u8; META_MAX_SIZE]>> {
    pub fn new(
        blob_id: BlobId,
        latest_access: DateTime<Utc>,
        compression: Compression,
    ) -> Pin<Box<Self>> {
        let mut data = Align([0u8; META_MAX_SIZE]);
        let writer = IoWriter::new(&mut data[..]);

        let meta = MetaV1::new(2, blob_id, latest_access);
        let meta_v2_ext = MetaV2Ext::new(compression);

        let writer = rkyv::api::high::to_bytes_in::<_, rancor::Error>(&meta, writer)
            .expect("failed to serialize meta");
        let _writer = rkyv::api::high::to_bytes_in::<_, rancor::Error>(&meta_v2_ext, writer)
            .expect("failed to serialize meta v2 extension");

        let mut boxed_meta = Box::new(Self {
            data,
            archive_view: NonNull::dangling(),
            compression,
            _pin: PhantomPinned,
        });
        // TODO access_mut?
        boxed_meta.archive_view = NonNull::from(
            rkyv::access::<ArchivedMetaV1, rancor::Error>(
                &boxed_meta.data[..size_of::<ArchivedMetaV1>()],
            )
            .unwrap(),
        );
        Box::into_pin(boxed_meta)
    }
}

impl Meta<Align<[u8; META_MAX_SIZE]>> {
    pub fn from_bytes(
        data: Align<[u8; META_MAX_SIZE]>,
    ) -> Result<Pin<Box<Self>>, DeserializationError<impl Debug>> {
        let mut boxed_meta = Box::new(Self {
            data,
            archive_view: NonNull::dangling(),
            compression: Compression::Uncompressed,
            _pin: PhantomPinned,
        });
        let meta = rkyv::access::<ArchivedMetaV1, rancor::Error>(
            &boxed_meta.data.as_mut()[..META_V1_SIZE],
        )?;
        boxed_meta.archive_view = NonNull::from(meta);
        if meta.version >= 2 {
            let meta_v2_ext = rkyv::access::<ArchivedMetaV2Ext, rancor::Error>(
                &boxed_meta.data[META_V1_SIZE..META_V2_SIZE],
            )?;
            let compression =
                rkyv::deserialize::<Compression, rancor::Error>(&meta_v2_ext.compression)?;
            boxed_meta.compression = compression;
        }
        Ok(Box::into_pin(boxed_meta))
    }

    pub fn set_latest_access(self: &mut Pin<Box<Self>>, latest_access: DateTime<Utc>) {
        // Safety: we're not moving the data out of the pin.
        let x = unsafe { self.as_mut().get_unchecked_mut() };
        // Safety: self.archive_view is always a valid pointer after initialization
        let archive_view = unsafe { x.archive_view.as_mut() };
        archive_view.latest_access = latest_access.timestamp().into();
        archive_view.latest_access_nsecs = latest_access.timestamp_subsec_nanos().into();
    }
}

impl Meta<Align<[u8; META_MAX_SIZE]>> {
    pub fn blob_id(&self) -> &BlobId {
        // Safety: self.archive_view is always a valid pointer after initialization
        let archive_view = unsafe { self.archive_view.as_ref() };
        &archive_view.blob_id
    }

    pub fn latest_access(&self) -> Result<DateTime<Utc>, DeserializationError<()>> {
        // Safety: self.archive_view is always a valid pointer after initialization
        let archive_view = unsafe { self.archive_view.as_ref() };
        DateTime::from_timestamp(
            archive_view.latest_access.to_native(),
            archive_view.latest_access_nsecs.to_native(),
        )
        .ok_or(DeserializationError::from(()))
    }

    pub fn compression(&self) -> Compression {
        self.compression
    }
}

impl AsRef<[u8]> for Meta<Align<[u8; META_MAX_SIZE]>> {
    fn as_ref(&self) -> &[u8] {
        self.data.as_ref()
    }
}

#[derive(Debug)]
pub struct DeserializationError<C: Debug> {
    _cause: C,
}

impl<C: Debug> From<C> for DeserializationError<C> {
    fn from(cause: C) -> Self {
        Self { _cause: cause }
    }
}

impl<C: Debug> Display for DeserializationError<C> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "Deserialization error")
    }
}

impl<C: Debug> Error for DeserializationError<C> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::blob_id::BLOB_ID_SIZE;
    use std::ops::{Add, Deref};

    #[test]
    fn test_meta_stores_values_passed_in_constructor() {
        let blob_id = b"0123456789012345";
        let date = DateTime::parse_from_rfc3339("2025-01-24T20:47:33.123Z")
            .unwrap()
            .to_utc();
        let meta = Meta::new(blob_id.to_owned(), date, Compression::Compressed);
        assert_eq!(meta.blob_id(), blob_id);
        assert_eq!(meta.latest_access().unwrap(), date);
        assert_eq!(meta.compression, Compression::Compressed);
    }

    #[test]
    fn test_can_set_latest_access_date() {
        let mut date = DateTime::parse_from_rfc3339("2025-01-24T20:47:33.123Z")
            .unwrap()
            .to_utc();
        let mut meta = Meta::new([0; BLOB_ID_SIZE], date, Compression::Uncompressed);
        date = date.add(chrono::Duration::days(1));
        meta.set_latest_access(date);
        assert_eq!(meta.latest_access().unwrap(), date);
    }

    #[test]
    fn test_meta_roundtrip() {
        let meta_in = Meta::new(
            [0; BLOB_ID_SIZE],
            DateTime::parse_from_rfc3339("2025-01-24T20:47:33.123Z")
                .unwrap()
                .to_utc(),
            Compression::Compressed,
        );
        let mut data = Align([0u8; META_MAX_SIZE]);
        data.copy_from_slice(meta_in.deref().as_ref());
        let meta_out = Meta::from_bytes(data).unwrap();
        assert_eq!(meta_in.blob_id(), meta_out.blob_id());
        assert_eq!(
            meta_in.latest_access().unwrap(),
            meta_out.latest_access().unwrap()
        );
        assert_eq!(meta_in.compression, meta_out.compression);
    }

    #[test]
    fn test_can_read_and_update_meta_v1() {
        let date = DateTime::parse_from_rfc3339("2025-01-24T20:47:33.123Z")
            .unwrap()
            .to_utc();
        let meta_v1 = MetaV1::new(1, [0; BLOB_ID_SIZE], date);

        let mut data = Align([0u8; META_MAX_SIZE]);
        let mut ser = rkyv::to_bytes::<rancor::Error>(&meta_v1).unwrap();
        ser.extend_from_slice(&[0]);
        data.copy_from_slice(ser.as_ref());
        let mut meta = Meta::from_bytes(data).unwrap();

        assert_eq!(meta.blob_id(), &meta_v1.blob_id);
        assert_eq!(meta.latest_access().unwrap(), date);
        assert_eq!(meta.compression, Compression::Uncompressed);

        let date = DateTime::parse_from_rfc3339("2026-01-24T20:47:33.123Z")
            .unwrap()
            .to_utc();
        meta.set_latest_access(date);
        let mut data = Align([0u8; META_MAX_SIZE]);
        data.copy_from_slice(meta.deref().as_ref());
        let meta_updated = Meta::from_bytes(data).unwrap();

        assert_eq!(meta_updated.blob_id(), &meta_v1.blob_id);
        assert_eq!(meta_updated.latest_access().unwrap(), date);
        assert_eq!(meta_updated.compression, Compression::Uncompressed);
    }

    #[test]
    fn test_meta_max_size_is_accurate() {
        let meta = Meta::new(
            [0; BLOB_ID_SIZE],
            DateTime::parse_from_rfc3339("2025-01-24T20:47:33.123Z")
                .unwrap()
                .to_utc(),
            Compression::Uncompressed,
        );
        let serialized_size = meta.deref().as_ref().len();
        assert_eq!(
            serialized_size, META_MAX_SIZE,
            "Set META_MAX_SIZE (currently {}) to {}, the correct serialized size of Meta",
            serialized_size, META_MAX_SIZE
        );
    }
}
