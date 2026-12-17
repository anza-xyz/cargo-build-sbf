use {
    cargo_build_sbf::{
        toolchain::Toolchain,
        utils::{is_version_string, solana_cli::warn_if_installed_with_solana_cli, spawn},
    },
    clap::{Arg, crate_description, crate_name, crate_version},
    log::*,
    std::{
        env,
        path::{Path, PathBuf},
        process::exit,
    },
};

struct Config<'a> {
    toolchain: &'a str,
    sbf_out_dir: Option<String>,
    platform_tools_version: Option<String>,
    cargo: PathBuf,
    cargo_build_sbf: PathBuf,
    extra_cargo_test_args: Vec<String>,
    features: Vec<String>,
    packages: Vec<String>,
    generate_child_script_on_failure: bool,
    test_name: Option<String>,
    no_default_features: bool,
    no_run: bool,
    offline: bool,
    skip_tools_install: bool,
    no_rustup_override: bool,
    verbose: bool,
    workspace: bool,
    jobs: Option<String>,
    arch: &'a str,
}

impl Default for Config<'_> {
    fn default() -> Self {
        Self {
            toolchain: Toolchain::PLATFORM_TOOLS,
            sbf_out_dir: None,
            platform_tools_version: None,
            cargo: PathBuf::from("cargo"),
            cargo_build_sbf: PathBuf::from("cargo-build-sbf"),
            extra_cargo_test_args: vec![],
            features: vec![],
            packages: vec![],
            generate_child_script_on_failure: false,
            test_name: None,
            no_default_features: false,
            no_run: false,
            offline: false,
            skip_tools_install: false,
            no_rustup_override: false,
            verbose: false,
            workspace: false,
            jobs: None,
            arch: "v3",
        }
    }
}

fn test_solana_package(
    config: &Config,
    target_directory: &Path,
    package: &cargo_metadata::Package,
) {
    let sbf_out_dir = config
        .sbf_out_dir
        .as_ref()
        .cloned()
        .unwrap_or_else(|| format!("{}", target_directory.join("deploy").display()));

    let manifest_path = format!("{}", package.manifest_path);
    let mut cargo_args = vec!["--manifest-path", &manifest_path];
    if config.no_default_features {
        cargo_args.push("--no-default-features");
    }
    for feature in &config.features {
        cargo_args.push("--features");
        cargo_args.push(feature);
    }
    if config.verbose {
        cargo_args.push("--verbose");
    }
    if let Some(jobs) = &config.jobs {
        cargo_args.push("--jobs");
        cargo_args.push(jobs);
    }

    let mut build_sbf_args = cargo_args.clone();
    build_sbf_args.push("--sbf-out-dir");
    build_sbf_args.push(&sbf_out_dir);

    build_sbf_args.push("--arch");
    build_sbf_args.push(config.arch);

    build_sbf_args.push("--toolchain");
    build_sbf_args.push(config.toolchain);

    if let Some(tools_version) = config.platform_tools_version.as_ref() {
        build_sbf_args.push("--tools-version");
        build_sbf_args.push(tools_version);
    }

    if config.skip_tools_install {
        build_sbf_args.push("--skip-tools-install");
    }
    if config.no_rustup_override {
        build_sbf_args.push("--no-rustup-override");
    }

    if !config.packages.is_empty() {
        build_sbf_args.push("--");
        for package in &config.packages {
            build_sbf_args.push("-p");
            build_sbf_args.push(package);
        }
    }

    spawn(
        &config.cargo_build_sbf,
        &build_sbf_args,
        config.generate_child_script_on_failure,
    );

    // Pass --sbf-out-dir along to the solana-program-test crate
    // Safety: cargo-test-sbf doesn't spawn any threads, env is updated one-by-one between spawns
    unsafe {
        env::set_var("SBF_OUT_DIR", sbf_out_dir);
    }

    cargo_args.insert(0, "test");

    if !config.packages.is_empty() {
        for package in &config.packages {
            cargo_args.push("-p");
            cargo_args.push(package);
        }
    }
    if let Some(test_name) = &config.test_name {
        cargo_args.push("--test");
        cargo_args.push(test_name);
    }

    if config.no_run {
        cargo_args.push("--no-run");
    }

    // If the program crate declares the "test-sbf" feature, pass it along to the tests so they can
    // distinguish between `cargo test` and `cargo test-sbf`
    if package.features.contains_key("test-sbf") {
        cargo_args.push("--features");
        cargo_args.push("test-sbf");
    }
    if package.features.contains_key("test-bpf") {
        cargo_args.push("--features");
        cargo_args.push("test-bpf");
    }
    for extra_cargo_test_arg in &config.extra_cargo_test_args {
        cargo_args.push(extra_cargo_test_arg);
    }
    spawn(
        &config.cargo,
        &cargo_args,
        config.generate_child_script_on_failure,
    );
}

/// Whether `package` is selected by the `-p` values in `packages`. `-p` names a package, so it
/// is compared with the package name exactly. No `-p` selects every package.
fn is_package_selected(packages: &[String], package: &cargo_metadata::Package) -> bool {
    packages.is_empty() || packages.contains(&package.name)
}

fn test_solana(config: Config, manifest_path: Option<PathBuf>) {
    let mut metadata_command = cargo_metadata::MetadataCommand::new();
    if let Some(manifest_path) = manifest_path.as_ref() {
        metadata_command.manifest_path(manifest_path);
    }
    if config.offline {
        metadata_command.other_options(vec!["--offline".to_string()]);
    }

    let metadata = metadata_command.exec().unwrap_or_else(|err| {
        error!("Failed to obtain package metadata: {err}");
        exit(1);
    });

    if let Some(root_package) = metadata.root_package()
        && !config.workspace
        && is_package_selected(&config.packages, root_package)
    {
        debug!("test root package {:?}", root_package.id);
        test_solana_package(&config, metadata.target_directory.as_ref(), root_package);
        return;
    }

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

    let mut tested_any = false;
    for package in all_sbf_packages {
        if is_package_selected(&config.packages, package) {
            debug!("test package {:?}", package.id);
            test_solana_package(&config, metadata.target_directory.as_ref(), package);
            tested_any = true;
        }
    }

    if !config.packages.is_empty() && !tested_any {
        error!(
            "`-p {}` did not match any Solana program package",
            config.packages.join(" -p ")
        );
        exit(1);
    }
}

fn main() {
    agave_logger::setup();
    warn_if_installed_with_solana_cli();
    let mut args = env::args().collect::<Vec<_>>();
    // When run as a cargo subcommand, the first program argument is the subcommand name.
    // Remove it
    if let Some(arg1) = args.get(1)
        && arg1 == "test-sbf"
    {
        args.remove(1);
    }

    let em_dash = "--".to_string();
    let args_contain_dashash = args.contains(&em_dash);

    let matches = clap::Command::new(crate_name!())
        .about(crate_description!())
        .version(crate_version!())
        .trailing_var_arg(true)
        .arg(
            Arg::new("sbf_sdk")
                .long("sbf-sdk")
                .value_name("PATH")
                .takes_value(true)
                .help("UNUSED: Path to the Solana SBF SDK"),
        )
        .arg(
            Arg::new("features")
                .long("features")
                .value_name("FEATURES")
                .takes_value(true)
                .multiple_occurrences(true)
                .multiple_values(true)
                .help("Space-separated list of features to activate"),
        )
        .arg(
            Arg::new("no_default_features")
                .long("no-default-features")
                .takes_value(false)
                .help("Do not activate the `default` feature"),
        )
        .arg(
            Arg::new("test")
                .long("test")
                .value_name("NAME")
                .takes_value(true)
                .help("Test only the specified test target"),
        )
        .arg(
            Arg::new("manifest_path")
                .long("manifest-path")
                .value_name("PATH")
                .takes_value(true)
                .help("Path to Cargo.toml"),
        )
        .arg(
            Arg::new("packages")
                .long("package")
                .short('p')
                .value_name("SPEC")
                .takes_value(true)
                .multiple_occurrences(true)
                .multiple_values(true)
                .help("Package to run tests for"),
        )
        .arg(
            Arg::new("sbf_out_dir")
                .long("sbf-out-dir")
                .value_name("DIRECTORY")
                .takes_value(true)
                .help("Place final SBF build artifacts in this directory"),
        )
        .arg(
            Arg::new("no_run")
                .long("no-run")
                .takes_value(false)
                .help("Compile, but don't run tests"),
        )
        .arg(
            Arg::new("offline")
                .long("offline")
                .takes_value(false)
                .help("Run without accessing the network"),
        )
        .arg(
            Arg::new("generate_child_script_on_failure")
                .long("generate-child-script-on-failure")
                .takes_value(false)
                .help("Generate a shell script to rerun a failed subcommand"),
        )
        .arg(
            Arg::new("verbose")
                .short('v')
                .long("verbose")
                .takes_value(false)
                .help("Use verbose output"),
        )
        .arg(
            Arg::new("workspace")
                .long("workspace")
                .takes_value(false)
                .alias("all")
                .help("Test all Solana packages in the workspace"),
        )
        .arg(
            Arg::new("jobs")
                .short('j')
                .long("jobs")
                .takes_value(true)
                .value_name("N")
                .validator(|val| val.parse::<usize>().map_err(|e| e.to_string()))
                .help("Number of parallel jobs, defaults to # of CPUs"),
        )
        .arg(
            Arg::new("toolchain")
                .long("toolchain")
                .value_name("TOOLCHAIN")
                .takes_value(true)
                .possible_values(Toolchain::NAMES)
                .default_value(Toolchain::PLATFORM_TOOLS)
                .help("Passed through to cargo-build-sbf. Compiler toolchain to build with"),
        )
        .arg(
            Arg::new("arch")
                .long("arch")
                .possible_values(["v0", "v1", "v2", "v3"])
                .default_value("v3")
                .help("Build for the given target architecture"),
        )
        .arg(
            Arg::new("extra_cargo_test_args")
                .value_name("extra args for cargo test and the test binary")
                .index(1)
                .multiple_occurrences(true)
                .multiple_values(true)
                .help("All extra arguments are passed through to cargo test"),
        )
        .arg(
            Arg::new("skip_tools_install")
                .long("skip-tools-install")
                .takes_value(false)
                .help(
                    "Passed through to cargo-build-sbf. Skip downloading and installing \
                     platform-tools",
                ),
        )
        .arg(
            Arg::new("no_rustup_override")
                .long("no-rustup-override")
                .takes_value(false)
                .help(
                    "Passed through to cargo-build-sbf. Do not use rustup to manage the toolchain",
                ),
        )
        .arg(
            Arg::new("tools_version")
                .long("tools-version")
                .value_name("STRING")
                .takes_value(true)
                .validator(is_version_string)
                .help(
                    "platform-tools version to use or to install, a version string, e.g. \
                     \"v1.32\". Not supported with `--toolchain blueshift`.",
                ),
        )
        .get_matches_from(args);

    if matches.is_present("sbf_sdk") {
        println!(
            "--sbf-sdk ignored, argument has been deprecated and will be removed in a future \
             release."
        );
    }
    let mut config = Config {
        toolchain: matches.value_of("toolchain").unwrap(),
        sbf_out_dir: matches.value_of_t("sbf_out_dir").ok(),
        extra_cargo_test_args: matches
            .values_of_t("extra_cargo_test_args")
            .ok()
            .unwrap_or_default(),
        platform_tools_version: matches.value_of_t("tools_version").ok(),
        features: matches.values_of_t("features").ok().unwrap_or_default(),
        packages: matches.values_of_t("packages").ok().unwrap_or_default(),
        generate_child_script_on_failure: matches.is_present("generate_child_script_on_failure"),
        test_name: matches.value_of_t("test").ok(),
        no_default_features: matches.is_present("no_default_features"),
        no_run: matches.is_present("no_run"),
        offline: matches.is_present("offline"),
        skip_tools_install: matches.is_present("skip_tools_install"),
        no_rustup_override: matches.is_present("no_rustup_override"),
        verbose: matches.is_present("verbose"),
        workspace: matches.is_present("workspace"),
        jobs: matches.value_of_t("jobs").ok(),
        arch: matches.value_of("arch").unwrap(),
        ..Config::default()
    };

    if let Ok(cargo_build_sbf) = env::var("CARGO") {
        config.cargo = PathBuf::from(cargo_build_sbf);
    }

    // clap.rs swallows "--" in the case when the user provides it as the first `extra_cargo_test_args`
    //
    // For example, this command-line "cargo-test-sbf -- --nocapture" results in `extra_cargo_test_args` only
    // containing "--nocapture".  This is a problem because `cargo test` will never see the `--`.
    //
    // Whereas "cargo-test-sbf testname --  --nocapture" correctly produces a `extra_cargo_test_args`
    // with "testname -- --nocapture".
    //
    // So if the original cargo-test-sbf arguments contain "--" but `extra_cargo_test_args` does
    // not, then prepend "--".
    //
    if args_contain_dashash && !config.extra_cargo_test_args.contains(&em_dash) {
        config.extra_cargo_test_args.insert(0, em_dash);
    }

    let manifest_path: Option<PathBuf> = matches.value_of_t("manifest_path").ok();
    test_solana(config, manifest_path);

    // Repeat the warning so the test output doesn't bury it.
    warn_if_installed_with_solana_cli();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_package() -> cargo_metadata::Package {
        let metadata = cargo_metadata::MetadataCommand::new()
            .manifest_path(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests")
                    .join("crates")
                    .join("noop")
                    .join("Cargo.toml"),
            )
            .no_deps()
            .exec()
            .unwrap();
        metadata.root_package().unwrap().clone()
    }

    fn selected(packages: &[&str], package: &cargo_metadata::Package) -> bool {
        let packages = packages.iter().map(ToString::to_string).collect::<Vec<_>>();
        is_package_selected(&packages, package)
    }

    #[test]
    fn test_package_selection_matches_exact_name() {
        let noop = noop_package();
        assert!(selected(&[], &noop));
        assert!(selected(&["noop"], &noop));
        assert!(selected(&["pkgA", "noop"], &noop));

        // A substring of the name does not select the package.
        assert!(!selected(&["no"], &noop));
        // Nor does a substring of the package ID, e.g. its `path+file://` source.
        assert!(noop.id.repr.contains("file"));
        assert!(!selected(&["file"], &noop));
        assert!(!selected(&["pkgA"], &noop));
    }
}
