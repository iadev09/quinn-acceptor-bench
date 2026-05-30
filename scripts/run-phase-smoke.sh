#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

cargo run -p quinn011-rustls023 --release -- \
  --samples 100 \
  --warmup 10 \
  --concurrency 1 \
  --csv \
  --phase-csv

cargo run -p quinn012-rustls024 --release -- \
  --mode single-config \
  --samples 100 \
  --warmup 10 \
  --concurrency 1 \
  --csv \
  --phase-csv

cargo run -p quinn012-rustls024 --release -- \
  --mode acceptor-default \
  --samples 100 \
  --warmup 10 \
  --concurrency 1 \
  --csv \
  --phase-csv

cargo run -p quinn012-rustls024 --release -- \
  --mode acceptor-selected \
  --samples 100 \
  --warmup 10 \
  --concurrency 1 \
  --csv \
  --phase-csv
