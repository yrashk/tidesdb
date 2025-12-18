//! Build script for tidesdb-sys
//!
//! # Rust Concept: build.rs
//!
//! This file is a "build script" - Cargo runs it before compiling the crate.
//! Build scripts can:
//! - Compile native (C/C++) code
//! - Generate Rust source files
//! - Set linker flags via `cargo:` directives
//!
//! The `cargo:` directives printed to stdout are parsed by Cargo:
//! - `cargo:rustc-link-lib=NAME` - Link to library NAME
//! - `cargo:rustc-link-search=PATH` - Add PATH to library search path
//! - `cargo:rerun-if-changed=FILE` - Re-run build.rs if FILE changes

use std::env;
use std::path::PathBuf;

fn main() {
    // Get the TidesDB source directory (three levels up from bindings/rust/tidesdb-sys)
    let tidesdb_root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .parent() // rust/
        .unwrap()
        .parent() // bindings/
        .unwrap()
        .parent() // tidesdb root
        .unwrap()
        .to_path_buf();

    println!("cargo:rerun-if-changed=wrapper.h");
    println!(
        "cargo:rerun-if-changed={}/src/tidesdb.h",
        tidesdb_root.display()
    );
    println!(
        "cargo:rerun-if-changed={}/src/tidesdb.c",
        tidesdb_root.display()
    );

    // Step 1: Build TidesDB from source using CMake
    //
    // The `cmake` crate provides a builder that:
    // - Configures the CMake project
    // - Runs the build
    // - Returns the installation directory
    let dst = cmake::Config::new(&tidesdb_root)
        .define("BUILD_SHARED_LIBS", "OFF") // Static library for easier linking
        .define("TIDESDB_BUILD_TESTS", "OFF")
        .build();

    // Tell Cargo where to find the built library
    println!("cargo:rustc-link-search=native={}/lib", dst.display());
    // Link to tidesdb - Cargo will find .dylib/.so/.dll as appropriate
    println!("cargo:rustc-link-lib=tidesdb");

    // Step 2: Link compression libraries
    //
    // TidesDB depends on zstd, lz4, and snappy for compression.
    // We use pkg-config to find them on the system.
    // Also collect include paths for bindgen.
    let compression_includes = link_compression_libraries();

    // Step 3: Link platform-specific libraries
    link_platform_libraries();

    // Step 4: Generate Rust bindings with bindgen
    //
    // bindgen parses C headers and generates Rust FFI declarations.
    // This is the magic that lets us call C functions from Rust!
    generate_bindings(&tidesdb_root, &dst, &compression_includes);
}

/// Link compression libraries using pkg-config and collect include paths
fn link_compression_libraries() -> Vec<PathBuf> {
    // pkg-config is a standard way to find library paths and flags on Unix systems
    //
    // On macOS with Homebrew, you may need to set PKG_CONFIG_PATH:
    // export PKG_CONFIG_PATH="/opt/homebrew/lib/pkgconfig:$PKG_CONFIG_PATH"

    let mut include_paths = Vec::new();

    // Try pkg-config first, fall back to direct linking
    match pkg_config::probe_library("libzstd") {
        Ok(lib) => include_paths.extend(lib.include_paths),
        Err(_) => println!("cargo:rustc-link-lib=zstd"),
    }

    match pkg_config::probe_library("liblz4") {
        Ok(lib) => include_paths.extend(lib.include_paths),
        Err(_) => println!("cargo:rustc-link-lib=lz4"),
    }

    // Snappy might not be available on all platforms (e.g., Solaris)
    #[cfg(not(target_os = "solaris"))]
    {
        match pkg_config::probe_library("snappy") {
            Ok(lib) => include_paths.extend(lib.include_paths),
            Err(_) => {
                // Fallback: try common paths
                #[cfg(target_os = "macos")]
                {
                    // Check Homebrew ARM64 path
                    let homebrew_snappy = PathBuf::from("/opt/homebrew/opt/snappy");
                    if homebrew_snappy.exists() {
                        println!(
                            "cargo:rustc-link-search=native={}/lib",
                            homebrew_snappy.display()
                        );
                        include_paths.push(homebrew_snappy.join("include"));
                    }
                    // Check Homebrew Intel path
                    let homebrew_intel_snappy = PathBuf::from("/usr/local/opt/snappy");
                    if homebrew_intel_snappy.exists() {
                        println!(
                            "cargo:rustc-link-search=native={}/lib",
                            homebrew_intel_snappy.display()
                        );
                        include_paths.push(homebrew_intel_snappy.join("include"));
                    }
                }
                println!("cargo:rustc-link-lib=snappy");
            }
        }
    }

    // Add common Homebrew paths on macOS for include files
    #[cfg(target_os = "macos")]
    {
        let homebrew_include = PathBuf::from("/opt/homebrew/include");
        if homebrew_include.exists() {
            include_paths.push(homebrew_include);
        }
        let homebrew_intel = PathBuf::from("/usr/local/include");
        if homebrew_intel.exists() {
            include_paths.push(homebrew_intel);
        }
    }

    include_paths
}

/// Link platform-specific system libraries
fn link_platform_libraries() {
    // Math library (needed for some operations)
    #[cfg(not(target_os = "windows"))]
    println!("cargo:rustc-link-lib=m");

    // C++ standard library (needed by snappy on Linux)
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-lib=stdc++");

    // Atomic library on 32-bit systems
    #[cfg(all(
        any(target_arch = "x86", target_arch = "arm", target_arch = "powerpc"),
        not(target_os = "windows")
    ))]
    println!("cargo:rustc-link-lib=atomic");
}

/// Generate Rust bindings from C headers using bindgen
fn generate_bindings(
    tidesdb_root: &PathBuf,
    install_dir: &PathBuf,
    compression_includes: &[PathBuf],
) {
    // bindgen::Builder configures how headers are parsed and bindings generated
    let mut builder = bindgen::Builder::default()
        // The header file to parse
        .header("wrapper.h")
        // Include paths for finding headers
        .clang_arg(format!("-I{}/include/tidesdb", install_dir.display()))
        .clang_arg(format!("-I{}/src", tidesdb_root.display()))
        .clang_arg(format!("-I{}/external", tidesdb_root.display()));

    // Add compression library include paths
    for path in compression_includes {
        builder = builder.clang_arg(format!("-I{}", path.display()));
    }

    let bindings = builder
        // Generate bindings for tidesdb functions, types, and error codes
        // We also need internal types (skip_list_t, etc.) because they're
        // referenced by the public structs
        .allowlist_function("tidesdb_.*")
        .allowlist_type("tidesdb_.*")
        .allowlist_type("compression_algorithm")
        .allowlist_type("skip_list_.*")
        .allowlist_type("bloom_filter_.*")
        .allowlist_type("block_manager_.*")
        .allowlist_type("queue_.*")
        .allowlist_type("buffer_.*")
        .allowlist_type("clock_cache.*")
        .allowlist_type("manifest.*")
        .allowlist_var("TDB_.*")
        // Convert C enums to Rust enums (more idiomatic)
        // Without this, enums become integer constants
        .rustified_enum("tidesdb_isolation_level_t")
        .rustified_enum("tidesdb_log_level_t")
        .rustified_enum("tidesdb_sync_mode_t")
        .rustified_enum("compression_algorithm")
        // Note: Internal types (skip_list_t, bloom_filter_t, etc.) are also
        // generated because they're used in the public struct fields.
        // The safe wrapper in the `tidesdb` crate hides these details.
        // Derive common traits for generated types
        .derive_debug(true)
        .derive_default(true)
        // Generate documentation comments
        .generate_comments(true)
        // Use core types instead of std where possible
        .use_core()
        // Parse C11 code
        .clang_arg("-std=c11")
        // Generate the bindings
        .generate()
        .expect("Unable to generate bindings");

    // Write bindings to $OUT_DIR/bindings.rs
    //
    // $OUT_DIR is set by Cargo and is where build scripts should write output.
    // We'll include this file in src/lib.rs using the include! macro.
    let out_path = PathBuf::from(env::var("OUT_DIR").unwrap());
    bindings
        .write_to_file(out_path.join("bindings.rs"))
        .expect("Couldn't write bindings!");

    println!(
        "cargo:rustc-env=TIDESDB_BINDINGS_PATH={}/bindings.rs",
        out_path.display()
    );
}
