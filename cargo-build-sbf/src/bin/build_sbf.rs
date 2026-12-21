use {
    cargo_build_sbf::{
        config::Config,
        post_processing::post_process,
        toolchain::{
            DEFAULT_PLATFORM_TOOLS_VERSION, DEFAULT_RUST_VERSION, Toolchain, blueshift,
            corrupted_toolchain, generate_toolchain_name, install_and_link_tools, install_tools,
            make_platform_tools_path_for_version, rust_target_triple,
            validate_platform_tools_version,
        },
        utils::{is_version_string, solana_cli::warn_if_installed_with_solana_cli, spawn},
    },
    cargo_metadata::camino::{Utf8Path, Utf8PathBuf},
    clap::{
        Arg, ArgAction,
        builder::{PossibleValuesParser, TypedValueParser},
        crate_description, crate_name, crate_version,
    },
    log::*,
    std::{
        borrow::Cow,
        env,
        fs::{self},
        path::{Path, PathBuf},
        process::exit,
    },
};

fn prepare_environment(config: &Config, metadata: &cargo_metadata::Metadata) -> String {
    let (root_dir, package) = root_dir(config, metadata);
    set_current_dir(root_dir);

    install_and_link_tools(config, package, metadata)
}

fn invoke_cargo(config: &Config, platform_tools_dir: &Path, validated_toolchain_version: String) {
    let target_triple = rust_target_triple(config);

    if config.no_default_features {
        info!("No default features");
    }
    if !config.features.is_empty() {
        info!("Features: {}", config.features.join(" "));
    }

    if corrupted_toolchain(platform_tools_dir) {
        error!(
            "The Solana toolchain is corrupted. Please, run cargo-build-sbf with the \
             --force-tools-install argument to fix it."
        );
        exit(1);
    }

    let llvm_bin = platform_tools_dir.join("llvm").join("bin");
    // Override the behavior of cargo to use the Solana toolchain.
    // Safety: cargo-build-sbf doesn't spawn any threads until final child process is spawned
    unsafe {
        env::set_var("CC", llvm_bin.join("clang"));
        env::set_var("AR", llvm_bin.join("llvm-ar"));
        env::set_var("OBJDUMP", llvm_bin.join("llvm-objdump"));
        env::set_var("OBJCOPY", llvm_bin.join("llvm-objcopy"));
    }
    let cargo_target = format!(
        "CARGO_TARGET_{}_RUSTFLAGS",
        target_triple.to_uppercase().replace("-", "_")
    );
    let rustflags = env::var("RUSTFLAGS").ok().unwrap_or_default();
    if env::var("RUSTFLAGS").is_ok() {
        warn!("Removed RUSTFLAGS from cargo environment, because it overrides {cargo_target}.");
        // User provided rust flags should apply to the solana target only, but not the host target.
        // Safety: cargo-build-sbf doesn't spawn any threads until final child process is spawned
        unsafe { env::remove_var("RUSTFLAGS") }
    }
    let target_rustflags = env::var(&cargo_target).ok();
    let mut target_rustflags = Cow::Borrowed(target_rustflags.as_deref().unwrap_or_default());
    target_rustflags = Cow::Owned(format!("{rustflags} {target_rustflags}"));
    if config.remap_cwd && !config.debug {
        target_rustflags = Cow::Owned(format!("{target_rustflags} -Zremap-cwd-prefix="));
    }
    if config.optimize_size {
        target_rustflags = Cow::Owned(format!("{target_rustflags} -C opt-level=s"));
    }
    if config.lto {
        target_rustflags = Cow::Owned(format!(
            "{target_rustflags} -C embed-bitcode=yes -C lto=fat",
        ));
    }
    if let Some(stack_size) = config.sbf_stack_size {
        target_rustflags = Cow::Owned(format!(
            "{target_rustflags} -C llvm-args=-sbf-stack-size={stack_size}",
        ));
    }

    if config.arch == "v3" || config.arch == "v4" {
        target_rustflags = Cow::Owned(format!(
            "{target_rustflags} -C link-arg=-z -C link-arg=defs",
        ));
    }

    if let Cow::Owned(flags) = target_rustflags {
        // Safety: cargo-build-sbf doesn't spawn any threads until final child process is spawned
        unsafe { env::set_var(&cargo_target, flags) }
    }
    if config.verbose {
        debug!(
            "{}=\"{}\"",
            cargo_target,
            env::var(&cargo_target).ok().unwrap_or_default(),
        );
    }

    let cargo_build = PathBuf::from("cargo");
    let mut cargo_build_args = vec![];

    let mut toolchain_name: String;
    if !config.no_rustup_override {
        toolchain_name = generate_toolchain_name(validated_toolchain_version.as_str());
        toolchain_name = format!("+{toolchain_name}");
        cargo_build_args.push(toolchain_name.as_str());
    };

    cargo_build_args.append(&mut vec!["build", "--target", &target_triple]);
    if !config.debug {
        cargo_build_args.push("--release");
    }
    if config.no_default_features {
        cargo_build_args.push("--no-default-features");
    }
    for feature in &config.features {
        cargo_build_args.push("--features");
        cargo_build_args.push(feature);
    }
    if config.verbose {
        cargo_build_args.push("--verbose");
    }
    if config.quiet {
        cargo_build_args.push("--quiet");
    }
    if let Some(jobs) = &config.jobs {
        cargo_build_args.push("--jobs");
        cargo_build_args.push(jobs);
    }
    if config.workspace {
        cargo_build_args.push("--workspace");
    }
    cargo_build_args.append(&mut config.cargo_args.clone());
    let output = spawn(
        &cargo_build,
        &cargo_build_args,
        config.generate_child_script_on_failure,
    );

    if config.verbose {
        debug!("{output}");
    }
}

fn generate_program_name(package: &cargo_metadata::Package) -> Option<String> {
    let cdylib_targets = package
        .targets
        .iter()
        .filter_map(|target| {
            if target.crate_types.contains(&"cdylib".to_string()) {
                let other_crate_type = if target.crate_types.contains(&"rlib".to_string()) {
                    Some("rlib")
                } else if target.crate_types.contains(&"lib".to_string()) {
                    Some("lib")
                } else {
                    None
                };

                if let Some(other_crate) = other_crate_type {
                    warn!(
                        "Package '{}' has two crate types defined: cdylib and {}. This setting \
                         precludes link-time optimizations (LTO). Use cdylib for programs to be \
                         deployed and rlib for packages to be imported by other programs as \
                         libraries.",
                        package.name, other_crate
                    );
                }

                Some(&target.name)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();

    match cdylib_targets.len() {
        0 => None,
        1 => Some(cdylib_targets[0].replace('-', "_")),
        _ => {
            error!(
                "{} crate contains multiple cdylib targets: {:?}",
                package.name, cdylib_targets
            );
            exit(1);
        }
    }
}

fn load_metadata(config: &Config, manifest_path: Option<PathBuf>) -> cargo_metadata::Metadata {
    let mut metadata_command = cargo_metadata::MetadataCommand::new();
    if let Some(manifest_path) = manifest_path {
        metadata_command.manifest_path(manifest_path);
    }
    if config.offline {
        metadata_command.other_options(vec!["--offline".to_string()]);
    }

    metadata_command.exec().unwrap_or_else(|err| {
        error!("Failed to obtain package metadata: {err}");
        exit(1);
    })
}

fn root_dir<'a>(
    config: &Config,
    metadata: &'a cargo_metadata::Metadata,
) -> (&'a Utf8Path, Option<&'a cargo_metadata::Package>) {
    match metadata.root_package() {
        Some(package) if !config.workspace => (
            package.manifest_path.parent().unwrap_or_else(|| {
                error!("Unable to get directory of {}", package.manifest_path);
                exit(1);
            }),
            Some(package),
        ),
        _ => (&metadata.workspace_root, None),
    }
}

fn set_current_dir(dir: &Utf8Path) {
    env::set_current_dir(dir).unwrap_or_else(|err| {
        error!("Unable to set current directory to {dir}: {err}");
        exit(1);
    });
}

fn build_with_blueshift(config: Config, manifest_path: Option<PathBuf>) {
    let metadata = load_metadata(&config, manifest_path);
    let target_dir = config
        .target_directory
        .clone()
        .unwrap_or(metadata.target_directory.clone());
    let (root_dir, root_package) = root_dir(&config, &metadata);
    set_current_dir(root_dir);

    // As with platform-tools, publish the root package's program, or every
    // workspace member's.
    let programs = match root_package {
        Some(package) => vec![package.manifest_path.clone().into_std_path_buf()],
        None => metadata
            .workspace_packages()
            .into_iter()
            .map(|package| package.manifest_path.clone().into_std_path_buf())
            .collect(),
    };
    blueshift::build(
        &config,
        root_dir.as_std_path(),
        target_dir.as_std_path(),
        &programs,
    );
}

fn build_solana(config: Config, manifest_path: Option<PathBuf>) {
    let metadata = load_metadata(&config, manifest_path);

    let target_dir = config
        .target_directory
        .clone()
        .unwrap_or(metadata.target_directory.clone());

    if let Some(root_package) = metadata.root_package()
        && !config.workspace
    {
        let program_name = generate_program_name(root_package);
        let validated_toolchain_version = prepare_environment(&config, &metadata);
        let platform_tools_dir = make_platform_tools_path_for_version(&validated_toolchain_version);
        invoke_cargo(&config, &platform_tools_dir, validated_toolchain_version);
        post_process(
            &config,
            &platform_tools_dir,
            target_dir.as_ref(),
            program_name,
        );
        return;
    }

    let validated_toolchain_version = prepare_environment(&config, &metadata);
    let platform_tools_dir = make_platform_tools_path_for_version(&validated_toolchain_version);
    invoke_cargo(&config, &platform_tools_dir, validated_toolchain_version);

    let all_sbf_packages = metadata
        .packages
        .iter()
        .filter(|package| {
            if metadata.workspace_members.contains(&package.id) {
                for target in package.targets.iter() {
                    if target.kind.contains(&"cdylib".to_string()) {
                        return true;
                    }
                }
            }
            false
        })
        .collect::<Vec<_>>();

    for package in all_sbf_packages {
        let program_name = generate_program_name(package);
        post_process(
            &config,
            &platform_tools_dir,
            target_dir.as_ref(),
            program_name,
        );
    }
}

fn main() {
    agave_logger::setup_with_default("warn");
    warn_if_installed_with_solana_cli();
    let mut args = env::args().collect::<Vec<_>>();
    // When run as a cargo subcommand, the first program argument is the subcommand name.
    // Remove it
    if let Some(arg1) = args.get(1)
        && arg1 == "build-sbf"
    {
        args.remove(1);
    }

    // The platform-tools line is scanned by CI configuration scripts to
    // separate cargo caches according to the version of platform-tools.
    let version = format!(
        "{}\nDefault platform-tools: {DEFAULT_PLATFORM_TOOLS_VERSION}\nDefault Rust: \
         {DEFAULT_RUST_VERSION}",
        crate_version!(),
    );
    let matches = clap::Command::new(crate_name!())
        .about(crate_description!())
        .version(version)
        // Keep the clap 3 help layout: a `name version` header and options sorted alphabetically.
        .help_template(
            "{name} {version}\n{about-with-newline}\n{usage-heading} {usage}\n\n{all-args}",
        )
        .next_display_order(None)
        .arg(
            Arg::new("toolchain")
                .long("toolchain")
                .value_name("TOOLCHAIN")
                .value_parser(
                    PossibleValuesParser::new(Toolchain::NAMES)
                        .map(|name| name.parse::<Toolchain>().unwrap()),
                )
                .default_value(Toolchain::PLATFORM_TOOLS)
                .help(
                    "Compiler toolchain to build with: Anza's platform-tools, or Blueshift's \
                     upstream toolchain (nightly Rust and sbpf-linker)",
                ),
        )
        .arg(
            Arg::new("sbf_out_dir")
                .env("SBF_OUT_PATH")
                .long("sbf-out-dir")
                .value_name("DIRECTORY")
                .help("Place final SBF build artifacts in this directory"),
        )
        .arg(
            Arg::new("sbf_sdk")
                .env("SBF_SDK_PATH")
                .long("sbf-sdk")
                .value_name("PATH")
                .help("UNUSED: Path to the Solana SBF SDK."),
        )
        .arg(
            Arg::new("cargo_args")
                .help("Arguments passed directly to `cargo build`")
                .num_args(1..)
                .action(ArgAction::Append)
                .last(true),
        )
        .arg(
            Arg::new("remap_cwd")
                .long("disable-remap-cwd")
                .action(ArgAction::SetTrue)
                .help("Disable remap of cwd prefix and preserve full path strings in binaries"),
        )
        .arg(
            Arg::new("debug")
                .long("debug")
                .action(ArgAction::SetTrue)
                .help(
                    "Create debug objects at \
                     `target/deploy/debug`.\n`target/deploy/debug/program.so.debug` contains all \
                     debug information available.\n`target/deploy/debug/program.so` is a stripped \
                     version for execution in the VM.\nThese objects are not optimized for \
                     mainnet-beta deployment.",
                ),
        )
        .arg(
            Arg::new("dump")
                .long("dump")
                .action(ArgAction::SetTrue)
                .help(
                    "Dump ELF information to a text file on success. Requires `rustfilt` to \
                     demangle Rust symbols.",
                ),
        )
        .arg(
            Arg::new("features")
                .long("features")
                .value_name("FEATURES")
                .num_args(1..)
                .action(ArgAction::Append)
                .help("Space-separated list of features to activate"),
        )
        .arg(
            Arg::new("force_tools_install")
                .long("force-tools-install")
                .action(ArgAction::SetTrue)
                .conflicts_with("skip_tools_install")
                .help(
                    "Download and install the toolchain even when existing tools are located. For \
                     Blueshift, updates nightly Rust and sbpf-linker if they're out of date",
                ),
        )
        .arg(
            Arg::new("install_only")
                .long("install-only")
                .action(ArgAction::SetTrue)
                .conflicts_with("skip_tools_install")
                .help(
                    "Download and install the toolchain, without building a program. May be used \
                     together with `--force-tools-install` to override an existing installation. \
                     To choose a specific platform-tools version, use `--install-only \
                     --tools-version v1.51`",
                ),
        )
        .arg(
            Arg::new("skip_tools_install")
                .long("skip-tools-install")
                .action(ArgAction::SetTrue)
                .conflicts_with("force_tools_install")
                .help(
                    "Skip downloading and installing the toolchain, assuming it is properly \
                     installed",
                ),
        )
        .arg(
            Arg::new("no_rustup_override")
                .long("no-rustup-override")
                .action(ArgAction::SetTrue)
                .conflicts_with("force_tools_install")
                .help(
                    "Do not use rustup to manage the toolchain. By default, cargo-build-sbf \
                     invokes rustup to find the Solana rustc using a `+solana` toolchain \
                     override. This flag disables that behavior. Not supported with `--toolchain \
                     blueshift`.",
                ),
        )
        .arg(
            Arg::new("generate_child_script_on_failure")
                .long("generate-child-script-on-failure")
                .action(ArgAction::SetTrue)
                .help(
                    "Generate a shell script to rerun a failed subcommand. Not supported with \
                     `--toolchain blueshift`.",
                ),
        )
        .arg(
            Arg::new("manifest_path")
                .long("manifest-path")
                .value_name("PATH")
                .help("Path to Cargo.toml"),
        )
        .arg(
            Arg::new("no_default_features")
                .long("no-default-features")
                .action(ArgAction::SetTrue)
                .help("Do not activate the `default` feature"),
        )
        .arg(
            Arg::new("offline")
                .long("offline")
                .action(ArgAction::SetTrue)
                .help("Run without accessing the network"),
        )
        .arg(
            Arg::new("tools_version")
                .long("tools-version")
                .value_name("STRING")
                .value_parser(|val: &str| is_version_string(val).map(|()| val.to_string()))
                .help(
                    "platform-tools version to use or to install, a version string, e.g. \
                     \"v1.32\". Not supported with `--toolchain blueshift`.",
                ),
        )
        .arg(
            Arg::new("verbose")
                .short('v')
                .long("verbose")
                .action(ArgAction::SetTrue)
                .help("Use verbose output"),
        )
        .arg(
            Arg::new("quiet")
                .short('q')
                .long("quiet")
                .action(ArgAction::SetTrue)
                .help("Do not print cargo log messages"),
        )
        .arg(
            Arg::new("workspace")
                .long("workspace")
                .action(ArgAction::SetTrue)
                .alias("all")
                .help("Build all Solana packages in the workspace"),
        )
        .arg(
            Arg::new("jobs")
                .short('j')
                .long("jobs")
                .value_name("N")
                .value_parser(|val: &str| {
                    val.parse::<usize>()
                        .map(|_| val.to_string())
                        .map_err(|e| e.to_string())
                })
                .help("Number of parallel jobs, defaults to # of CPUs"),
        )
        .arg(
            Arg::new("arch")
                .long("arch")
                .value_parser(["v0", "v1", "v2", "v3", "v4"])
                .default_value("v3")
                .help(
                    "Build for the given target architecture. `--toolchain blueshift` supports \
                     only v3.",
                ),
        )
        .arg(
            Arg::new("optimize_size")
                .long("optimize-size")
                .action(ArgAction::SetTrue)
                .help(
                    "Optimize program for size. This option may reduce program size, potentially \
                     increasing CU consumption.",
                ),
        )
        .arg(
            Arg::new("sbf_stack_size")
                .long("sbf-stack-size")
                .value_name("BYTES")
                .value_parser(clap::value_parser!(u32))
                .help(
                    "Set the SBF stack frame size in bytes (default: 4096). Requires a \
                     platform-tools version that supports the -sbf-stack-size LLVM option. Not \
                     supported with `--toolchain blueshift`, which always uses 4096.",
                ),
        )
        .arg(Arg::new("lto").long("lto").action(ArgAction::SetTrue).help(
            "Enable Link-Time Optimization (LTO) for all crates being built. This option may \
             decrease program size and CU consumption. The default option is LTO disabled, as one \
             may get mixed results with it. Not supported with `--toolchain blueshift`: to enable \
             LTO with it, pass `-- --config 'profile.release.lto=\"fat\"'`, or set `lto = \
             \"fat\"` under `[profile.release]` in Cargo.toml.",
        ))
        .arg(
            Arg::new("patch_binaries_for_nix")
                .long("patch-binaries-for-nix")
                .num_args(0..=1)
                .default_missing_value("true")
                .value_parser(["true", "false"])
                .help(
                    "Patch the downloaded toolchain binaries to work on nix systems. Not \
                     supported with `--toolchain blueshift`.",
                ),
        )
        .arg(
            Arg::new("abi_v2")
                .long("abi-v2")
                .action(ArgAction::SetTrue)
                .help(
                    "Compile program for ABIv2. This is still an experimental features and only \
                     works with `--arch v3`. Not supported with `--toolchain blueshift`.",
                ),
        )
        .get_matches_from(args);

    if matches.contains_id("sbf_sdk") {
        println!(
            "--sbf-sdk ignored, argument has been deprecated and will be removed in a future \
             release."
        );
    }
    let sbf_out_dir: Option<PathBuf> = matches.get_one::<String>("sbf_out_dir").map(PathBuf::from);

    let mut cargo_args = matches
        .get_many::<String>("cargo_args")
        .map(|vals| vals.map(String::as_str).collect::<Vec<_>>())
        .unwrap_or_default();

    // Cargo accepts both `--target-dir <DIR>` and `--target-dir=<DIR>`.
    let target_dir_string;
    let target_dir_arg = cargo_args
        .iter()
        .position(|x| *x == "--target-dir" || x.starts_with("--target-dir="));
    let target_dir_inline =
        target_dir_arg.is_some_and(|i| cargo_args[i].starts_with("--target-dir="));
    let target_dir_value = match target_dir_arg {
        Some(i) if target_dir_inline => Some(i),
        Some(i) => Some(i.saturating_add(1)).filter(|j| *j < cargo_args.len()),
        None => None,
    };
    let target_directory = if let Some(value_index) = target_dir_value {
        let target_dir = &mut cargo_args[value_index];
        let target_path = Utf8PathBuf::from(
            target_dir
                .strip_prefix("--target-dir=")
                .unwrap_or(target_dir),
        );
        // Directory needs to exist in order to canonicalize it
        fs::create_dir_all(&target_path).unwrap_or_else(|err| {
            error!("Unable to create target-dir directory {target_path}: {err}");
            exit(1);
        });
        // Canonicalize the path to avoid issues with relative paths
        let canonicalized = target_path.canonicalize_utf8().unwrap_or_else(|err| {
            error!("Unable to canonicalize provided target-dir directory {target_path}: {err}");
            exit(1);
        });
        target_dir_string = if target_dir_inline {
            format!("--target-dir={canonicalized}")
        } else {
            canonicalized.to_string()
        };
        *target_dir = &target_dir_string;
        Some(canonicalized)
    } else {
        None
    };

    let config = Config {
        toolchain: *matches.get_one::<Toolchain>("toolchain").unwrap(),
        cargo_args,
        target_directory,
        sbf_out_dir: sbf_out_dir.map(|sbf_out_dir| {
            if sbf_out_dir.is_absolute() {
                sbf_out_dir
            } else {
                env::current_dir()
                    .expect("Unable to get current working directory")
                    .join(sbf_out_dir)
            }
        }),
        platform_tools_version: matches
            .get_one::<String>("tools_version")
            .map(String::as_str),
        dump: matches.get_flag("dump"),
        features: matches
            .get_many::<String>("features")
            .map(|vals| vals.cloned().collect())
            .unwrap_or_default(),
        force_tools_install: matches.get_flag("force_tools_install"),
        skip_tools_install: matches.get_flag("skip_tools_install"),
        no_rustup_override: matches.get_flag("no_rustup_override"),
        generate_child_script_on_failure: matches.get_flag("generate_child_script_on_failure"),
        no_default_features: matches.get_flag("no_default_features"),
        remap_cwd: !matches.get_flag("remap_cwd"),
        debug: matches.get_flag("debug"),
        offline: matches.get_flag("offline"),
        verbose: matches.get_flag("verbose"),
        quiet: matches.get_flag("quiet"),
        workspace: matches.get_flag("workspace"),
        jobs: matches.get_one::<String>("jobs").cloned(),
        arch: matches
            .get_one::<String>("arch")
            .map(String::as_str)
            .unwrap(),
        optimize_size: matches.get_flag("optimize_size"),
        lto: matches.get_flag("lto"),
        install_only: matches.get_flag("install_only"),
        sbf_stack_size: matches.get_one::<u32>("sbf_stack_size").copied(),
        patch_binaries_for_nix: matches
            .get_one::<String>("patch_binaries_for_nix")
            .map(|val| val.parse::<bool>().unwrap()),
        use_abi_v2: matches.get_flag("abi_v2"),
    };

    if config.toolchain == Toolchain::Blueshift {
        blueshift::validate_config(&config);
    }

    if config.use_abi_v2 && config.arch != "v3" {
        error!("--abi-v2 requires --arch v3");
        exit(1);
    }

    let manifest_path: Option<PathBuf> = matches
        .get_one::<String>("manifest_path")
        .map(PathBuf::from);
    if config.verbose {
        debug!("{config:?}");
        debug!("manifest_path: {manifest_path:?}");
    }

    let tools_version = config
        .platform_tools_version
        .unwrap_or(DEFAULT_PLATFORM_TOOLS_VERSION);

    if config.toolchain == Toolchain::Blueshift {
        if config.install_only {
            blueshift::install_tools();
        } else {
            build_with_blueshift(config, manifest_path);
        }
    } else if config.install_only {
        let platform_tools_version =
            validate_platform_tools_version(tools_version, DEFAULT_PLATFORM_TOOLS_VERSION);
        if !install_tools(&config, &platform_tools_version, true) {
            eprintln!(
                "platform-tools {platform_tools_version} is already installed at {}. Use \
                 --force-tools-install to reinstall.",
                make_platform_tools_path_for_version(&platform_tools_version).display()
            );
        }
    } else {
        build_solana(config, manifest_path);
    }

    // Repeat the warning so the build output doesn't bury it.
    warn_if_installed_with_solana_cli();
}
