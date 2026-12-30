use std::env;
use std::path::Path;
use std::process::Command;

const TARGET: &str = "x86_64-unknown-linux-gnu";
const COMPILER_SHA256: &str = "1b4f8035447afe307ce1c48239579948ddab8b0014e09f44661e7eafd63192de";

pub fn configure() {
    println!("cargo:rustc-check-cfg=cfg(leindex_blood_kernels)");
    println!("cargo:rerun-if-env-changed=LEINDEX_BLOOD");
    println!("cargo:rerun-if-env-changed=BLOOD_CC");
    println!("cargo:rerun-if-changed=native/blood");
    if env::var_os("CARGO_FEATURE_SEARCH").is_none() {
        return;
    }
    let Some(path) = env::var_os("LEINDEX_BLOOD") else {
        return;
    };
    assert!(
        env::var("HOST").as_deref() == Ok(TARGET) && env::var("TARGET").as_deref() == Ok(TARGET),
        "LEINDEX_BLOOD is supported only in a native {TARGET} build; unset it for portable Rust"
    );
    let path = Path::new(&path);
    assert!(
        path.is_absolute() && path.is_file(),
        "LEINDEX_BLOOD must name the absolute path of the verified Blood compiler"
    );
    println!("cargo:rerun-if-changed={}", path.display());
    check_compiler(path);
    let out = env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo");
    let out = Path::new(&out);
    let archive = out.join("libleindex_blood_kernels.a");
    let status = Command::new(path)
        .current_dir("native/blood")
        .arg("--db")
        .arg(out.join("blood-db"))
        .args([
            "build",
            "leindex_kernels",
            "--release",
            "--opt=3",
            "--emit=staticlib",
            "--rt-prefix=leindex_blood_rt",
            "--target",
            TARGET,
            "--emit-header",
        ])
        .arg(out.join("leindex_blood_kernels.h"))
        .arg("-o")
        .arg(&archive)
        .status()
        .expect("could not launch pinned Blood compiler");
    assert!(
        status.success() && archive.is_file(),
        "Blood static kernel build failed: {status}"
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=leindex_blood_kernels");
    println!("cargo:rustc-cfg=leindex_blood_kernels");
}

fn check_compiler(path: &Path) {
    let sum = Command::new("sha256sum")
        .arg("--")
        .arg(path)
        .output()
        .expect("sha256sum is required to verify the Blood compiler");
    assert!(
        sum.status.success() && sum.stdout.starts_with(COMPILER_SHA256.as_bytes()),
        "LEINDEX_BLOOD must point to the pinned Blood 0.0.25 Linux x86_64 binary"
    );
}
