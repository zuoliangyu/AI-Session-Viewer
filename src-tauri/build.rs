fn main() {
    let mut attributes = tauri_build::Attributes::new();

    // tauri-build links its application manifest into the app executable only.
    // The unit test executable needs it as well: without Common Controls v6
    // the dialog plugin's TaskDialogIndirect import cannot be resolved and
    // `cargo test` dies at startup with STATUS_ENTRYPOINT_NOT_FOUND. Let the
    // linker embed the same manifest (a copy of tauri-build's default) into
    // every target instead.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let manifest =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("windows-app-manifest.xml");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTUAC:NO");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        attributes = attributes
            .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());
    }

    tauri_build::try_build(attributes).expect("failed to run the Tauri build script");
}
