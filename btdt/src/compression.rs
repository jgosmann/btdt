use crate::cache::Compression;
use brotli::CompressorWriter;
use flate2::write::GzEncoder;
use std::collections::HashMap;
use std::error::Error;
use std::fmt::{Display, Formatter};
use std::io::{BufWriter, Read, Write};
use std::str::FromStr;

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CompressionSettings {
    Uncompressed,
    Brotli { q: u32, lgwin: u32 },
    Gzip { level: flate2::Compression },
}

impl From<&CompressionSettings> for Compression {
    fn from(value: &CompressionSettings) -> Self {
        match value {
            CompressionSettings::Uncompressed => Compression::Uncompressed,
            CompressionSettings::Brotli { .. } => Compression::Brotli,
            CompressionSettings::Gzip { .. } => Compression::Gzip,
        }
    }
}

impl FromStr for CompressionSettings {
    type Err = CompressionSettingsParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut parts = value.split(',');
        let compression = parts.next().unwrap();
        let mut parameters: HashMap<&str, &str> = parts
            .map(|part| {
                part.split_once('=').ok_or_else(|| {
                    CompressionSettingsParseError::InvalidParameterSyntax(part.to_string())
                })
            })
            .collect::<Result<_, _>>()?;
        let result = match compression {
            "none" | "uncompressed" => Ok(CompressionSettings::Uncompressed),
            "brotli" => {
                let q = pop_param(&mut parameters, "q")?.unwrap_or(11);
                let lgwin = pop_param(&mut parameters, "lgwin")?.unwrap_or(22);
                Ok(CompressionSettings::Brotli { q, lgwin })
            }
            "gzip" => {
                let level = pop_param::<u32>(&mut parameters, "l")?.unwrap_or(6);
                let level = flate2::Compression::new(level);
                Ok(CompressionSettings::Gzip { level })
            }
            value => Err(CompressionSettingsParseError::UnsupportedCompression(
                value.to_string(),
            )),
        };
        if let Some(unconsumed) = parameters.keys().next() {
            return Err(CompressionSettingsParseError::UnknownParameter(
                unconsumed.to_string(),
            ));
        }
        result
    }
}

fn pop_param<T>(
    parameters: &mut HashMap<&str, &str>,
    key: &str,
) -> Result<Option<T>, CompressionSettingsParseError>
where
    T: FromStr,
    T::Err: Error + Send + Sync + 'static,
{
    let parsed_param = parameters
        .get(key)
        .map(|p| {
            str::parse::<T>(p).map_err(|err| CompressionSettingsParseError::InvalidParameterValue {
                key: key.to_string(),
                err: Box::new(err),
            })
        })
        .transpose();
    parameters.remove(key);
    parsed_param
}

#[derive(Debug)]
pub enum CompressionSettingsParseError {
    UnsupportedCompression(String),
    InvalidParameterSyntax(String),
    InvalidParameterValue {
        key: String,
        err: Box<dyn Error + Send + Sync + 'static>,
    },
    UnknownParameter(String),
}

impl Display for CompressionSettingsParseError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            CompressionSettingsParseError::UnsupportedCompression(z) => {
                f.write_fmt(format_args!("unsupported compression format: {}", z))
            }
            CompressionSettingsParseError::InvalidParameterSyntax(z) => {
                f.write_fmt(format_args!("invalid parameter: {}", z))
            }
            CompressionSettingsParseError::InvalidParameterValue { key, err } => f.write_fmt(
                format_args!("invalid parameter value for '{}': {}", key, err),
            ),
            CompressionSettingsParseError::UnknownParameter(z) => {
                f.write_fmt(format_args!("unknown parameter: {}", z))
            }
        }
    }
}

impl Error for CompressionSettingsParseError {}

pub enum CompressingWriter<W: Write> {
    Uncompressed(BufWriter<W>),
    Brotli(Box<CompressorWriter<W>>),
    Gzip(GzEncoder<W>),
}

impl<W: Write> CompressingWriter<W> {
    pub fn new(inner: W, settings: CompressionSettings) -> Self {
        match settings {
            CompressionSettings::Uncompressed => {
                CompressingWriter::Uncompressed(BufWriter::new(inner))
            }
            CompressionSettings::Brotli { q, lgwin } => CompressingWriter::Brotli(Box::new(
                CompressorWriter::new(inner, 256 * 1024, q, lgwin),
            )),
            CompressionSettings::Gzip { level } => {
                CompressingWriter::Gzip(GzEncoder::new(inner, level))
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
            CompressingWriter::Gzip(mut writer) => match writer.try_finish() {
                Err(err) => return Err(IntoInnerError::new(CompressingWriter::Gzip(writer), err)),
                Ok(()) => writer.finish().unwrap(),
            },
        })
    }
}

impl<W: Write> Write for CompressingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            CompressingWriter::Uncompressed(writer) => writer.write(buf),
            CompressingWriter::Brotli(writer) => writer.write(buf),
            CompressingWriter::Gzip(writer) => writer.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            CompressingWriter::Uncompressed(writer) => writer.flush(),
            CompressingWriter::Brotli(writer) => writer.flush(),
            CompressingWriter::Gzip(writer) => writer.flush(),
        }
    }
}

pub enum DecompressingReader<R: Read> {
    Uncompressed(R),
    Brotli(Box<brotli::Decompressor<R>>),
    Gzip(flate2::read::GzDecoder<R>),
}

impl<R: Read> DecompressingReader<R> {
    pub fn new(inner: R, compression: Compression) -> Self {
        match compression {
            Compression::Uncompressed => DecompressingReader::Uncompressed(inner),
            Compression::Brotli => {
                DecompressingReader::Brotli(Box::new(brotli::Decompressor::new(inner, 256 * 1024)))
            }
            Compression::Gzip => DecompressingReader::Gzip(flate2::read::GzDecoder::new(inner)),
        }
    }
}

impl<R: Read> Read for DecompressingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            DecompressingReader::Uncompressed(reader) => reader.read(buf),
            DecompressingReader::Brotli(reader) => reader.read(buf),
            DecompressingReader::Gzip(reader) => reader.read(buf),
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
    use crate::compression::CompressionSettingsParseError::{
        InvalidParameterSyntax, InvalidParameterValue, UnsupportedCompression,
    };
    use CompressionSettingsParseError::UnknownParameter;
    use std::io::Read;
    use std::io::Write;

    #[test]
    fn test_parse_compression_settings() {
        assert!(matches!(
            CompressionSettings::from_str("none"),
            Ok(CompressionSettings::Uncompressed)
        ));
        assert!(matches!(
            CompressionSettings::from_str("uncompressed"),
            Ok(CompressionSettings::Uncompressed)
        ));

        assert!(matches!(
            CompressionSettings::from_str("brotli"),
            Ok(CompressionSettings::Brotli { .. })
        ));
        assert!(matches!(
            CompressionSettings::from_str("brotli,q=6"),
            Ok(CompressionSettings::Brotli { q: 6, .. })
        ));
        assert!(matches!(
            CompressionSettings::from_str("brotli,lgwin=10"),
            Ok(CompressionSettings::Brotli { lgwin: 10, .. })
        ));
        assert!(matches!(
            CompressionSettings::from_str("brotli,q=6,lgwin=10"),
            Ok(CompressionSettings::Brotli { q: 6, lgwin: 10 })
        ));

        assert!(matches!(
            CompressionSettings::from_str("gzip"),
            Ok(CompressionSettings::Gzip { .. })
        ));
        assert!(matches!(
            CompressionSettings::from_str("gzip,l=6"),
            Ok(CompressionSettings::Gzip {
                level,
                ..
            }) if level == flate2::Compression::new(6)
        ));

        assert!(
            matches!(CompressionSettings::from_str("unsupported"), Err(UnsupportedCompression(z)) if z == "unsupported")
        );
        assert!(
            matches!(CompressionSettings::from_str("brotli,invalid-syntax"), Err(InvalidParameterSyntax(v)) if v == "invalid-syntax")
        );
        assert!(
            matches!(CompressionSettings::from_str("brotli,q=invalid"), Err(InvalidParameterValue { key, .. }) if key == "q")
        );
        assert!(
            matches!(CompressionSettings::from_str("brotli,invalid=123"), Err(UnknownParameter(p)) if p == "invalid")
        );
    }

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

    #[test]
    fn test_gzip_roundtrip() {
        let data = b"Hello, world!";
        let mut compressed = Vec::new();
        {
            let mut writer = CompressingWriter::new(
                &mut compressed,
                CompressionSettings::Gzip {
                    level: flate2::Compression::default(),
                },
            );
            writer.write_all(data).unwrap();
            writer.flush().unwrap();
        }
        let mut decompressed = Vec::new();
        {
            let mut reader = super::DecompressingReader::new(&compressed[..], Compression::Gzip);
            reader.read_to_end(&mut decompressed).unwrap();
        }
        assert_ne!(data, &compressed[..]); // Ensure that the data was actually compressed
        assert_eq!(data, &decompressed[..]);
    }
}
