fn main() {
    println!("cargo:rerun-if-changed=src/webview/webkit.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && std::env::var_os("CARGO_FEATURE_QUICKJS").is_some()
    {
        cc::Build::new()
            .file("src/webview/webkit.m")
            .flag("-fobjc-arc")
            .compile("herdr_webkit");
        for framework in ["WebKit", "AppKit", "Foundation"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
