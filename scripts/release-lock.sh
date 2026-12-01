#!/usr/bin/env bash
# Resolves the base image tags to digests, writes deploy/release.lock and pins the ARG defaults of
# both Dockerfiles. Needs registry access. DESK_IMAGE / RESEARCH_IMAGE lines are added by release
# engineering once images are published; until then `deskctl init` uses the local tags.
set -euo pipefail
cd "$(dirname "$0")/.."

images=(
  "PG_IMAGE=postgres:16"
  "DEBIAN_IMAGE=debian:bookworm-slim"
  "PYTHON_IMAGE=python:3.13-slim"
  "NODE_IMAGE=node:25-slim"
  "RUST_IMAGE=rust:1-bookworm"
  "UV_IMAGE=ghcr.io/astral-sh/uv:0.10.8"
  "OLLAMA_IMAGE=ollama/ollama:latest"
)

lock="$(mktemp)"
trap 'rm -f "$lock" "$lock.dockerfile"' EXIT
echo "# Base images pinned by digest. Regenerate with scripts/release-lock.sh." >"$lock"
for pair in "${images[@]}"; do
  key="${pair%%=*}" tag="${pair#*=}"
  digest="$(docker buildx imagetools inspect "$tag" | awk '/^Digest:/ && !d {d=$2} END {print d}')"
  [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "no digest for $tag" >&2; exit 1; }
  echo "$key=$tag@$digest" >>"$lock"
  for file in Dockerfile.desk Dockerfile.research; do
    sed "s|^ARG $key=.*|ARG $key=$tag@$digest|" "$file" >"$lock.dockerfile"
    cat "$lock.dockerfile" >"$file"
  done
  echo "$key $digest"
done
cat "$lock" >deploy/release.lock
