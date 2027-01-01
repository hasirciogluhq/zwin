//! Puts the Windows build of zwin, named by ZWIN_GUEST_EXE, into the macOS program. scripts/build.sh sets it.
//! Without it the program still builds, and only the commands that start the VM's server report that it is missing.

use std::path::PathBuf;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ZWIN_GUEST_EXE");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("guest.exe");
    match env::var_os("ZWIN_GUEST_EXE").filter(|p| !p.is_empty()).map(PathBuf::from) {
        Some(path) => {
            println!("cargo:rerun-if-changed={}", path.display());
            fs::copy(&path, &out).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        }
        None => fs::write(&out, b"").unwrap(),
    }
}
