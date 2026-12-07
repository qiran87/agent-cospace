#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
build_root="$(mktemp -d "${TMPDIR:-/tmp}/agent-cospace-server-build.XXXXXX")"
trap 'rm -rf "$build_root"' EXIT

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$repo_root/crates/agent-cospace-server/Cargo.toml" | head -1)"
host="$(rustc -vV | sed -n 's/^host: //p')"
if [[ -z "$version" || -z "$host" ]]; then
  echo 'Unable to determine server version or build target' >&2
  exit 1
fi

mkdir -p "$build_root/crates" "$build_root/migrations" "$repo_root/dist/server"
cp -R "$repo_root/crates/agent-cospace-server" "$build_root/crates/"
cp -R "$repo_root/crates/agent-cospace-protocol" "$build_root/crates/"
cp -R "$repo_root/migrations/server" "$build_root/migrations/"
cp "$repo_root/scripts/server/Cargo.lock" "$build_root/Cargo.lock"
cat > "$build_root/Cargo.toml" <<EOF
[workspace]
resolver = "2"
members = ["crates/agent-cospace-protocol", "crates/agent-cospace-server"]

[workspace.package]
version = "$version"
edition = "2021"
license = "MIT"

[workspace.dependencies]
anyhow = "1"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
EOF

export CARGO_TARGET_DIR="$repo_root/target/server-package"
cargo build --release --locked --manifest-path "$build_root/Cargo.toml"

package="agent-cospace-server-${version}-${host}"
package_root="$build_root/$package"
mkdir -p "$package_root/bin" "$package_root/config" "$package_root/docs"
cp "$CARGO_TARGET_DIR/release/agent-cospace-server" "$package_root/bin/"
cp "$repo_root/deploy/dev/server.toml.example" "$package_root/config/server.toml.example"
cp "$repo_root/deploy/dev/README.md" "$package_root/docs/README.md"
cp "$repo_root/docs/agent-cospace-recovery.md" "$package_root/docs/recovery.md"
cp "$build_root/Cargo.lock" "$package_root/docs/build-Cargo.lock"
cp "$repo_root/LICENSE" "$package_root/" 2>/dev/null || true

archive="$repo_root/dist/server/$package.tar.gz"
tar -C "$build_root" -czf "$archive" "$package"
if command -v shasum >/dev/null 2>&1; then
  shasum -a 256 "$archive" > "$archive.sha256"
else
  sha256sum "$archive" > "$archive.sha256"
fi
echo "$archive"
