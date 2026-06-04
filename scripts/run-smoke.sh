#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

for provider in aws-lc ring; do
  cargo run -p quinn012-rustls024 --release -- \
    --provider "$provider" \
    --mode single-config \
    --samples 100 \
    --warmup 10 \
    --concurrency 1 \
    --csv

  cargo run -p quinn012-rustls024 --release -- \
    --provider "$provider" \
    --mode acceptor-default \
    --samples 100 \
    --warmup 10 \
    --concurrency 1 \
    --csv

  cargo run -p quinn012-rustls024 --release -- \
    --provider "$provider" \
    --mode acceptor-selected \
    --samples 100 \
    --warmup 10 \
    --concurrency 1 \
    --csv
done
