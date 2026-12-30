fn main() {
    tauri_build::build();
    // The Windows library test harness also instantiates Wry. Expose only
    // the application manifest to it. A previous Tauri static-runtime build
    // may have left an msvcrt.lib override at the top level of OUT_DIR.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rerun-if-env-changed=STATIC_VCRUNTIME");
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let resources = out.join("test-manifest");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::copy(out.join("resource.lib"), resources.join("resource.lib")).unwrap();
        println!("cargo:rustc-link-search=native={}", resources.display());
    }
}
