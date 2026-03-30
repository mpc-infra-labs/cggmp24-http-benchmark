# CGGMP24 HTTP Benchmark 🧪

Benchmarking threshold ECDSA workflows (DKG, Aux, Presign, Sign) using [`cggmp24`](https://github.com/LFDT-Lockness/cggmp24) over an HTTP relay transport (rather than a full P2P mesh, which introduces an additional layer of networking complexity).

This repository is a **performance-oriented lab project**: it runs multi-party protocol stages, collects per-phase timing, and helps estimate operational costs when moving CGGMP24-style MPC signing closer to production.

## ✨ What This Project Does

- Runs threshold signing flows with configurable party count `n` and threshold `t`.
- Uses a lightweight in-memory HTTP relay server for message passing.
- Measures phase-level performance:
  - `primes` (pregeneration / loading)
  - `dkg` (distributed key generation)
  - `aux` (auxiliary info generation)
  - `presign` (message-independent expensive phase)
  - `sign` (final message-bound signing)
- Outputs CSV metrics for each party and merged benchmark results.

## 🧭 End-to-End Flow

1. **Prime pre-generation**  
   Each party loads cached primes (`primes_p<id>.json`) or generates them once.
2. **DKG phase**  
   Parties jointly create threshold key shares.
3. **Aux phase**  
   Parties generate additional preprocessing artifacts.
4. **Presign phase**  
   Signer subset (`0..t-1` in current script logic) generates presignature material.
5. **Sign phase**  
   Signers exchange partial signatures and combine into final signature.
6. **Metrics output**  
   Per-party CSV files are generated and optionally merged into a master CSV.

## ⚙️ How To Run

### 1) Local quick run

```bash
./run.sh
```

Default in `run.sh`:
- `N=5`
- `T=3`
- starts one local relay server + 5 local party processes

Output:
- `perf_metrics_<run_id>_p*.csv`

### 2) Batch benchmark sweep

```bash
./benchmark.sh
```

Default sweep in `benchmark.sh`:
- `N in (3, 5, 10, 20, 30, 50, 75, 100)`
- `T = N/2 + 1`

Output:
- `perf_metrics_<timestamp>.csv` (merged master file)

### 3) Docker / Compose mode

```bash
docker compose up --build
```

Or launch one role explicitly:

```bash
docker compose up --build server
docker compose up --build party-0
```

`entrypoint.sh` supports:
- `server`
- `party --party-id <id> --n <N> --t <T> --server <url> --run-id <id>`

## 📈 Metrics Format

CSV columns:

```text
timestamp,party_id,n,t,phase,duration_ms,duration_min
```

Interpretation tips:
- Compare `presign` and `sign` separately (they have very different cost profiles).
- For system bottlenecks, look for widening variance between parties in the same phase.
- Treat failed runs (`FAIL` / `FAIL_CRASH`) as important capacity signals, not just noise.

## 📌 Measured Results (Real Data)

This repo now contains measured data for multiple thresholds, not only `3-of-5`.

### A) Cold-start sample (includes prime generation cost)

Source: `performance_metrics_local_laptop/perf_metrics_20260120_173648.csv` (`n=5`, `t=3`)

Observed timings (`duration_ms`):
- `primes` (10 samples): **avg 232,095 ms** (~3.87 min), min `94,167`, max `430,821`
- `dkg` (5 samples): **avg 87,519 ms** (~1.46 min), min `84`, max `201,694`
- `aux` (5 samples): **avg 58,657 ms** (~0.98 min), min `58,479`, max `58,788`
- `sign` (3 signer samples): **avg 4,567 ms** (~4.57 s), min `4,512`, max `4,674`

### B) Warm-cache scaling sweep (`t = floor(n/2)+1`)

Source: `performance_metrics_local_laptop/perf_metrics_20260121_235942.csv`  
(`primes=0` because primes were pre-generated and reused)

Median timings (`duration_ms`):
- `n=3, t=2`: `aux 22,982`, `presign 1,609`, `sign 6`
- `n=5, t=3`: `aux 41,883`, `presign 3,936`, `sign 3`
- `n=10, t=6`: `aux 137,381`, `presign 12,340`, `sign 4`
- `n=20, t=11`: `aux 713,604`, `presign 58,921`, `sign 16`
- `n=30, t=16`: `aux 1,655,175`, `presign 127,580`, `sign 22`
- `n=50, t=26`: `aux 4,750,457`, `presign 336,675`, `sign 76`
- `n=75, t=38`: `aux 10,689,921`, `presign 768,115`, `sign 115`

### C) Crash records observed in real runs

Crash markers are present in:
- `performance_metrics_local_laptop/perf_metrics_20260120_214158.csv`
- `performance_metrics_local_laptop/perf_metrics_20260120_214528.csv`

Both files record:
- per-party `FAIL_CRASH`
- global row `FAIL,3,2,CRASH`

So this repository includes both successful scaling runs and explicit crash cases in raw metrics.

Direct takeaway from measured data:
- Prime generation is the dominant cost in cold-start runs.
- Pre-generating/reusing primes removes a large startup bottleneck and makes scaling trends clearer.
- With prime cost amortized, `aux` and `presign` become the main optimization targets (including commitment-related work in presign).

## 🖥️ Benchmark Environment (This Laptop)

The provided benchmark snapshots in this repo were run on the author’s current machine:

- **Host OS**: macOS 14.3 (Build 23D56)
- **Kernel**: Darwin 23.3.0 (arm64)
- **CPU**: Apple M2
- **CPU cores**: 8 physical / 8 logical
- **Memory**: 16 GB
- **Rust**: `rustc 1.91.1`
- **Cargo**: `cargo 1.91.1`
- **Toolchain**: `stable-aarch64-apple-darwin`
- **Repo commit sampled**: `67bb23e`

## 🌐 Replay Assumptions: Blocking vs Parallel

This benchmark is a **local replay/simulation-style setup**, not a full distributed deployment.

- Party processes are launched concurrently (parallel process model).
- However, heavy phases (especially prime generation / cryptographic preprocessing) can create strong CPU contention on one laptop.
- In that condition, execution may *behave like partial blocking* from the outside (slow scheduling, delayed progress), even though the protocol logic is still concurrent.
- The relay server is a single in-memory HTTP process, so transport behavior is simplified compared with production-grade messaging stacks.

In short: execution is architecturally parallel, but resource pressure can make observed timings look semi-blocking.

The project is also ready for cross-server deployment simulation (instead of single-host local replay). Running parties and relay across different machines can produce more realistic measurements by capturing network latency, jitter, and topology effects that are not fully visible in local-only runs.

## ⚠️ Limitations

- **Network model is simplified**: local HTTP relay differs from WAN, cross-region links, packet loss, and real TLS/load-balancer paths.
- **Single-host co-location**: server + all parties on one machine amplifies resource contention patterns that differ from multi-host clusters.
- **Signer selection is fixed in demo flow**: signers are `0..t-1` in current implementation, not a dynamic production policy.
- **Transaction/hash path is benchmark-focused**: message construction is tailored for test flow, not a full wallet or chain client integration.
- **Failure model is limited**: benchmarks primarily capture overload/timeout style failures, not full adversarial/byzantine infrastructure behavior.

## 🏭 Production Implications for Real CGGMP24 Use

Use these results as **directional performance baselines**, not absolute production SLO numbers.

What can be carried forward:
- Relative phase cost ordering (e.g., presign typically much heavier than final sign).
- Scaling trend intuition as `n` grows.
- Operational need for prime/precomputation caching.
- Prime generation is often the dominant time cost in practice; pre-generating and reusing primes can significantly reduce end-to-end runtime.
- Presign-path optimization (especially commitment-related processing and message handling) is a high-leverage area for further latency reduction.

What should not be directly extrapolated:
- End-to-end latency under real cross-host networks.
- Throughput under realistic orchestration, retries, and queue backpressure.
- Security/availability conclusions without adversarial and fault-injection testing.