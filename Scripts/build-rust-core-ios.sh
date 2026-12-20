#!/usr/bin/env bash
# Builds the Rust image pipeline for iOS device + simulator and packages it as
# AppPackage/RustCore/EhPandaCore.xcframework for ImageClient's binary target.
set -euo pipefail

cd "$(dirname "$0")/.."

export PATH="$HOME/.cargo/bin:$PATH"
export IPHONEOS_DEPLOYMENT_TARGET=27.0

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found; install Rust first" >&2
  exit 1
fi

rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios

cargo build --manifest-path rust/Cargo.toml --release --target aarch64-apple-ios -p ehpanda-ffi
cargo build --manifest-path rust/Cargo.toml --release --target aarch64-apple-ios-sim -p ehpanda-ffi
cargo build --manifest-path rust/Cargo.toml --release --target x86_64-apple-ios -p ehpanda-ffi

SIM_LIB="rust/target/libehpanda_ffi_sim.a"
lipo -create \
  rust/target/aarch64-apple-ios-sim/release/libehpanda_ffi.a \
  rust/target/x86_64-apple-ios/release/libehpanda_ffi.a \
  -output "$SIM_LIB"

rm -rf AppPackage/RustCore
mkdir -p AppPackage/RustCore
xcodebuild -create-xcframework \
  -library rust/target/aarch64-apple-ios/release/libehpanda_ffi.a \
  -headers rust/include/EhPandaCore \
  -library "$SIM_LIB" \
  -headers rust/include/EhPandaCore \
  -output AppPackage/RustCore/EhPandaCore.xcframework

rm -f "$SIM_LIB"
echo "Built AppPackage/RustCore/EhPandaCore.xcframework"
