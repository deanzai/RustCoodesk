fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    #[cfg(target_os = "windows")]
    {
        // Embed app.manifest via MSVC linker when building on Windows
        let manifest_path = std::env::current_dir()
            .expect("current_dir")
            .join("app.manifest");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
            manifest_path.display()
        );
    }
}
