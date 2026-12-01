fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // clap builds all subcommands eagerly in one frame, close to the default 1 MiB Windows main stack.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
