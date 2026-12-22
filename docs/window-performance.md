# Phase 96 native window benchmark

On this Linux x64 worker, the median for a 3,000-row running sum and count fell from 730.195 ms to 3.677 ms. The comparison uses the same [synthetic fixture and Rust driver](../examples/window_bench.rs) compiled against the local phase 90 and phase 96 sources with Rust 1.100.1 in the locked release profile. The measurements describe this query and host only.

| Build | Rows | Median execution (ms) | Peak after seeding (MiB) | Overall peak (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Phase 90 | 1,000 | 77.925 | 6.6 | 6.9 |
| Phase 90 | 3,000 | 730.195 | 8.1 | 10.0 |
| Phase 96 | 1,000 | 0.952 | 6.8 | 7.1 |
| Phase 96 | 3,000 | 3.677 | 8.1 | 9.6 |
| Phase 96 | 10,000 | 11.835 | 12.7 | 18.9 |
| Phase 96 | 50,000 | 73.851 | 39.1 | 71.4 |
| Phase 96 | 100,000 | 154.737 | 71.9 | 137.1 |

Each row in the table represents a fresh process. The driver inserts batches of 500 rows, prepares one query, warms it up once and times five executions. It validates every ID, running sum and count after each execution. Timings include row materialization and conversion to the Rust JSON result. Setup and validation run outside the timed section. Memory is the Linux process high-water mark from VmHWM, including database state and results. [Raw samples](window-performance.json) include sorted microsecond durations and peak memory in KiB.

The earlier implementation cloned and rescanned each running frame. The new implementation uses prefix sums and counts for integer inputs and queues for moving minima and maxima. It still sorts partitions and materializes results. Decimal sums and averages may still scan each frame. Only phase 96 was measured above 3,000 rows.

To reproduce phase 96 from the repository root, run the following commands.

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked --example window_bench
for n in 1000 3000 10000 50000 100000; do
  "$CARGO_TARGET_DIR/release/examples/window_bench" "$n"
done
```
