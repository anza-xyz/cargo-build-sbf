# cargo-build-sbf

This repository holds the code for both `cargo-build-sbf` and `cargo-test-sbf` tools used to
build Rust programs for Solana.

Despite the name, the files for the C SDK are also contained here.

## Installation

We bundled `cargo-build-sbf` and `cargo-test-sbf` in the same package, so their installation
is only a single command:

```
cargo install cargo-build-sbf
```

The C SDK consists of a tarball `sbf-sdk.tar.bz2` containing the necessary files to build a 
C program for Solana. Its releases are independently posted on the GitHub releases page.

## Platform Tools

To see which version of platform-tools a given version of `cargo-build-sbf`
uses by default, run `cargo build-sbf --version` or check out the release
notes.

You can override the platform-tools version on the command-line:

```
cargo build-sbf --tools-version v1.53
```

You can also pin it in the package manifest:

```toml
[package.metadata.solana]
tools-version = "v1.53"
```

The same key works under `[workspace.metadata.solana]`. When both are set and
disagree, the package value wins and a warning is emitted. `--tools-version`
overrides both.

Platform-tools are cached under `$HOME/.cache/solana`. Set
`SOLANA_PLATFORM_TOOLS_DIR` to use a fixed directory instead, for example to
share a pre-provisioned toolchain across CI jobs or in a read-only home:

```
export SOLANA_PLATFORM_TOOLS_DIR=/opt/solana-platform-tools
```

## Blueshift toolchain

`cargo build-sbf` can build programs with [Blueshift's upstream
toolchain](https://github.com/blueshift-gg/cargo-build-sbpf), nightly Rust
and `sbpf-linker`, instead of platform-tools:

```
cargo build-sbf --toolchain blueshift
cargo test-sbf --toolchain blueshift
```

The default is `--toolchain platform-tools`.

`--toolchain blueshift` doesn't work on Windows, where `sbpf-linker` isn't
supported.

With `--toolchain blueshift`, platform-tools are neither installed nor linked
into rustup. The first build installs what it needs instead: the nightly
toolchain with its `rust-src` and `llvm-tools` components, and `sbpf-linker`
(through `cargo-binstall`).
`--install-only`, `--force-tools-install` and `--skip-tools-install` apply to
that toolchain.

The toolchain builds for the `bpfel-unknown-none` target, which has no
standard library, so programs must be `no_std` and define a panic handler:

```rust
#![cfg_attr(target_arch = "bpf", no_std)]

#[cfg(target_arch = "bpf")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
```

It builds only for `--arch v3`.

These options, specific to platform-tools, are rejected:

* `--tools-version`
* `--no-rustup-override`
* `--patch-binaries-for-nix`
* `--lto`
* `--sbf-stack-size`
* `--abi-v2`
* `--generate-child-script-on-failure`

These options are supported:

* `--dump` writes the same ELF dump as with platform-tools, which requires
  `rustfilt`.
* `--optimize-size` builds with `opt-level=s`. LLVM 23 has no separate size
  pipeline, so the linker optimizes with the default pipeline, guided by the
  size attributes rustc emits.

Programs go to the same deploy directory as with platform-tools, with a
keypair. Release builds are published as linked, while debug builds are
stripped with nightly's `llvm-objcopy`, as for platform-tools.

## SBFPv3 migration

> [!IMPORTANT]  
> Solana is deprecating SBPF versions v0, v1, and v2 in favor of SBPFv3 that enhances cluster security and improves
> network performance.
>
> The deployment of SBPF versions v0, v1 and v2 is going to be blocked once SIMD-500 is activated. It is scheduled for
> activation in Agave v4.3.

The table below shows the minimum versions of each program component:

| Component                         | Minimum compatible version           |
|-----------------------------------|--------------------------------------|
| Platform tools                    | v1.53 (minimum), v1.56 (recommended) |
| cargo-build-sbf                   | v4.2.0                               |
| Solana CLI                        | v4.0.0                               |
| Solana SDK (define-syscall crate) | v2.3.0                               |
| Pinocchio                         | v0.10                                |

To build a program for SBPFv3, make sure you have the versions pointed above or newer, and run
`cargo-build-sbf --arch v3`.

Platform tools v1.53 is the first one that contains SBPFv3, however, we recommend using v1.56 
because it brings important bug fixes for all SBPF versions, while keeping the same Rust 1.89.0
that ships with v1.53.

If you are using an outdated version of cargo-build-sbf, try updating it by running 
`cargo install cargo-build-sbf --force`.

SBPFv3 does not support undefined symbols. If any external or unresolved symbol is not resolved at link time,
compilation will error like the following. An undefined symbol in SBPFv3 generates an instruction `call -1`, 
resulting in an infinite loop and the `CallDepthExceeded` error during execution. Syscalls must follow the
[static standard](https://github.com/anza-xyz/solana-sdk/blob/master/define-syscall/src/lib.rs).

```
error: linking with `rust-lld` failed: exit status: 1
[..]
  = note: some arguments are omitted. use `--verbose` to show all linker arguments
  = note: rust-lld: error: undefined symbol: sol_log_
```


To check the SBPF version your program was built for, run:

```
$ readelf program.so --header | grep Flags:
  Flags:                             0x0
  Key to Flags:
```

The first line on the output indicates the version. You'll see `Flags: 0x0` for SBPFv0, `Flags: 0x1` for SBPFv1,
`Flags: 0x2` for SBPFv2, and `Flags: 0x3` for SBPFv3.

On MacOS, `binutils` is available at `/opt/homebrew/opt/binutils/bin/readelf` after installing it with
`brew install binutils`.

Keep an eye on this page, as we may bring SBPFv3 compatibility to more versions of such components to ensure a
smooth migration.

## ALU32 (unstable)

The SBPF target supports the ALU32 feature. It enables 32-bit arithmetic operations in SBF, without requiring 
software emulation using 64-bit operands.

Programs can be built with such a feature by running `RUSTFLAGS= -C target-feature=+alu32 cargo-build-sbf`. 

The feature, however, is unstable for all SBPF versions, except SBPFv2, even though the compiler might not warn 
about its instability. We do not recommend its usage, because internal benchmarks showed it produces larger programs
that consume more CUs than their counterparts built without ALU32 instructions.
