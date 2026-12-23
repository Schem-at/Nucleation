# Nucleation Tick Engine — Fabric 26.3 Server Mod

This module builds `nucleation-tick-*.jar`, the primary **Fabric 26.3** server-side mod powered by Nucleation's native Rust `mc-tick` + Cranelift JIT engine.

> **Full install instructions, quickstart, and complete `/nuc` command reference live in [`minecraft/README.md`](../README.md).**

## Build

From the unified [`minecraft/`](../) Gradle workspace:

```bash
cd minecraft
./gradlew :fabric-server:build --no-daemon
```

Output JAR: `minecraft/fabric-server/build/libs/nucleation-tick-*.jar` (automatically bundles `:common` and any platform native libraries staged under `minecraft/fabric-server/natives/`).

To rebuild the native JNI library from Rust first:

```bash
cargo build --release -p mc-tick-jni
```
