//! Build programs with Blueshift's upstream toolchain (nightly Rust and
//! `sbpf-linker`), through the `cargo-build-sbpf` library.

use {
    crate::{
        config::Config,
        post_processing::{
            create_folders, dump_program, generate_debug_objects, generate_release_objects,
            verify_program,
        },
        utils::spawn,
    },
    cargo_build_sbpf::{BuildError, BuildOptions, ProgramArtifact, SbpfArch},
    log::{error, info, warn},
    std::{
        ffi::OsString,
        path::{Path, PathBuf},
        process::{Command, exit},
    },
};

const TARGET: &str = "bpfel-unknown-none";

fn unsupported_options(config: &Config) -> Vec<&'static str> {
    let mut unsupported = vec![];
    if config.platform_tools_version.is_some() {
        unsupported.push("--tools-version");
    }
    if config.no_rustup_override {
        unsupported.push("--no-rustup-override");
    }
    if config.patch_binaries_for_nix.is_some() {
        unsupported.push("--patch-binaries-for-nix");
    }
    if config.generate_child_script_on_failure {
        unsupported.push("--generate-child-script-on-failure");
    }
    if config.lto {
        unsupported.push("--lto");
    }
    if config.sbf_stack_size.is_some() {
        unsupported.push("--sbf-stack-size");
    }
    if config.use_abi_v2 {
        unsupported.push("--abi-v2");
    }
    unsupported
}

fn sbpf_arch(arch: &str) -> Option<SbpfArch> {
    (arch == "v3").then_some(SbpfArch::V3)
}

/// Exit with an error if `config` asks for something a Blueshift build
/// doesn't support.
pub fn validate_config(config: &Config) {
    let unsupported = unsupported_options(config);
    if !unsupported.is_empty() {
        error!(
            "{} not supported with --toolchain blueshift",
            unsupported.join(", ")
        );
        exit(1);
    }
    if sbpf_arch(config.arch).is_none() {
        error!(
            "--arch {} is not supported with --toolchain blueshift. Only v3 is supported.",
            config.arch
        );
        exit(1);
    }
}

/// Installs or updates nightly Rust and `sbpf-linker`, and the nightly
/// components the build needs: `rust-src` for `-Z build-std`, and
/// `llvm-tools` for `llvm-objcopy`, which strips debug builds.
pub fn install_tools() {
    eprintln!("Installing the Blueshift toolchain (nightly Rust and sbpf-linker)");
    cargo_build_sbpf::cli::setup().unwrap_or_else(|err| {
        error!("Failed to install the Blueshift toolchain: {err:#}");
        exit(1);
    });
    // `setup` leaves the components to rustup's profile, which may not
    // include them.
    if !NightlyTools::find().is_some_and(|tools| tools.installed()) {
        spawn(
            Path::new("rustup"),
            [
                "component",
                "add",
                "rust-src",
                "llvm-tools",
                "--toolchain",
                "nightly",
            ],
            false,
        );
    }
}

/// What the build uses from nightly's sysroot, besides rustc.
struct NightlyTools {
    /// The standard library's source, which `-Z build-std` builds.
    rust_src: PathBuf,
    /// The host's tools from `llvm-tools`, such as `llvm-objcopy`.
    llvm_bin: PathBuf,
}

impl NightlyTools {
    /// Where the tools are, or would be once installed. `None` if nightly
    /// isn't installed.
    fn find() -> Option<Self> {
        let output = Command::new("rustup")
            .args(["run", "nightly", "rustc", "--print", "sysroot"])
            .args(["--print", "target-libdir"])
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines().map(|line| PathBuf::from(line.trim()));
        let sysroot = lines.next()?;
        // `<sysroot>/lib/rustlib/<host>/lib`: the host's tools are in `bin`
        // next to it.
        let llvm_bin = lines.next()?.parent()?.join("bin");
        Some(Self {
            rust_src: sysroot.join("lib/rustlib/src/rust/library/Cargo.lock"),
            llvm_bin,
        })
    }

    fn has_llvm_objcopy(&self) -> bool {
        self.llvm_bin
            .join(if cfg!(windows) {
                "llvm-objcopy.exe"
            } else {
                "llvm-objcopy"
            })
            .is_file()
    }

    fn has_rust_src(&self) -> bool {
        self.rust_src.is_file()
    }

    fn installed(&self) -> bool {
        self.has_rust_src() && self.has_llvm_objcopy()
    }
}

fn llvm_bin() -> PathBuf {
    NightlyTools::find()
        .filter(NightlyTools::has_llvm_objcopy)
        .map(|tools| tools.llvm_bin)
        .unwrap_or_else(|| {
            error!(
                "Nightly's llvm-tools component is not installed. Run `cargo build-sbf \
                 --toolchain blueshift --install-only` to install it."
            );
            exit(1);
        })
}

fn cargo_args(config: &Config) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![];
    if config.no_default_features {
        args.push("--no-default-features".into());
    }
    for feature in &config.features {
        args.push("--features".into());
        args.push(feature.into());
    }
    if config.quiet {
        args.push("--quiet".into());
    }
    if config.offline {
        args.push("--offline".into());
    }
    if let Some(jobs) = &config.jobs {
        args.push("--jobs".into());
        args.push(jobs.into());
    }
    if config.workspace {
        args.push("--workspace".into());
    }
    if config.optimize_size {
        args.push("--config".into());
        args.push(format!(r#"target.{TARGET}.rustflags=["-C", "opt-level=s"]"#).into());
    }
    args.extend(config.cargo_args.iter().map(OsString::from));
    args
}

/// Builds the programs in `root_dir` and places them, with their keypairs, in
/// the deploy directory.
///
/// `programs` are the manifests of the packages whose programs to publish:
/// anything else Cargo links, such as a dependency's cdylib, is left alone.
pub fn build(config: &Config, root_dir: &Path, target_directory: &Path, programs: &[PathBuf]) {
    if config.no_default_features {
        info!("No default features");
    }
    if !config.features.is_empty() {
        info!("Features: {}", config.features.join(" "));
    }

    let mut options = BuildOptions::new(root_dir);
    options.arch = sbpf_arch(config.arch);
    options.debug = config.debug;
    options.verbose = config.verbose;
    options.cargo_args = cargo_args(config);

    let uses_llvm_tools = config.debug || config.dump;
    if config.force_tools_install
        || (!config.skip_tools_install
            && !NightlyTools::find().is_some_and(|tools| {
                tools.has_rust_src() && (!uses_llvm_tools || tools.has_llvm_objcopy())
            }))
    {
        install_tools();
    }
    let output = match cargo_build_sbpf::build(&options) {
        Err(BuildError::ToolchainUnavailable(problem)) if !config.skip_tools_install => {
            eprintln!("{problem}");
            install_tools();
            cargo_build_sbpf::build(&options)
        }
        result => result,
    };
    let output = output.unwrap_or_else(|err| {
        match err {
            BuildError::CargoFailed(status) => exit(status.code().unwrap_or(1)),
            BuildError::ToolchainUnavailable(problem) => error!(
                "{problem} Run `cargo build-sbf --toolchain blueshift --install-only` to install \
                 it."
            ),
            BuildError::Other(err) => error!("{err:#}"),
        }
        exit(1);
    });

    let sbf_out_dir = config
        .sbf_out_dir
        .clone()
        .unwrap_or_else(|| target_directory.join("deploy"));
    let published: Vec<_> = output
        .programs
        .iter()
        .filter(|program| programs.contains(&program.manifest_path))
        .collect();
    if published.is_empty() && config.dump {
        warn!("Note: --dump is only available for crates with a cdylib target");
    }
    for program in published {
        post_process(config, &sbf_out_dir, program);
    }
}

/// Places a linked program and its keypair in the deploy directory.
///
/// Release builds are published as linked, while debug builds are stripped with
/// nightly's `llvm-objcopy`, as for platform-tools.
fn post_process(config: &Config, sbf_out_dir: &Path, program: &ProgramArtifact) {
    let sbf_out_dir = sbf_out_dir.to_path_buf();
    let sbf_debug_dir = sbf_out_dir.join("debug");
    create_folders(config, &sbf_out_dir, &sbf_debug_dir);

    let keypair_name = format!("{}-keypair.json", program.name);
    let deploy_keypair = sbf_out_dir.join(&keypair_name);
    let debug_keypair = sbf_debug_dir.join(&keypair_name);

    let program_so = if config.debug {
        generate_debug_objects(
            config,
            &sbf_debug_dir,
            &format!("{}.so", program.name),
            &program.elf_path,
            &deploy_keypair,
            &debug_keypair,
            &program.name,
            &llvm_bin(),
        )
    } else {
        generate_release_objects(
            config,
            &sbf_out_dir,
            &program.elf_path,
            &deploy_keypair,
            &debug_keypair,
            &program.name,
            None,
        )
    };
    if config.dump {
        let llvm_bin = llvm_bin();
        dump_program(
            config,
            &llvm_bin.join("llvm-readobj"),
            &llvm_bin.join("llvm-objdump"),
            &program.elf_path,
            &sbf_out_dir.join(format!("{}-dump.txt", program.name)),
        );
    }

    verify_program(&program.elf_path);
    if !config.debug {
        info!("To deploy this program:");
        info!("  $ solana program deploy {}", program_so.display());
        info!("The program address will default to this keypair (override with --program-id):");
        info!("  {}", deploy_keypair.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_tools_options_are_unsupported() {
        assert!(unsupported_options(&Config::default()).is_empty());
        let config = Config {
            platform_tools_version: Some("v1.53"),
            no_rustup_override: true,
            lto: true,
            use_abi_v2: true,
            ..Config::default()
        };
        assert_eq!(
            unsupported_options(&config),
            [
                "--tools-version",
                "--no-rustup-override",
                "--lto",
                "--abi-v2"
            ]
        );
    }

    #[test]
    fn only_v3_supported() {
        assert_eq!(sbpf_arch("v3"), Some(SbpfArch::V3));
        for arch in ["v0", "v1", "v2", "v4"] {
            assert_eq!(sbpf_arch(arch), None);
        }
    }

    #[test]
    fn options_become_cargo_args_before_the_users() {
        let config = Config {
            cargo_args: vec!["-p", "program"],
            features: vec!["a".into(), "b".into()],
            no_default_features: true,
            jobs: Some("4".into()),
            workspace: true,
            optimize_size: true,
            ..Config::default()
        };
        assert_eq!(
            cargo_args(&config),
            [
                "--no-default-features",
                "--features",
                "a",
                "--features",
                "b",
                "--jobs",
                "4",
                "--workspace",
                "--config",
                r#"target.bpfel-unknown-none.rustflags=["-C", "opt-level=s"]"#,
                "-p",
                "program",
            ]
            .map(OsString::from)
        );
    }
}
