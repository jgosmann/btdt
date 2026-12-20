use crate::cache::Compression;
use brotli::CompressorWriter;
use std::io::{BufWriter, Read, Write};

#[derive(Debug, Clone)]
pub enum CompressionSettings {
    Uncompressed,
    Brotli { q: u32, lgwin: u32 },
}

impl From<&CompressionSettings> for Compression {
    fn from(value: &CompressionSettings) -> Self {
        match value {
            CompressionSettings::Uncompressed => Compression::Uncompressed,
            CompressionSettings::Brotli { .. } => Compression::Brotli,
        }
    }
}

pub enum CompressingWriter<W: Write> {
    Uncompressed(BufWriter<W>),
    Brotli(CompressorWriter<W>),
}

impl<W: Write> CompressingWriter<W> {
    pub fn new(inner: W, settings: CompressionSettings) -> Self {
        match settings {
            CompressionSettings::Uncompressed => {
                CompressingWriter::Uncompressed(BufWriter::new(inner))
            }
            CompressionSettings::Brotli { q, lgwin } => {
                CompressingWriter::Brotli(CompressorWriter::new(inner, 256 * 1024, q, lgwin))
            }
        }
    }

    pub fn into_inner(self) -> Result<W, IntoInnerError<Self>> {
        Ok(match self {
            CompressingWriter::Uncompressed(writer) => writer.into_inner().map_err(|err| {
                let (err, writer) = err.into_parts();
                IntoInnerError::new(CompressingWriter::Uncompressed(writer), err)
            })?,
            CompressingWriter::Brotli(writer) => writer.into_inner(),
        })
    }
}

impl<W: Write> Write for CompressingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            CompressingWriter::Uncompressed(writer) => writer.write(buf),
            CompressingWriter::Brotli(writer) => writer.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            CompressingWriter::Uncompressed(writer) => writer.flush(),
            CompressingWriter::Brotli(writer) => writer.flush(),
        }
    }
}

pub enum DecompressingReader<R: Read> {
    Uncompressed(R),
    Brotli(brotli::Decompressor<R>),
}

impl<R: Read> DecompressingReader<R> {
    pub fn new(inner: R, compression: Compression) -> Self {
        match compression {
            Compression::Uncompressed => DecompressingReader::Uncompressed(inner),
            Compression::Brotli => {
                DecompressingReader::Brotli(brotli::Decompressor::new(inner, 256 * 1024))
            }
        }
    }
}

impl<R: Read> Read for DecompressingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            DecompressingReader::Uncompressed(reader) => reader.read(buf),
            DecompressingReader::Brotli(reader) => reader.read(buf),
        }
    }
}

#[derive(Debug)]
pub struct IntoInnerError<W>(W, std::io::Error);

impl<W> IntoInnerError<W> {
    fn new(writer: W, error: std::io::Error) -> Self {
        Self(writer, error)
    }

    pub fn error(&self) -> &std::io::Error {
        &self.1
    }

    pub fn into_inner(self) -> W {
        self.0
    }

    pub fn into_error(self) -> std::io::Error {
        self.1
    }

    pub fn into_parts(self) -> (std::io::Error, W) {
        (self.1, self.0)
    }
}

impl<W> std::fmt::Display for IntoInnerError<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error().fmt(f)
    }
}

impl<W: std::fmt::Debug> std::error::Error for IntoInnerError<W> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::io::Write;

    #[test]
    fn test_uncompressed_roundtrip() {
        let data = b"Hello, world!";
        let mut compressed = Vec::new();
        {
            let mut writer =
                CompressingWriter::new(&mut compressed, CompressionSettings::Uncompressed);
            writer.write_all(data).unwrap();
            writer.flush().unwrap();
        }
        let mut decompressed = Vec::new();
        {
            let mut reader =
                super::DecompressingReader::new(&compressed[..], Compression::Uncompressed);
            reader.read_to_end(&mut decompressed).unwrap();
        }
        assert_eq!(data, &decompressed[..]);
    }

    #[test]
    fn test_brotli_roundtrip() {
        let data = b"Hello, world!";
        let mut compressed = Vec::new();
        {
            let mut writer = CompressingWriter::new(
                &mut compressed,
                CompressionSettings::Brotli { q: 11, lgwin: 24 },
            );
            writer.write_all(data).unwrap();
            writer.flush().unwrap();
        }
        let mut decompressed = Vec::new();
        {
            let mut reader = super::DecompressingReader::new(&compressed[..], Compression::Brotli);
            reader.read_to_end(&mut decompressed).unwrap();
        }
        assert_ne!(data, &compressed[..]); // Ensure that the data was actually compressed
        assert_eq!(data, &decompressed[..]);
    }
}
