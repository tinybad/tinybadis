# tinybadis

<img src="assets/icon.png" alt="tinybadis" width="96">

面向 Windows 10 x64 的 Redis 桌面客户端。使用说明、诊断入口和采样限制见 [中文使用指南](README_zh.md)。

This Windows preview adds a local diagnostics center, per-connection SCAN scheduling,
cluster sizing and expiration simulations, and change previews. Start in Metrics →
Overview → Diagnostics. See [NOTICE](NOTICE) for the upstream revision and attribution.
The historical upstream READMEs under docs/upstream are reference material only.
The maintained target in this derivative is Windows x64. The upstream publishing
workflows, store metadata and other platform packaging are not for this preview.

## Windows build

Use current stable Rust (1.100 or newer), Visual Studio 2022 C++ build tools,
a recent Windows SDK with fxc.exe, CMake, NASM and an x64 developer PowerShell.
Run `./build-windows.ps1`. Native builds use the SDK shader compiler.
Non-Windows cross builds without precompiled shaders embed the HLSL source
and use D3DCompile on first use. The supplied executable is an unsigned,
unoptimized x86_64-pc-windows-gnu development build with debug symbols stripped.

## Focused checks

Run `cargo test --locked --manifest-path qa/Cargo.toml` for host tests.
On Linux, with Python 3, redis-server and redis-cli in PATH and loopback ports
17849–17852 and 27850–27852 free, run `sh qa/run-local.sh` to include an isolated
10,000-key data set and a disposable three-primary cluster.
The QA harness imports the downstream Rust modules directly. It does not drive
the GPUI window or test upstream behavior. See [verification](VERIFY.md).
