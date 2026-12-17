//! The compiler toolchains programs can be built with.

pub mod blueshift;
pub mod platform_tools;

pub use platform_tools::{
    DEFAULT_PLATFORM_TOOLS_VERSION, DEFAULT_RUST_VERSION, corrupted_toolchain,
    generate_toolchain_name, get_base_rust_version, install_and_link_tools, install_tools,
    make_platform_tools_path_for_version, rust_target_triple, semver_version,
    validate_platform_tools_version,
};
use std::{fmt, str::FromStr};

/// The compiler toolchain used to build programs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Toolchain {
    /// Anza's platform-tools: a fork of Rust and LLVM with Solana targets.
    #[default]
    PlatformTools,
    /// Blueshift's upstream toolchain: nightly Rust and `sbpf-linker`.
    Blueshift,
}

impl Toolchain {
    pub const PLATFORM_TOOLS: &'static str = "platform-tools";
    pub const BLUESHIFT: &'static str = "blueshift";
    pub const NAMES: [&'static str; 2] = [Self::PLATFORM_TOOLS, Self::BLUESHIFT];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PlatformTools => Self::PLATFORM_TOOLS,
            Self::Blueshift => Self::BLUESHIFT,
        }
    }
}

impl fmt::Display for Toolchain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Toolchain {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            Self::PLATFORM_TOOLS => Ok(Self::PlatformTools),
            Self::BLUESHIFT => Ok(Self::Blueshift),
            _ => Err(format!(
                "unknown toolchain `{s}`, expected one of: {}",
                Self::NAMES.join(", ")
            )),
        }
    }
}
