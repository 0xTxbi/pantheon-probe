# PantheonProbe

[![License](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

PantheonProbe is a Rust network diagnostics CLI for measuring latency, packet
loss, jitter, DNS resolution time, and HTTP transfer throughput. It supports
single runs, repeated watch mode, an interactive terminal dashboard, and local
history for comparing results over time.

## Installation

PantheonProbe requires Rust 1.88 or newer when building from source.

```sh
cargo install pantheon-probe
```

## Commands

Run a measurement:

```sh
pantheon-probe run -t 1.1.1.1
```

Run a fuller bandwidth test profile:

```sh
pantheon-probe run -t 1.1.1.1 --profile full
```

Tune calibrated throughput measurements:

```sh
pantheon-probe run -t 1.1.1.1 \
  --bandwidth-warmup-runs 2 \
  --target-transfer-duration-ms 3000 \
  --max-download-size-bytes 64000000 \
  --max-upload-size-bytes 16000000 \
  --transfer-attempts 3 \
  --transfer-timeout-seconds 45
```

Watch repeated measurements:

```sh
pantheon-probe watch -t 1.1.1.1 --interval 30
```

Launch the terminal dashboard:

```sh
pantheon-probe tui -t 1.1.1.1 --interval 30
```

The dashboard runs probes in the background while keeping keyboard controls
responsive. It includes KPI cards, overview/detail/history views, recent-run
context, trend summaries, and keyboard controls:

- `tab`: cycle views
- `1`: overview
- `2`: full report
- `3`: history and trend
- `4`: controls and runtime config
- `space`: pause or resume auto-refresh
- `?` or `h`: toggle help overlay
- `+` or `=`: increase refresh interval
- `-` or `_`: decrease refresh interval
- `r`: refresh immediately
- `c`: cancel the active background probe
- `q`: quit

Smoke-test terminal dashboard startup without entering the interactive UI:

```sh
pantheon-probe tui -t 1.1.1.1 --smoke
```

Show available throughput providers and profiles:

```sh
pantheon-probe providers
```

Show recent saved runs:

```sh
pantheon-probe history -t 1.1.1.1 --limit 5
```

Export saved runs:

```sh
pantheon-probe export -t 1.1.1.1 --format csv
```

Compare the latest two runs for a target:

```sh
pantheon-probe compare -t 1.1.1.1
```

Compare two specific saved runs:

```sh
pantheon-probe compare --previous-id 1777210123095-1-1-1-1 --current-id 1777210223714-1-1-1-1
```

Save the latest run for a target as a named baseline:

```sh
pantheon-probe baseline set --name home --target 1.1.1.1
```

Check the latest run against that baseline:

```sh
pantheon-probe baseline check --name home
```

Run a fresh probe and immediately check it against a baseline:

```sh
pantheon-probe run -t 1.1.1.1 --baseline home
```

Summarize whether recent runs are improving or degrading:

```sh
pantheon-probe trend -t 1.1.1.1 --limit 10
```

Use JSON output for automation:

```sh
pantheon-probe run -t 1.1.1.1 --json
```

Use custom throughput endpoints:

```sh
pantheon-probe run -t example.com \
  --provider custom \
  --download-url https://downloads.example.com/file.bin \
  --upload-url https://uploads.example.com/sink
```

Use multiple custom endpoint candidates:

```sh
pantheon-probe run -t example.com \
  --download-url https://downloads.example.com/a.bin \
  --upload-url https://uploads.example.com/a \
  --download-url https://downloads.example.com/b.bin \
  --upload-url https://uploads.example.com/b
```

## Storage

PantheonProbe saves probe runs under `~/.pantheon-probe/runs` by default.
Named baselines are saved under `~/.pantheon-probe/baselines`.

To override the storage location:

```sh
PANTHEON_PROBE_HOME=/path/to/data pantheon-probe history
```

## Measurements

- `ping`: sent, received, packet loss, min, avg, median, p95, max, stddev, and
  jitter
- `dns`: resolution time and resolved addresses
- `bandwidth`: profile-driven HTTP download and upload runs with endpoint
  health checks, provider-aware sizing, selected-endpoint metadata, and
  aggregate stats
- `baseline`: named saved-run snapshots with threshold checks for latency,
  packet loss, DNS, download, and upload regressions
- `trend`: recent-run interpretation for improving, stable, degrading, or mixed
  connection behavior

## Notes

- Ping measurements currently shell out to the system `ping` command.
- Throughput checks support `quick`, `standard`, and `full` profiles.
- Throughput measurements run warmup samples, calibrate payload size toward a
  target transfer duration, then report only the measured samples in headline
  download and upload stats.
- The built-in bandwidth provider defaults to Cloudflare speed test URLs, and
  custom endpoints can override it.
- When multiple endpoint candidates are available, PantheonProbe checks
  endpoint availability first and runs throughput against the lowest-latency
  healthy endpoint.

## Validation

Before a release, run:

```sh
cargo fmt --check
cargo test --locked --all-targets
cargo clippy --all-targets --all-features -- -D warnings
cargo audit --no-fetch --deny warnings
cargo package --locked
cargo publish --locked --dry-run
```

## Issues

If you hit a bug or want a feature, [open an issue](https://github.com/0xTxbi/pantheon-probe/issues).
