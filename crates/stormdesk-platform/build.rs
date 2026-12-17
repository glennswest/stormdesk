//! The integration test shows a Slint image cursor, an experimental feature its `slint!` code must
//! turn on. The library itself uses no experimental feature.

fn main() {
    println!("cargo:rustc-env=SLINT_ENABLE_EXPERIMENTAL_FEATURES=custom-mouse-cursor");
}
