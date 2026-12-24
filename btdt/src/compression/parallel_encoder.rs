use super::IntoInnerError;
use burli::{Options, Quality};
use burli_cat::{ConcatFragment, ConcatSpec};
use std::collections::VecDeque;
use std::fmt::{Debug, Formatter};
use std::io::{self, Write};
use std::mem;
use std::sync::mpsc::{self, Receiver};

const CHUNK_SIZE: usize = 4 * 1024 * 1024;

/// A Brotli compressor that compresses chunks of the input in parallel on the rayon thread pool.
///
/// Each chunk is encoded independently as a [`ConcatFragment`] that only refers to data within the
/// chunk. The fragments are assembled in order into a single standard Brotli stream, as
/// [`burli_cat::assemble_fragments`] does, but written out incrementally.
///
/// Call [`into_inner`](Self::into_inner) to end the stream. Dropping the writer without it leaves
/// the stream incomplete.
pub struct ParallelBrotliWriter<W: Write> {
    inner: W,
    spec: ConcatSpec,
    concat_options: burli_cat::Options,
    bits: BitSink,
    chunk: Vec<u8>,
    pending: VecDeque<Receiver<burli::Result<ConcatFragment>>>,
    max_pending: usize,
}

impl<W: Write> ParallelBrotliWriter<W> {
    pub fn new(inner: W, options: Options) -> io::Result<Self> {
        Self::new_with_max_pending(inner, options, rayon::current_num_threads())
    }

    pub fn new_with_max_pending(
        inner: W,
        options: Options,
        max_pending: usize,
    ) -> io::Result<Self> {
        let spec = ConcatSpec::new(
            Quality::new(options.quality()).map_err(io::Error::other)?,
            options.window_bits(),
        )
        .and_then(|spec| spec.with_block_bits(options.block_bits()))
        .map_err(io::Error::other)?
        .with_mode(options.mode());
        let concat_options = burli_cat::Options::new();

        // An empty stream consists of the stream header, followed by the ISLAST and ISLASTEMPTY
        // bits, which are the last set bits.
        let mut empty_stream = Vec::new();
        burli_cat::assemble_fragments(&spec, &[], &mut empty_stream, &concat_options)
            .map_err(io::Error::other)?;
        let header_bit_len = highest_set_bit(&empty_stream)
            .and_then(|bit| bit.checked_sub(1))
            .ok_or_else(|| io::Error::other("invalid empty Brotli stream"))?;
        let mut bits = BitSink::default();
        bits.append(&empty_stream, header_bit_len);

        Ok(Self {
            inner,
            spec,
            concat_options,
            bits,
            chunk: Vec::with_capacity(CHUNK_SIZE),
            pending: VecDeque::new(),
            max_pending,
        })
    }

    pub fn into_inner(mut self) -> Result<W, IntoInnerError<Box<Self>>> {
        match self.finish() {
            Ok(()) => Ok(self.inner),
            Err(err) => Err(IntoInnerError::new(Box::new(self), err)),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        self.write_pending_chunks()?;
        self.bits.append(&[0b11], 2); // ISLAST, ISLASTEMPTY
        self.bits.pad_to_byte();
        self.bits.write_bytes_to(&mut self.inner)?;
        self.inner.flush()
    }

    fn submit_chunk(&mut self) -> io::Result<()> {
        while self.pending.len() >= self.max_pending {
            self.write_next_compressed_chunk()?;
        }

        let chunk = mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK_SIZE));
        let spec = self.spec.clone();
        let concat_options = self.concat_options;
        let (sender, receiver) = mpsc::sync_channel(1);
        rayon::spawn(move || {
            // Sending fails if the writer was dropped. The result is not needed then.
            let _ = sender.send(burli_cat::encode_fragment(&chunk, &spec, &concat_options));
        });
        self.pending.push_back(receiver);
        Ok(())
    }

    fn write_pending_chunks(&mut self) -> io::Result<()> {
        if !self.chunk.is_empty() {
            self.submit_chunk()?;
        }
        while !self.pending.is_empty() {
            self.write_next_compressed_chunk()?;
        }
        Ok(())
    }

    fn write_next_compressed_chunk(&mut self) -> io::Result<()> {
        let Some(receiver) = self.pending.pop_front() else {
            return Ok(());
        };
        let fragment = receiver
            .recv()
            .map_err(|_| io::Error::other("Brotli compression worker terminated unexpectedly"))?
            .map_err(io::Error::other)?;
        self.bits
            .append(fragment.payload(), fragment.metadata().payload_bit_len());
        self.bits.write_bytes_to(&mut self.inner)
    }
}

impl<W: Write> Write for ParallelBrotliWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.chunk.len() == CHUNK_SIZE {
            self.submit_chunk()?;
        }
        let len = buf.len().min(CHUNK_SIZE - self.chunk.len());
        self.chunk.extend_from_slice(&buf[..len]);
        Ok(len)
    }

    /// Compresses and writes all buffered data.
    ///
    /// Each flush ends a chunk, so frequent flushing reduces the compression ratio. Up to seven
    /// bits of the output are held back until the next chunk or the end of the stream.
    fn flush(&mut self) -> io::Result<()> {
        self.write_pending_chunks()?;
        self.inner.flush()
    }
}

impl<W: Write + Debug> Debug for ParallelBrotliWriter<W> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParallelBrotliWriter")
            .field("inner", &self.inner)
            .field("buffered", &self.chunk.len())
            .field("pending_chunks", &self.pending.len())
            .finish_non_exhaustive()
    }
}

/// Index of the highest set bit, counting from the least significant bit of the first byte.
fn highest_set_bit(bytes: &[u8]) -> Option<usize> {
    let (index, byte) = bytes
        .iter()
        .enumerate()
        .rev()
        .find(|(_, byte)| **byte != 0)?;
    Some(index * 8 + 7 - byte.leading_zeros() as usize)
}

/// Collects bit sequences into bytes, least significant bit first as Brotli requires.
#[derive(Default)]
struct BitSink {
    bytes: Vec<u8>,
    partial: u8,
    partial_len: u32,
}

impl BitSink {
    /// Appends the first `bit_len` bits of `data`.
    fn append(&mut self, data: &[u8], bit_len: usize) {
        let (full_bytes, rest_bits) = (bit_len / 8, (bit_len % 8) as u32);
        if self.partial_len == 0 {
            self.bytes.extend_from_slice(&data[..full_bytes]);
        } else {
            self.bytes.reserve(full_bytes);
            for &byte in &data[..full_bytes] {
                self.bytes.push(self.partial | (byte << self.partial_len));
                self.partial = byte >> (8 - self.partial_len);
            }
        }
        if rest_bits > 0 {
            let bits = data[full_bytes] & ((1 << rest_bits) - 1);
            let combined = u16::from(self.partial) | (u16::from(bits) << self.partial_len);
            let combined_len = self.partial_len + rest_bits;
            if combined_len >= 8 {
                self.bytes.push(combined as u8);
                self.partial = (combined >> 8) as u8;
                self.partial_len = combined_len - 8;
            } else {
                self.partial = combined as u8;
                self.partial_len = combined_len;
            }
        }
    }

    fn pad_to_byte(&mut self) {
        if self.partial_len > 0 {
            self.bytes.push(self.partial);
            self.partial = 0;
            self.partial_len = 0;
        }
    }

    /// Writes the complete bytes and keeps the remaining bits.
    fn write_bytes_to(&mut self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.bytes)?;
        self.bytes.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    fn compress(data: &[u8], q: u8, lgwin: u8) -> Vec<u8> {
        let options = Options::default()
            .with_quality(q)
            .unwrap()
            .with_window_bits(lgwin)
            .unwrap();
        let mut writer = Box::new(ParallelBrotliWriter::new(Vec::new(), options).unwrap());
        writer.write_all(data).unwrap();
        writer.into_inner().unwrap()
    }

    fn random_bytes(len: usize) -> Vec<u8> {
        let mut data = vec![0; len];
        StdRng::seed_from_u64(0).fill_bytes(&mut data);
        data
    }

    #[test]
    fn test_roundtrip_empty() {
        for lgwin in [10, 16, 17, 22] {
            assert_eq!(burli::decompress(&compress(&[], 5, lgwin)).unwrap(), b"");
        }
    }

    #[test]
    fn test_roundtrip_multiple_chunks() {
        let data: Vec<u8> = (0..3 * CHUNK_SIZE + 123)
            .map(|i| (i % 251) as u8 ^ (i / 4096) as u8)
            .collect();
        for q in 0..=5 {
            for lgwin in [10, 16, 17, 22, 24] {
                assert_eq!(
                    burli::decompress(&compress(&data, q, lgwin)).unwrap(),
                    data,
                    "q={q} lgwin={lgwin}"
                );
            }
        }
    }

    #[test]
    fn test_roundtrip_with_flushes() {
        let data = random_bytes(CHUNK_SIZE + 1000);
        let mut writer =
            Box::new(ParallelBrotliWriter::new(Vec::new(), Options::default()).unwrap());
        for part in data.chunks(CHUNK_SIZE / 3) {
            writer.write_all(part).unwrap();
            writer.flush().unwrap();
        }
        assert_eq!(
            burli::decompress(&writer.into_inner().unwrap()).unwrap(),
            data
        );
    }

    #[test]
    fn test_rejects_unsupported_quality() {
        let options = Options::default().with_quality(11).unwrap();
        assert!(ParallelBrotliWriter::new(Vec::new(), options).is_err());
    }
}
