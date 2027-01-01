fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        pkg_config::Config::new()
            .atleast_version("1.22")
            .probe("gstreamer-d3d11-1.0")
            .expect("GStreamer D3D11 development files are required for Windows video interop");

        cc::Build::new()
            .file("wgl_dx_interop.c")
            .warnings(true)
            .compile("servo_media_wgl_dx_interop");
        println!("cargo:rustc-link-lib=opengl32");
        println!("cargo:rerun-if-changed=wgl_dx_interop.c");
    }
}
