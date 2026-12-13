fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // Oboe links libc++_static. Its ABI symbols come from the same NDK.
        println!("cargo:rustc-link-arg=-lc++abi");
        println!("cargo:rustc-link-arg=-Wl,--no-undefined");
    }
}
