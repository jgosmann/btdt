use super::IntoInnerError;
use burli::{Options, StreamEncoder};
use std::io::{self, Write};

/// A Brotli compressor using the single-threaded [`StreamEncoder`].
///
/// The encoder writes into a buffer that is passed on to the inner writer. This keeps the encoder
/// intact if the inner writer fails, so that [`into_inner`](Self::into_inner) can return it.
pub struct SequentialBrotliWriter<W: Write> {
    inner: W,
    encoder: StreamEncoder<Vec<u8>>,
    ended: bool,
}

impl<W: Write> SequentialBrotliWriter<W> {
    pub fn new(inner: W, options: Options) -> io::Result<Self> {
        Ok(Self {
            inner,
            encoder: StreamEncoder::with_options(Vec::new(), options).map_err(io::Error::other)?,
            ended: false,
        })
    }

    pub fn into_inner(mut self: Box<Self>) -> Result<W, IntoInnerError<Box<Self>>> {
        match self.finish() {
            Ok(()) => Ok(self.inner),
            Err(err) => Err(IntoInnerError::new(self, err)),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        if !self.ended {
            self.write_buffered()?;
            // Unlike `finish`, `reset` keeps the encoder if ending the stream fails. It starts a new
            // stream, so it must not be called again after writing the end to `inner` fails.
            let end = self.encoder.reset(Vec::new()).map_err(io::Error::other)?;
            *self.encoder.get_mut() = end;
            self.ended = true;
        }
        self.write_buffered()?;
        self.inner.flush()
    }

    fn write_buffered(&mut self) -> io::Result<()> {
        let buffered = self.encoder.get_mut();
        self.inner.write_all(buffered)?;
        buffered.clear();
        Ok(())
    }
}

impl<W: Write> Write for SequentialBrotliWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_buffered()?;
        self.encoder.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.encoder.flush()?;
        self.write_buffered()?;
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_roundtrip() {
        let data: Vec<u8> = (0..3_000_000).map(|i| (i % 251) as u8).collect();
        for parts in [vec![&data[..]], data.chunks(8192).collect()] {
            let mut writer =
                Box::new(SequentialBrotliWriter::new(Vec::new(), Options::default()).unwrap());
            for part in parts {
                writer.write_all(part).unwrap();
            }
            writer.flush().unwrap();
            let compressed = writer.into_inner().unwrap_or_else(|_| panic!());
            assert_eq!(burli::decompress(&compressed).unwrap(), data);
        }
    }
}
