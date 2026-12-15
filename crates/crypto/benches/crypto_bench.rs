//! Criterion benchmarks for the adel-crypto crate.
//!
//! Run with:
//!   cargo bench -p adel-crypto
//!   cargo bench -p adel-crypto -- blake3        # filter
//!
//! Output is saved to: target/criterion/

use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};

use adel_crypto::{
    dilithium::{sign, verify, KeyPair, PK_SIZE, SIG_SIZE, SK_SIZE},
    hasher::{hash, hash_block, merkle_root, TxHash},
    kdf::{blake3_xof, derive_key, derive_subkey},
    kyber::{kem_decapsulate, kem_encapsulate, kem_keygen, KEM_CT_SIZE, KEM_PK_SIZE},
};

// ── BLAKE3 benchmarks ─────────────────────────────────────────────────────────

fn bench_blake3_hash(c: &mut Criterion) {
    let mut group = c.benchmark_group("blake3/hash");

    for size in [64, 256, 1_024, 4_096, 65_536, 1_048_576] {
        let data = vec![0xABu8; size];
        group.throughput(Throughput::Bytes(size as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), &data, |b, d| {
            b.iter(|| hash(black_box(d)));
        });
    }
    group.finish();
}

fn bench_blake3_merkle(c: &mut Criterion) {
    let mut group = c.benchmark_group("blake3/merkle_root");

    for count in [1, 10, 100, 1_000, 10_000, 150_000] {
        let leaves: Vec<TxHash> = (0u32..count).map(|i| hash(&i.to_le_bytes())).collect();
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(
            BenchmarkId::from_parameter(count),
            &leaves,
            |b, l| {
                b.iter(|| merkle_root(black_box(l)));
            },
        );
    }
    group.finish();
}

fn bench_blake3_kdf(c: &mut Criterion) {
    let mut group = c.benchmark_group("blake3/kdf");

    let seed = [0xBEu8; 64];
    let root = derive_key("ADEL benchmark root v1", &seed);

    group.bench_function("derive_key", |b| {
        b.iter(|| derive_key(black_box("context"), black_box(&seed)));
    });

    group.bench_function("derive_subkey", |b| {
        b.iter(|| derive_subkey(black_box(&root), black_box(b"purpose")));
    });

    for len in [32, 64, 256, 4096] {
        group.bench_with_input(
            BenchmarkId::new("xof", len),
            &len,
            |b, &l| {
                b.iter(|| blake3_xof(black_box(&seed), l));
            },
        );
    }
    group.finish();
}

// ── Dilithium3 benchmarks ─────────────────────────────────────────────────────

fn bench_dilithium_keygen(c: &mut Criterion) {
    c.bench_function("dilithium3/keygen", |b| {
        b.iter(KeyPair::generate);
    });
}

fn bench_dilithium_sign(c: &mut Criterion) {
    let mut group = c.benchmark_group("dilithium3/sign");

    let kp = KeyPair::generate();
    for msg_len in [32, 256, 1_024, 4_096] {
        let msg = vec![0x42u8; msg_len];
        group.throughput(Throughput::Bytes(msg_len as u64));
        group.bench_with_input(
            BenchmarkId::from_parameter(msg_len),
            &msg,
            |b, m| {
                b.iter(|| sign(black_box(m), black_box(&kp.secret_key)));
            },
        );
    }
    group.finish();
}

fn bench_dilithium_verify(c: &mut Criterion) {
    let mut group = c.benchmark_group("dilithium3/verify");

    let kp  = KeyPair::generate();
    let msg = b"benchmark message for dilithium3 verify".as_slice();
    let sig = sign(msg, &kp.secret_key);

    group.bench_function("valid_signature", |b| {
        b.iter(|| verify(black_box(msg), black_box(&sig), black_box(&kp.public_key)));
    });

    // Also measure failed verification (wrong message)
    group.bench_function("invalid_signature", |b| {
        b.iter(|| verify(black_box(b"wrong message"), black_box(&sig), black_box(&kp.public_key)));
    });

    group.finish();
}

fn bench_dilithium_full_cycle(c: &mut Criterion) {
    // Full cycle: keygen + sign + verify (simulates one transaction)
    c.bench_function("dilithium3/full_cycle", |b| {
        b.iter(|| {
            let kp  = KeyPair::generate();
            let msg = b"simulate a transaction signing";
            let sig = sign(msg, &kp.secret_key);
            let _ok = verify(msg, &sig, &kp.public_key);
            black_box(_ok);
        });
    });
}

// ── ML-KEM-768 benchmarks ─────────────────────────────────────────────────────

fn bench_kyber_keygen(c: &mut Criterion) {
    c.bench_function("ml_kem_768/keygen", |b| {
        b.iter(kem_keygen);
    });
}

fn bench_kyber_encapsulate(c: &mut Criterion) {
    let (pk, _sk) = kem_keygen();
    c.bench_function("ml_kem_768/encapsulate", |b| {
        b.iter(|| kem_encapsulate(black_box(&pk)));
    });
}

fn bench_kyber_decapsulate(c: &mut Criterion) {
    let (pk, sk) = kem_keygen();
    let (ct, _ss) = kem_encapsulate(&pk).unwrap();
    c.bench_function("ml_kem_768/decapsulate", |b| {
        b.iter(|| kem_decapsulate(black_box(&ct), black_box(&sk)));
    });
}

fn bench_kyber_full_handshake(c: &mut Criterion) {
    // Simulates a complete P2P handshake: keygen + encap + decap
    c.bench_function("ml_kem_768/full_handshake", |b| {
        b.iter(|| {
            let (pk, sk)   = kem_keygen();
            let (ct, ss_a) = kem_encapsulate(&pk).unwrap();
            let ss_b       = kem_decapsulate(&ct, &sk).unwrap();
            black_box((ss_a, ss_b));
        });
    });
}

// ── Size sanity (not a benchmark, runs as part of the suite for documentation) ──

fn bench_report_sizes(c: &mut Criterion) {
    // This group simply prints the sizes of cryptographic types as a
    // reference when reading the HTML report.
    c.bench_function("sizes/dilithium3_keygen_then_sign", |b| {
        b.iter(|| {
            let kp = KeyPair::generate();
            assert_eq!(kp.public_key.len(), PK_SIZE);
            assert_eq!(kp.secret_key.len(), SK_SIZE);
            let sig = sign(b"msg", &kp.secret_key);
            assert_eq!(sig.as_bytes().len(), SIG_SIZE);
            black_box((kp, sig));
        });
    });
}

// ── Groups & main ─────────────────────────────────────────────────────────────

criterion_group!(
    blake3_benches,
    bench_blake3_hash,
    bench_blake3_merkle,
    bench_blake3_kdf,
);

criterion_group!(
    dilithium_benches,
    bench_dilithium_keygen,
    bench_dilithium_sign,
    bench_dilithium_verify,
    bench_dilithium_full_cycle,
);

criterion_group!(
    kyber_benches,
    bench_kyber_keygen,
    bench_kyber_encapsulate,
    bench_kyber_decapsulate,
    bench_kyber_full_handshake,
);

criterion_group!(misc_benches, bench_report_sizes);

criterion_main!(blake3_benches, dilithium_benches, kyber_benches, misc_benches);
