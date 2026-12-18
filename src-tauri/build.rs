fn main() {
    tauri_build::build();
    // The Windows library test harness also instantiates Wry. Make the same
    // Common Controls manifest generated for the application available to it.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!(
            "cargo:rustc-link-search=native={}",
            std::env::var("OUT_DIR").unwrap()
        );
    }
}
