#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

for provider in aws-lc ring; do
  cargo run -p quinn012-rustls024 --release -- \
    --provider "$provider" \
    --mode single-config \
    --samples 1000 \
    --warmup 100 \
    --concurrency 1 \
    --csv

  cargo run -p quinn012-rustls024 --release -- \
    --provider "$provider" \
    --mode acceptor-default \
    --samples 1000 \
    --warmup 100 \
    --concurrency 1 \
    --csv

  cargo run -p quinn012-rustls024 --release -- \
    --provider "$provider" \
    --mode acceptor-selected \
    --samples 1000 \
    --warmup 100 \
    --concurrency 1 \
    --csv
done
