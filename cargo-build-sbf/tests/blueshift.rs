//! Builds with `--toolchain blueshift`: nightly Rust and sbpf-linker, without
//! platform-tools. The tests install that toolchain if it's missing.
//!
//! `sbpf-linker` doesn't support Windows.
#![cfg(not(windows))]

use {
    assert_cmd::cargo::cargo_bin_cmd,
    predicates::prelude::*,
    solana_sbpf::{
        elf::Executable,
        memory_region::MemoryMapping,
        program::{BuiltinProgram, SBPFVersion},
        vm::{Config, ContextObject},
    },
    std::{
        env, fs,
        path::{Path, PathBuf},
        process::Output,
        ptr::NonNull,
        sync::Arc,
    },
};

#[macro_use]
extern crate serial_test;

const CRATE: &str = "blueshift-noop";
const PROGRAM: &str = "blueshift_noop";

fn crate_dir() -> PathBuf {
    env::current_dir()
        .expect("Unable to get current working directory")
        .join("tests")
        .join("crates")
        .join(CRATE)
}

// Used to make sure no platform-tools was installed.
fn platform_tools_dir() -> PathBuf {
    let dir = crate_dir().join("target").join("platform-tools-cache");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build(platform_tools_dir: &Path, extra_args: &[&str]) -> Output {
    let toml = crate_dir().join("Cargo.toml");
    let output = cargo_bin_cmd!("cargo-build-sbf")
        .env("RUST_LOG", "debug")
        .env("SOLANA_PLATFORM_TOOLS_DIR", platform_tools_dir)
        .args(["--toolchain", "blueshift", "-v", "--manifest-path"])
        .arg(&toml)
        .args(extra_args)
        .output()
        .unwrap();
    eprintln!("Test stdout\n{}\n", String::from_utf8_lossy(&output.stdout));
    eprintln!("Test stderr\n{}\n", String::from_utf8_lossy(&output.stderr));
    output
}

fn clean_target() {
    fs::remove_dir_all(crate_dir().join("target")).expect("Failed to remove target dir");
}

/// Loads `program` the way the runtime does, and returns its SBPF version.
fn sbpf_version(program: &Path) -> SBPFVersion {
    struct LoadOnly;
    impl ContextObject for LoadOnly {
        fn consume(&mut self, _amount: u64) {}
        fn get_remaining(&self) -> u64 {
            0
        }
        fn active_mapping_ptr(&mut self) -> NonNull<MemoryMapping> {
            unreachable!("programs are only loaded, not run")
        }
    }

    let elf = fs::read(program).unwrap();
    let config = Config {
        enabled_sbpf_versions: SBPFVersion::V0..=SBPFVersion::V3,
        ..Config::default()
    };
    let loader = Arc::new(BuiltinProgram::<LoadOnly>::new_loader(config));
    Executable::load(&elf, loader)
        .unwrap_or_else(|err| panic!("failed to load {}: {err:?}", program.display()))
        .get_sbpf_version()
}

/// Whether `program` still has DWARF debug information.
fn has_debug_info(program: &Path) -> bool {
    let elf = fs::read(program).unwrap();
    elf.windows(b".debug_info".len())
        .any(|name| name == b".debug_info")
}

fn assert_no_platform_tools(platform_tools_dir: &Path) {
    assert_eq!(
        fs::read_dir(platform_tools_dir).unwrap().count(),
        0,
        "platform-tools were installed for a Blueshift build"
    );
}

#[test]
#[serial]
fn test_blueshift_build() {
    let platform_tools_dir = platform_tools_dir();
    let output = build(&platform_tools_dir, &["--arch", "v3"]);
    assert!(output.status.success());

    let deploy = crate_dir().join("target").join("deploy");
    let program = deploy.join(format!("{PROGRAM}.so"));
    let linked = crate_dir()
        .join("target")
        .join("bpfel-unknown-none")
        .join("release")
        .join(format!("lib{PROGRAM}.so"));
    assert_eq!(fs::read(&program).unwrap(), fs::read(linked).unwrap());
    assert_eq!(sbpf_version(&program), SBPFVersion::V3);
    assert!(!has_debug_info(&program));
    assert!(deploy.join(format!("{PROGRAM}-keypair.json")).is_file());
    assert_no_platform_tools(&platform_tools_dir);
    clean_target();
}

#[test]
#[serial]
fn test_blueshift_debug_build() {
    let platform_tools_dir = platform_tools_dir();
    let output = build(&platform_tools_dir, &["--debug"]);
    assert!(output.status.success());

    let deploy = crate_dir().join("target").join("deploy");
    let debug = deploy.join("debug");
    let stripped = debug.join(format!("{PROGRAM}.so"));
    let unstripped = debug.join(format!("{PROGRAM}.so.debug"));
    assert_eq!(sbpf_version(&stripped), SBPFVersion::V3);
    assert_eq!(sbpf_version(&unstripped), SBPFVersion::V3);
    assert!(!has_debug_info(&stripped));
    assert!(has_debug_info(&unstripped));
    assert!(debug.join(format!("{PROGRAM}-keypair.json")).is_file());
    assert!(!deploy.join(format!("{PROGRAM}.so")).exists());
    assert_no_platform_tools(&platform_tools_dir);
    clean_target();
}

#[test]
#[serial]
fn test_blueshift_sbf_out_dir() {
    let platform_tools_dir = platform_tools_dir();
    let out_dir = crate_dir().join("target").join("custom-out");
    let output = build(
        &platform_tools_dir,
        &["--sbf-out-dir", out_dir.to_str().unwrap()],
    );
    assert!(output.status.success());

    assert_eq!(
        sbpf_version(&out_dir.join(format!("{PROGRAM}.so"))),
        SBPFVersion::V3
    );
    assert!(out_dir.join(format!("{PROGRAM}-keypair.json")).is_file());
    clean_target();
}

#[test]
#[serial]
fn test_blueshift_dump() {
    // This test requires rustfilt.
    assert_cmd::Command::new("cargo")
        .args(["install", "rustfilt"])
        .assert()
        .success();
    let output = build(&platform_tools_dir(), &["--dump"]);
    assert!(output.status.success());

    let dump = crate_dir()
        .join("target")
        .join("deploy")
        .join(format!("{PROGRAM}-dump.txt"));
    let dump = fs::read_to_string(dump).unwrap();
    assert!(dump.contains("ELF Header"));
    assert!(dump.contains("Disassembly of section"));
    clean_target();
}

#[test]
#[serial]
fn test_blueshift_optimize_size() {
    let output = build(&platform_tools_dir(), &["--optimize-size"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("-C opt-level=s"));

    let program = crate_dir()
        .join("target")
        .join("deploy")
        .join(format!("{PROGRAM}.so"));
    assert_eq!(sbpf_version(&program), SBPFVersion::V3);
    clean_target();
}

#[test]
fn test_blueshift_rejects_platform_tools_options() {
    for (args, message) in [
        (
            &["--tools-version", "v1.53", "--lto"][..],
            "--tools-version, --lto not supported with --toolchain blueshift",
        ),
        (
            &["--arch", "v0"][..],
            "--arch v0 is not supported with --toolchain blueshift. Only v3 is supported.",
        ),
    ] {
        cargo_bin_cmd!("cargo-build-sbf")
            .args(["--toolchain", "blueshift"])
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(message));
    }
}

#[test]
fn test_unknown_toolchain() {
    cargo_bin_cmd!("cargo-build-sbf")
        .args(["--toolchain", "gcc"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("\"gcc\" isn't a valid value"));
}
