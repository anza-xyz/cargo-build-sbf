use {
    assert_cmd::{Command, assert::Assert, cargo::cargo_bin_cmd},
    cargo_build_sbf::toolchain::{
        DEFAULT_PLATFORM_TOOLS_VERSION, DEFAULT_RUST_VERSION, get_base_rust_version,
    },
    predicates::prelude::*,
    std::{
        env,
        fs::{self, File},
        path::{Path, PathBuf},
        str::FromStr,
        thread,
        time::{Duration, Instant},
    },
};

#[macro_use]
extern crate serial_test;

#[cfg_attr(not(windows), allow(clippy::unnecessary_lazy_evaluations))]
fn platform_tools_path() -> PathBuf {
    let tools_path = env::var_os("HOME")
        .or_else(|| {
            #[cfg(windows)]
            {
                env::var_os("USERPROFILE")
            }

            #[cfg(not(windows))]
            {
                None
            }
        })
        .unwrap();
    PathBuf::from(tools_path)
        .join(".cache")
        .join("solana")
        .join("v1.59")
        .join("platform-tools")
}

fn should_install_tools() -> bool {
    let toolchain_path = platform_tools_path();
    let rust_path = toolchain_path.join("rust");
    let llvm_path = toolchain_path.join("llvm");
    let binaries = rust_path.join("bin");

    let rustc = binaries.join(if cfg!(windows) { "rustc.exe" } else { "rustc" });
    let cargo = binaries.join(if cfg!(windows) { "cargo.exe" } else { "cargo" });

    if !toolchain_path.try_exists().unwrap_or(false)
        || !rust_path.try_exists().unwrap_or(false)
        || !llvm_path.try_exists().unwrap_or(false)
        || !binaries.try_exists().unwrap_or(false)
        || !rustc.try_exists().unwrap_or(false)
        || !cargo.try_exists().unwrap_or(false)
    {
        return true;
    }

    let Ok(folder_metadata) = fs::metadata(rust_path) else {
        return true;
    };
    let Ok(creation_time) = folder_metadata.created() else {
        return true;
    };

    let now = std::time::SystemTime::now();
    let Ok(elapsed_time) = now.duration_since(creation_time) else {
        return true;
    };

    if elapsed_time.as_secs() > 300 {
        return true;
    }

    false
}

fn run_cargo_build(crate_name: &str, extra_args: &[&str], fail: bool) {
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let toml = cwd
        .join("tests")
        .join("crates")
        .join(crate_name)
        .join("Cargo.toml");
    let toml = format!("{}", toml.display());
    let mut args = vec!["-v", "--manifest-path", &toml];
    if should_install_tools() {
        args.push("--force-tools-install");
    }
    for arg in extra_args {
        args.push(arg);
    }
    if !extra_args.contains(&"--") {
        args.push("--");
    }
    args.push("-vv");
    let output = cargo_bin_cmd!("cargo-build-sbf")
        .env("RUST_LOG", "debug")
        .args(&args)
        .output()
        .unwrap();
    eprintln!("Test stdout\n{}\n", String::from_utf8_lossy(&output.stdout));
    eprintln!("Test stderr\n{}\n", String::from_utf8_lossy(&output.stderr));
    assert_eq!(!output.status.success(), fail);
}

fn clean_target(crate_name: &str) {
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let target = cwd
        .join("tests")
        .join("crates")
        .join(crate_name)
        .join("target");
    fs::remove_dir_all(target).expect("Failed to remove target dir");
}

#[test]
#[serial]
fn test_build() {
    run_cargo_build("noop", &[], false);
    clean_target("noop");
}

#[test]
#[serial]
fn test_dump() {
    // This test requires rustfilt.
    assert_cmd::Command::new("cargo")
        .args(["install", "rustfilt"])
        .assert()
        .success();
    run_cargo_build("noop", &["--dump"], false);
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let dump = cwd
        .join("tests")
        .join("crates")
        .join("noop")
        .join("target")
        .join("deploy")
        .join("noop-dump.txt");
    assert!(dump.exists());
    clean_target("noop");
}

#[test]
#[serial]
fn test_out_dir() {
    run_cargo_build("noop", &["--sbf-out-dir", "tmp_out"], false);
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let dir = cwd.join("tmp_out");
    assert!(dir.exists());
    fs::remove_dir_all("tmp_out").expect("Failed to remove tmp_out dir");
    clean_target("noop");
}

#[test]
#[serial]
fn test_target_dir() {
    let target_dir = "./temp-target-dir";
    run_cargo_build("noop", &["--lto", "--", "--target-dir", target_dir], false);
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let normal_target_dir = cwd.join("tests").join("crates").join("noop").join("target");
    assert!(!normal_target_dir.exists());
    let so_file = PathBuf::from_str(target_dir)
        .unwrap()
        .join("deploy")
        .join("noop.so");
    assert!(so_file.exists());
    fs::remove_dir_all(target_dir).expect("Failed to remove custom target dir");
}

#[test]
#[serial]
fn test_target_dir_equals_form() {
    let target_dir = "./temp-target-dir-eq";
    run_cargo_build(
        "noop",
        &["--lto", "--", &format!("--target-dir={target_dir}")],
        false,
    );
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let normal_target_dir = cwd.join("tests").join("crates").join("noop").join("target");
    assert!(!normal_target_dir.exists());
    let so_file = PathBuf::from_str(target_dir)
        .unwrap()
        .join("deploy")
        .join("noop.so");
    assert!(so_file.exists());
    fs::remove_dir_all(target_dir).expect("Failed to remove custom target dir");
}

#[test]
#[serial]
fn test_target_and_out_dir() {
    let target_dir = "./temp-target-dir";
    run_cargo_build(
        "noop",
        &["--sbf-out-dir", "tmp_out", "--", "--target-dir", target_dir],
        false,
    );
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let dir = cwd.join("tmp_out");
    assert!(dir.exists());
    fs::remove_dir_all("tmp_out").expect("Failed to remove tmp_out dir");
    let normal_target_dir = cwd.join("tests").join("crates").join("noop").join("target");
    assert!(!normal_target_dir.exists());
    fs::remove_dir_all(target_dir).expect("Failed to remove custom target dir");
}

#[test]
#[serial]
fn test_generate_child_script_on_failure() {
    run_cargo_build("fail", &["--generate-child-script-on-failure"], true);
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let scr = cwd
        .join("tests")
        .join("crates")
        .join("fail")
        .join("cargo-build-sbf-child-script-cargo.sh");
    assert!(scr.exists());
    fs::remove_file(scr).expect("Failed to remove script");
    clean_target("fail");
}

fn build_noop_and_readelf(arch: &str, patch: bool) -> Assert {
    let mut extra_args = vec!["--arch", arch];
    if patch {
        extra_args.push("--abi-v2");
    };

    run_cargo_build("noop", &extra_args, false);
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let bin = cwd
        .join("tests")
        .join("crates")
        .join("noop")
        .join("target")
        .join("deploy")
        .join("noop.so");
    let bin = bin.to_str().unwrap();
    let readelf = platform_tools_path()
        .join("llvm")
        .join("bin")
        .join("llvm-readelf");

    assert_cmd::Command::new(readelf).args(["-h", bin]).assert()
}

#[test]
#[serial]
fn test_sbpfv0() {
    let assert_v0 = build_noop_and_readelf("v0", false);
    assert_v0
        .stdout(predicate::str::contains(
            "Flags:                             0x0",
        ))
        .success();
    clean_target("noop");
}

#[test]
#[serial]
fn test_sbpfv1() {
    let assert_v1 = build_noop_and_readelf("v1", false);
    assert_v1
        .stdout(predicate::str::contains(
            "Flags:                             0x1",
        ))
        .success();
    clean_target("noop");
}

#[test]
#[serial]
fn test_sbpfv2() {
    let assert_v1 = build_noop_and_readelf("v2", false);
    assert_v1
        .stdout(predicate::str::contains(
            "Flags:                             0x2",
        ))
        .success();
    clean_target("noop");
}

#[test]
#[serial]
fn test_sbpfv3() {
    let assert_v1 = build_noop_and_readelf("v3", false);
    assert_v1
        .stdout(predicate::str::contains(
            "Flags:                             0x3",
        ))
        .success();
    clean_target("noop");
}

#[test]
#[serial]
fn test_regenerate_files() {
    let assert_v1 = build_noop_and_readelf("v3", false);
    assert_v1
        .stdout(predicate::str::contains(
            "Flags:                             0x3",
        ))
        .success();
    let assert_v0 = build_noop_and_readelf("v0", false);
    assert_v0
        .stdout(predicate::str::contains(
            "Flags:                             0x0",
        ))
        .success();
    let assert_v1 = build_noop_and_readelf("v3", false);
    assert_v1
        .stdout(predicate::str::contains(
            "Flags:                             0x3",
        ))
        .success();
    clean_target("noop");
}

#[test]
#[serial]
#[ignore]
fn test_sbpfv4() {
    let assert_v1 = build_noop_and_readelf("v4", false);
    assert_v1
        .stdout(predicate::str::contains(
            "Flags:                             0x4",
        ))
        .success();
    clean_target("noop");
}

#[test]
#[serial]
fn test_abi_v2_patch() {
    let assert_v1 = build_noop_and_readelf("v3", true);
    assert_v1
        .stdout(predicate::str::contains(
            "Flags:                             0x4",
        ))
        .success();
    clean_target("noop");
}

#[test]
#[serial]
fn test_package_metadata_tools_version() {
    run_cargo_build("package-metadata", &[], false);
    clean_target("package-metadata");
}

#[test]
#[serial]
fn test_workspace_metadata_tools_version() {
    run_cargo_build("workspace-metadata", &[], false);
    clean_target("workspace-metadata");
}

#[test]
#[serial]
fn test_invalid_metadata_tools_version() {
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let toml = cwd
        .join("tests")
        .join("crates")
        .join("invalid-metadata")
        .join("Cargo.toml");
    cargo_bin_cmd!("cargo-build-sbf")
        .arg("--manifest-path")
        .arg(toml)
        .assert()
        .failure()
        .stderr(predicate::str::contains("Invalid tools-version v1.5x"))
        .stderr(predicate::str::contains("panicked").not());
}

#[test]
#[serial]
fn test_base_rust_version() {
    // A non-default tools version names its toolchain from this. It used to
    // look for `rustc` instead of `rustc.exe` on Windows and return "".
    run_cargo_build("noop", &[], false);
    clean_target("noop");
    let version = get_base_rust_version(DEFAULT_PLATFORM_TOOLS_VERSION);
    assert_eq!(version, format!("rustc {DEFAULT_RUST_VERSION}"));
}

#[test]
#[serial]
#[cfg(not(windows))]
fn test_corrupted_toolchain() {
    run_cargo_build("noop", &[], false);

    fn assert_failed_command() {
        let cwd = env::current_dir().expect("Unable to get current working directory");
        let toml = cwd
            .join("tests")
            .join("crates")
            .join("noop")
            .join("Cargo.toml");
        let toml = format!("{}", toml.display());
        let args = vec!["--manifest-path", &toml];

        let output = cargo_bin_cmd!("cargo-build-sbf")
            .env("RUST_LOG", "debug")
            .args(&args)
            .output()
            .unwrap();

        assert!(
            String::from_utf8_lossy(&output.stderr).contains("The Solana toolchain is corrupted.")
        );
    }

    let bin_folder = platform_tools_path().join("rust").join("bin");
    fs::rename(bin_folder.join("cargo"), bin_folder.join("cargo_2"))
        .expect("Failed to rename file");

    assert_failed_command();

    fs::rename(bin_folder.join("cargo_2"), bin_folder.join("cargo"))
        .expect("Failed to rename file");
    fs::rename(bin_folder.join("rustc"), bin_folder.join("rustc_2"))
        .expect("Failed to rename file");

    assert_failed_command();

    fs::rename(&bin_folder, bin_folder.parent().unwrap().join("bin2"))
        .expect("Failed to rename file");

    assert_failed_command();

    fs::rename(bin_folder.parent().unwrap().join("bin2"), &bin_folder)
        .expect("Failed to rename file");
    let right_rust_folder = bin_folder.parent().unwrap();
    let wrong_rust_folder = right_rust_folder.parent().unwrap().join("rust_2");
    fs::rename(right_rust_folder, &wrong_rust_folder).expect("Failed to rename file");

    assert_failed_command();

    // Revert to the original name, so other tests can run correctly.
    fs::rename(wrong_rust_folder, right_rust_folder).expect("Failed to rename file");
}

#[test]
#[serial]
fn test_alternate_download() {
    let args = ["-v", "--install-only", "--force-tools-install"];
    let output = cargo_bin_cmd!("cargo-build-sbf")
        .env("RUST_LOG", "debug")
        .args(args)
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(&format!(
        "Installed platform-tools {DEFAULT_PLATFORM_TOOLS_VERSION} at {}",
        platform_tools_path().display()
    )));

    cargo_bin_cmd!("cargo-build-sbf")
        .arg("--install-only")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "platform-tools {DEFAULT_PLATFORM_TOOLS_VERSION} is already installed at {}",
            platform_tools_path().display()
        )));

    build_noop_and_readelf("v0", false);
}

#[test]
#[serial]
fn test_binaries_work() {
    let args = ["-v", "--install-only", "--force-tools-install"];
    let output = cargo_bin_cmd!("cargo-build-sbf")
        .env("RUST_LOG", "debug")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success());
    let platform_folder = platform_tools_path();
    let rust_bin_folder = platform_folder.join("rust").join("bin");
    let llvm_bin_folder = platform_folder.join("llvm").join("bin");
    for binary in ["llc", "clang"] {
        assert_cmd::Command::new(llvm_bin_folder.join(binary))
            .arg("--version")
            .assert()
            .success();
    }
    for binary in ["rustc", "cargo", "rustdoc"] {
        assert_cmd::Command::new(rust_bin_folder.join(binary))
            .arg("--version")
            .assert()
            .success();
    }
}

#[test]
fn test_version() {
    cargo_bin_cmd!("cargo-build-sbf")
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "Default platform-tools: {DEFAULT_PLATFORM_TOOLS_VERSION}\nDefault Rust: \
             {DEFAULT_RUST_VERSION}\n"
        )));
}

// ---------------------------------------------------------------------------
// Platform-tools installation tests.
// ---------------------------------------------------------------------------

fn tools_dir(test_name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("install")
        .join(test_name);
    // Ignore the error: the directory doesn't exist on the first run.
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn version_dir(dir: &Path) -> PathBuf {
    dir.join(DEFAULT_PLATFORM_TOOLS_VERSION)
}

fn target_path(dir: &Path) -> PathBuf {
    version_dir(dir).join("platform-tools")
}

fn staging_path(dir: &Path) -> PathBuf {
    version_dir(dir).join("platform-tools.partial")
}

fn is_complete_install(target_path: &Path) -> bool {
    let rustc = if cfg!(windows) { "rustc.exe" } else { "rustc" };
    target_path.join("rust").join("bin").join(rustc).is_file()
        && target_path.join("llvm").join("bin").is_dir()
}

fn install_process(dir: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cargo-build-sbf"));
    command
        .env("SOLANA_PLATFORM_TOOLS_DIR", dir)
        .arg("--install-only")
        .arg("--tools-version")
        .arg(DEFAULT_PLATFORM_TOOLS_VERSION);
    command
}

fn install_command(dir: &Path) -> Command {
    Command::from_std(install_process(dir))
}

#[test]
fn test_corrupted_install() {
    let dir = tools_dir("corrupted_install");
    let staging = staging_path(&dir);
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("archive.tar.bz2"), b"truncated download").unwrap();
    fs::write(staging.join("junk"), b"half-unpacked file").unwrap();
    assert!(staging.join("junk").exists());

    install_command(&dir).assert().success();

    assert!(is_complete_install(&target_path(&dir)));
    assert!(
        !target_path(&dir).join("junk").exists(),
        "files from the interrupted install must not end up in the toolchain"
    );
    assert!(
        !staging.exists(),
        "staging directory from the interrupted install should be removed"
    );

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[serial]
fn test_lockfile_contention() {
    const TIMEOUT: Duration = Duration::from_secs(600);
    const POLL_INTERVAL: Duration = Duration::from_millis(50);

    let dir = tools_dir("lockfile_contention");
    let target = target_path(&dir);

    let stderr_paths = [dir.join("first.stderr"), dir.join("second.stderr")];
    let mut children = stderr_paths.clone().map(|stderr_path| {
        install_process(&dir)
            .stderr(File::create(stderr_path).unwrap())
            .spawn()
            .unwrap()
    });

    let started = Instant::now();
    let mut statuses = [None, None];
    let mut corrupted_seen = false;
    while statuses.iter().any(Option::is_none) {
        if target.exists() && !is_complete_install(&target) {
            corrupted_seen = true;
        }
        for (child, status) in children.iter_mut().zip(statuses.iter_mut()) {
            if status.is_none() {
                *status = child.try_wait().unwrap();
            }
        }
        if started.elapsed() > TIMEOUT {
            for child in &mut children {
                let _ = child.kill();
            }
            panic!("installs did not finish within {TIMEOUT:?}");
        }
        thread::sleep(POLL_INTERVAL);
    }

    // Assert
    let stderrs = stderr_paths.map(|path| fs::read_to_string(path).unwrap());
    for (status, stderr) in statuses.iter().zip(&stderrs) {
        assert!(status.unwrap().success(), "install failed:\n{stderr}");
    }
    assert!(
        !corrupted_seen,
        "{target:?} was observed partially installed"
    );
    assert!(is_complete_install(&target));
    assert!(!staging_path(&dir).exists());

    // Exactly one process downloads; the other waits for the lock and then should find that it's
    // already installed
    let downloads = stderrs
        .iter()
        .filter(|stderr| stderr.contains("Downloading platform-tools"))
        .count();
    let waits = stderrs
        .iter()
        .filter(|stderr| stderr.contains("Waiting for another process"))
        .count();
    assert_eq!(downloads, 1, "stderr:\n{stderrs:#?}");
    assert_eq!(waits, 1, "stderr:\n{stderrs:#?}");

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[serial]
fn test_cargo_test_sbf_unmatched_package() {
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let toml = cwd
        .join("tests")
        .join("crates")
        .join("noop")
        .join("Cargo.toml");
    let toml = format!("{}", toml.display());
    // `no` and `file` are substrings of noop's package ID, but not its name.
    for spec in ["pkgA", "no", "file"] {
        cargo_bin_cmd!("cargo-test-sbf")
            .env("RUST_LOG", "debug")
            .args(["--manifest-path", &toml, "-p", spec])
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "`-p {spec}` did not match any Solana program package"
            )))
            .stderr(predicate::str::contains("test root package").not());
    }
}

#[test]
#[serial]
fn test_cargo_test_sbf_prints_test_output() {
    let cwd = env::current_dir().expect("Unable to get current working directory");
    let toml = cwd
        .join("tests")
        .join("crates")
        .join("noop")
        .join("Cargo.toml");
    // cargo-test-sbf takes cargo-build-sbf from PATH, so put the one under test first.
    let mut path = vec![
        Path::new(env!("CARGO_BIN_EXE_cargo-build-sbf"))
            .parent()
            .unwrap()
            .to_path_buf(),
    ];
    path.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    cargo_bin_cmd!("cargo-test-sbf")
        .env("PATH", env::join_paths(path).unwrap())
        .args(["--manifest-path", &format!("{}", toml.display())])
        .assert()
        .success()
        .stdout(predicate::str::contains("test result: ok"));
}
