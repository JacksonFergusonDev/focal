//! Enables `focal ask` on macOS for Apple silicon, the one target that links Apple's
//! on-device model (see the target-specific dependency in Cargo.toml).
//!
//! The model's framework needs the macOS 26 SDK or later. With an older SDK the bindings
//! build a stub that fails at runtime, so `ask` is left out instead; setting
//! `FOCAL_REQUIRE_ASK=1` (as the release workflow does) makes that an error.

use std::env;
use std::process::Command;

const MIN_SDK: u32 = 26;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=FOCAL_REQUIRE_ASK");
    println!("cargo::rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo::rerun-if-env-changed=SDKROOT");
    println!("cargo::rustc-check-cfg=cfg(focal_ask)");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if os != "macos" || arch != "aarch64" {
        return;
    }
    let required =
        env::var("FOCAL_REQUIRE_ASK").is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
    match sdk_major() {
        Some(major) if major >= MIN_SDK => {}
        found => {
            let found = found.map_or_else(|| "unknown".to_owned(), |major| major.to_string());
            let message = format!(
                "`focal ask` needs the macOS {MIN_SDK} SDK or later (found {found}); \
                 select a newer Xcode with xcode-select or DEVELOPER_DIR"
            );
            assert!(!required, "{message}");
            println!("cargo::warning={message}. Building without `ask`.");
            return;
        }
    }
    println!("cargo::rustc-cfg=focal_ask");
    // The bridge links the Swift runtime through @rpath; a dependency's link arguments do
    // not reach this crate's binaries, so the rpath is added here.
    println!("cargo::rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    // Weak, so the binary still launches on macOS releases that predate the framework.
    // `ask` checks the OS version before calling into it.
    println!("cargo::rustc-link-arg=-Wl,-weak_framework,FoundationModels");
}

/// The macOS SDK's major version, as the bindings' own build script detects it.
fn sdk_major() -> Option<u32> {
    let output = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-version"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .split('.')
        .next()?
        .parse()
        .ok()
}
