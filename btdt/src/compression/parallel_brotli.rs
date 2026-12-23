use super::IntoInnerError;
use brotli::concat::{BroCatli, BroCatliResult};
use brotli::enc::StandardAlloc;
use brotli::enc::backward_references::{BrotliEncoderParams, UnionHasher};
use brotli::enc::encode::{
    BrotliEncoderDestroyInstance, BrotliEncoderInitParams, BrotliEncoderMaxCompressedSize,
    BrotliEncoderOperation, BrotliEncoderStateStruct,
};
use std::collections::VecDeque;
use std::fmt::{Debug, Formatter};
use std::io::{self, Write};
use std::mem;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

const CHUNK_SIZE: usize = 16 * 1024 * 1024;
const OUTPUT_BUFFER_SIZE: usize = 64 * 1024;

/// A Brotli compressor that compresses chunks of the input in parallel on the rayon thread pool.
///
/// Each chunk becomes a separate Brotli stream that may refer back to the preceding input within
/// the window size. The streams are concatenated into a single Brotli stream.
pub struct ParallelBrotliWriter<W: Write> {
    inner: Option<W>,
    params: Arc<BrotliEncoderParams>,
    window_size: usize,
    chunk: Vec<u8>,
    history: Arc<Vec<u8>>,
    pending: VecDeque<Receiver<io::Result<Vec<u8>>>>,
    max_pending: usize,
    concatenator: BroCatli,
    output_buffer: Box<[u8]>,
}

impl<W: Write> ParallelBrotliWriter<W> {
    pub fn new(inner: W, q: u32, lgwin: u32) -> Self {
        let mut params = BrotliEncoderInitParams();
        params.quality = q as i32;
        params.lgwin = lgwin as i32;
        params.catable = true;
        params.appendable = true;
        params.magic_number = false;

        // Same adjustments as the encoder makes to the window size in the stream header.
        let mut lgwin = lgwin.clamp(10, 24);
        if q <= 1 {
            lgwin = lgwin.max(18);
        }

        Self {
            inner: Some(inner),
            params: Arc::new(params),
            window_size: 1 << lgwin,
            chunk: Vec::with_capacity(CHUNK_SIZE),
            history: Arc::new(Vec::new()),
            pending: VecDeque::new(),
            max_pending: rayon::current_num_threads(),
            concatenator: BroCatli::new_with_window_size(lgwin as u8),
            output_buffer: vec![0; OUTPUT_BUFFER_SIZE].into_boxed_slice(),
        }
    }

    pub fn into_inner(mut self) -> Result<W, IntoInnerError<Self>> {
        match self.finish() {
            Ok(()) => Ok(self.inner.take().expect("inner writer already taken")),
            Err(err) => Err(IntoInnerError::new(self, err)),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        self.write_pending_chunks()?;
        loop {
            let mut output_offset = 0;
            let result = self
                .concatenator
                .finish(&mut self.output_buffer, &mut output_offset);
            self.write_output(output_offset)?;
            match result {
                BroCatliResult::Success => break,
                BroCatliResult::NeedsMoreOutput => continue,
                err => return Err(concatenation_error(err)),
            }
        }
        self.inner_mut().flush()
    }

    fn inner_mut(&mut self) -> &mut W {
        self.inner.as_mut().expect("inner writer already taken")
    }

    fn write_output(&mut self, len: usize) -> io::Result<()> {
        self.inner
            .as_mut()
            .expect("inner writer already taken")
            .write_all(&self.output_buffer[..len])
    }

    fn submit_chunk(&mut self) -> io::Result<()> {
        while self.pending.len() >= self.max_pending {
            self.write_next_compressed_chunk()?;
        }

        let chunk = Arc::new(mem::replace(
            &mut self.chunk,
            Vec::with_capacity(CHUNK_SIZE),
        ));
        let history = next_history(&self.history, &chunk, self.window_size);
        let dictionary = mem::replace(&mut self.history, history);
        let params = Arc::clone(&self.params);
        let (sender, receiver) = mpsc::sync_channel(1);
        rayon::spawn(move || {
            // Sending fails if the writer was dropped. The result is not needed then.
            let _ = sender.send(compress_chunk(&params, &dictionary, &chunk));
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
        let compressed = receiver
            .recv()
            .map_err(|_| io::Error::other("Brotli compression worker terminated unexpectedly"))??;

        self.concatenator.new_brotli_file();
        let mut input_offset = 0;
        loop {
            let mut output_offset = 0;
            let result = self.concatenator.stream(
                &compressed,
                &mut input_offset,
                &mut self.output_buffer,
                &mut output_offset,
            );
            self.write_output(output_offset)?;
            match result {
                BroCatliResult::NeedsMoreOutput => continue,
                BroCatliResult::NeedsMoreInput | BroCatliResult::Success => return Ok(()),
                err => return Err(concatenation_error(err)),
            }
        }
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
    /// Each flush ends a chunk, so frequent flushing reduces the compression ratio.
    fn flush(&mut self) -> io::Result<()> {
        self.write_pending_chunks()?;
        self.inner_mut().flush()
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

impl<W: Write> Drop for ParallelBrotliWriter<W> {
    fn drop(&mut self) {
        if self.inner.is_some() {
            let _ = self.finish();
        }
    }
}

/// Returns the last `window_size` bytes of the input up to and including `chunk`.
fn next_history(history: &Arc<Vec<u8>>, chunk: &Arc<Vec<u8>>, window_size: usize) -> Arc<Vec<u8>> {
    if chunk.len() >= window_size {
        return Arc::clone(chunk);
    }
    let kept = (window_size - chunk.len()).min(history.len());
    let mut next = Vec::with_capacity(kept + chunk.len());
    next.extend_from_slice(&history[history.len() - kept..]);
    next.extend_from_slice(chunk);
    Arc::new(next)
}

fn compress_chunk(
    params: &BrotliEncoderParams,
    dictionary: &[u8],
    chunk: &[u8],
) -> io::Result<Vec<u8>> {
    let mut state = BrotliEncoderStateStruct::new(StandardAlloc::default());
    state.params = params.clone();
    if !dictionary.is_empty() {
        state.set_custom_dictionary_with_optional_precomputed_hasher(
            dictionary.len(),
            dictionary,
            UnionHasher::Uninit,
            true,
        );
    }

    let mut output = vec![0; BrotliEncoderMaxCompressedSize(chunk.len())];
    let mut available_in = chunk.len();
    let mut input_offset = 0;
    let mut available_out = output.len();
    let mut output_offset = 0;
    let mut result = Ok(());
    while !state.is_finished() {
        if !state.compress_stream(
            BrotliEncoderOperation::BROTLI_OPERATION_FINISH,
            &mut available_in,
            chunk,
            &mut input_offset,
            &mut available_out,
            &mut output,
            &mut output_offset,
            &mut None,
            &mut |_, _, _, _| (),
        ) || (available_out == 0 && !state.is_finished())
        {
            result = Err(io::Error::other("Brotli compression failed"));
            break;
        }
    }
    BrotliEncoderDestroyInstance(&mut state);

    result.map(|()| {
        output.truncate(output_offset);
        output
    })
}

fn concatenation_error(result: BroCatliResult) -> io::Error {
    io::Error::other(format!("failed to concatenate Brotli streams: {result:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use std::io::Read;

    fn decompress(compressed: &[u8]) -> Vec<u8> {
        let mut decompressed = Vec::new();
        brotli::Decompressor::new(compressed, 4096)
            .read_to_end(&mut decompressed)
            .unwrap();
        decompressed
    }

    fn compress(data: &[u8], q: u32, lgwin: u32) -> Vec<u8> {
        let mut writer = ParallelBrotliWriter::new(Vec::new(), q, lgwin);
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
        assert_eq!(decompress(&compress(&[], 11, 22)), b"");
    }

    #[test]
    fn test_roundtrip_multiple_chunks() {
        let data: Vec<u8> = (0..3 * CHUNK_SIZE + 123)
            .map(|i| (i % 251) as u8 ^ (i / 4096) as u8)
            .collect();
        for (q, lgwin) in [(0, 10), (1, 22), (5, 16), (9, 24)] {
            assert_eq!(
                decompress(&compress(&data, q, lgwin)),
                data,
                "q={q} lgwin={lgwin}"
            );
        }
    }

    #[test]
    fn test_roundtrip_with_flushes() {
        let data = random_bytes(CHUNK_SIZE + 1000);
        let mut writer = ParallelBrotliWriter::new(Vec::new(), 5, 22);
        for part in data.chunks(CHUNK_SIZE / 3) {
            writer.write_all(part).unwrap();
            writer.flush().unwrap();
        }
        assert_eq!(decompress(&writer.into_inner().unwrap()), data);
    }

    #[test]
    fn test_chunks_refer_to_preceding_input() {
        let block = random_bytes(1024 * 1024);
        let data = block.repeat(10);
        let compressed = compress(&data, 9, 22);
        assert_eq!(decompress(&compressed), data);
        assert!(compressed.len() < 2 * block.len(), "{}", compressed.len());
    }
}
