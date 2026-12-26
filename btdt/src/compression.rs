mod parallel_encoder;
mod sequential_encoder;

use crate::cache::Compression;
use burli::{Options, StreamDecoder};
use parallel_encoder::ParallelBrotliWriter;
use sequential_encoder::SequentialBrotliWriter;
use std::collections::HashMap;
use std::error::Error;
use std::fmt::{Display, Formatter};
use std::io::{BufWriter, Read, Write};
use std::str::FromStr;

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CompressionSettings {
    Uncompressed,
    Brotli {
        options: Options,
        max_pending: Option<usize>,
    },
}

impl From<&CompressionSettings> for Compression {
    fn from(value: &CompressionSettings) -> Self {
        match value {
            CompressionSettings::Uncompressed => Compression::Uncompressed,
            CompressionSettings::Brotli { .. } => Compression::Brotli,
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
                let q = pop_param(&mut parameters, "q")?.unwrap_or(5);
                let lgwin = pop_param(&mut parameters, "lgwin")?.unwrap_or(22);
                let options = Options::default()
                    .with_quality(q)
                    .map_err(|err| CompressionSettingsParseError::InvalidParameterValue {
                        key: "q".to_string(),
                        err: Box::new(err),
                    })?
                    .with_window_bits(lgwin)
                    .map_err(|err| CompressionSettingsParseError::InvalidParameterValue {
                        key: "lgwin".to_string(),
                        err: Box::new(err),
                    })?;
                let max_pending = pop_param(&mut parameters, "t")?;
                Ok(CompressionSettings::Brotli {
                    options,
                    max_pending,
                })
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
    Brotli(Box<SequentialBrotliWriter<W>>),
    ParallelBrotli(Box<ParallelBrotliWriter<W>>),
}

impl<W: Write> CompressingWriter<W> {
    pub fn new(
        inner: W,
        settings: CompressionSettings,
    ) -> Result<Self, Box<dyn Error + Send + Sync + 'static>> {
        match settings {
            CompressionSettings::Uncompressed => {
                Ok(CompressingWriter::Uncompressed(BufWriter::new(inner)))
            }
            CompressionSettings::Brotli {
                options,
                max_pending,
            } => match max_pending.unwrap_or_else(rayon::current_num_threads) {
                1 => Ok(CompressingWriter::Brotli(Box::new(
                    SequentialBrotliWriter::new(inner, options)?,
                ))),
                max_pending => Ok(CompressingWriter::ParallelBrotli(Box::new(
                    ParallelBrotliWriter::new_with_max_pending(inner, options, max_pending)?,
                ))),
            },
        }
    }

    pub fn into_inner(self) -> Result<W, IntoInnerError<Self>> {
        Ok(match self {
            CompressingWriter::Uncompressed(writer) => writer.into_inner().map_err(|err| {
                let (err, writer) = err.into_parts();
                IntoInnerError::new(CompressingWriter::Uncompressed(writer), err)
            })?,
            CompressingWriter::Brotli(writer) => writer.into_inner().map_err(|err| {
                let (err, writer) = err.into_parts();
                IntoInnerError::new(CompressingWriter::Brotli(writer), err)
            })?,
            CompressingWriter::ParallelBrotli(writer) => writer.into_inner().map_err(|err| {
                let (err, writer) = err.into_parts();
                IntoInnerError::new(CompressingWriter::ParallelBrotli(writer), err)
            })?,
        })
    }
}

impl<W: Write> Write for CompressingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            CompressingWriter::Uncompressed(writer) => writer.write(buf),
            CompressingWriter::Brotli(writer) => writer.write(buf),
            CompressingWriter::ParallelBrotli(writer) => writer.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            CompressingWriter::Uncompressed(writer) => writer.flush(),
            CompressingWriter::Brotli(writer) => writer.flush(),
            CompressingWriter::ParallelBrotli(writer) => writer.flush(),
        }
    }
}

pub enum DecompressingReader<R: Read> {
    Uncompressed(R),
    Brotli(Box<StreamDecoder<R>>),
}

impl<R: Read> DecompressingReader<R> {
    pub fn new(inner: R, compression: Compression) -> Self {
        match compression {
            Compression::Uncompressed => DecompressingReader::Uncompressed(inner),
            Compression::Brotli => DecompressingReader::Brotli(Box::new(StreamDecoder::new(inner))),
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
            Ok(CompressionSettings::Brotli { options, max_pending: None })
            if options == Options::default().with_quality(6).unwrap()
        ));
        assert!(matches!(
            CompressionSettings::from_str("brotli,lgwin=10"),
            Ok(CompressionSettings::Brotli {
                options, max_pending:None
            }) if options == Options::default().with_window_bits(10).unwrap()
        ));
        assert!(matches!(
            CompressionSettings::from_str("brotli,t=4"),
            Ok(CompressionSettings::Brotli {
                max_pending: Some(4),
                ..
            })
        ));
        assert!(matches!(
            CompressionSettings::from_str("brotli,q=6,lgwin=10"),
            Ok(CompressionSettings::Brotli { options, max_pending: None })
            if options == Options::default().with_quality(6).unwrap().with_window_bits(10).unwrap()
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
                CompressingWriter::new(&mut compressed, CompressionSettings::Uncompressed).unwrap();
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
    fn test_brotli_uses_sequential_encoder_for_one_thread() {
        let writer = |settings| {
            CompressingWriter::new(Vec::new(), CompressionSettings::from_str(settings).unwrap())
        };
        assert!(matches!(
            writer("brotli,t=1"),
            Ok(CompressingWriter::Brotli(_))
        ));
        assert!(matches!(
            writer("brotli,t=2"),
            Ok(CompressingWriter::ParallelBrotli(_))
        ));
    }

    #[test]
    fn test_brotli_roundtrip() {
        let data = b"Hello, world!";
        let mut compressed = Vec::new();
        {
            let mut writer = CompressingWriter::new(
                &mut compressed,
                CompressionSettings::Brotli {
                    options: Options::default(),
                    max_pending: None,
                },
            )
            .unwrap();
            writer.write_all(data).unwrap();
            let _ = writer.into_inner();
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
