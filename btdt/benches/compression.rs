use btdt::compression::{CompressingWriter, CompressionSettings};
use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use rand::{Rng, RngExt, SeedableRng};
use rand_xoshiro::Xoshiro256PlusPlus;
use std::hint::black_box;
use std::io::Write;
use std::str::FromStr;

const INPUT_SIZE: usize = 256 * 1024 * 1024;
/// Size of the writes `io::copy` does, which the tar archive uses for file contents.
const WRITE_SIZE: usize = 8 * 1024;

fn random_bytes(rng: &mut impl Rng) -> Vec<u8> {
    let mut data = vec![0; INPUT_SIZE];
    rng.fill_bytes(&mut data);
    data
}

/// Random words from a fixed vocabulary. Unlike random bytes, this input is compressible.
fn text(rng: &mut impl Rng) -> Vec<u8> {
    let vocabulary: Vec<Vec<u8>> = (0..1000)
        .map(|_| {
            let len = rng.random_range(2..10);
            (0..len).map(|_| rng.random_range(b'a'..=b'z')).collect()
        })
        .collect();
    let mut data = Vec::with_capacity(INPUT_SIZE + 16);
    while data.len() < INPUT_SIZE {
        data.extend_from_slice(&vocabulary[rng.random_range(0..vocabulary.len())]);
        data.push(if rng.random_ratio(1, 10) { b'\n' } else { b' ' });
    }
    data.truncate(INPUT_SIZE);
    data
}

fn compress(data: &[u8], settings: &CompressionSettings, output: &mut Vec<u8>) {
    output.clear();
    let mut writer = CompressingWriter::new(output, settings.clone()).unwrap();
    for part in data.chunks(WRITE_SIZE) {
        writer.write_all(part).unwrap();
    }
    black_box(writer.into_inner().map_err(|err| err.into_error()).unwrap());
}

pub fn compression_benchmark(c: &mut Criterion) {
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let inputs = [("random", random_bytes(&mut rng)), ("text", text(&mut rng))];
    let settings = [
        "uncompressed",
        "brotli,q=0,t=1",
        "brotli,q=0,t=4",
        "brotli,q=0",
        "brotli,q=5,t=1",
        "brotli,q=5,t=4",
        "brotli,q=5",
    ];

    let mut output = Vec::with_capacity(INPUT_SIZE + INPUT_SIZE / 8);

    let mut group = c.benchmark_group("compression");
    group.sampling_mode(SamplingMode::Flat).sample_size(10);
    group.throughput(Throughput::BytesDecimal(INPUT_SIZE as u64));
    for (input_name, data) in &inputs {
        for setting in settings {
            let compression = CompressionSettings::from_str(setting).unwrap();
            group.bench_function(format!("{setting} {input_name}"), |b| {
                b.iter(|| compress(data, &compression, &mut output))
            });
        }
    }
    group.finish();
}

criterion_group!(default_bench_config, compression_benchmark);
criterion_main!(default_bench_config);
