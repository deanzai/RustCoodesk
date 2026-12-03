fn main() {
    println!("cargo:rerun-if-changed=../../app.manifest");
    println!("cargo:rerun-if-changed=../../target/dist-build/release/rust-coodesk.exe");
    #[cfg(target_os = "windows")]
    {
        let manifest_path = std::env::current_dir()
            .expect("current_dir")
            .join("../../app.manifest");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
            manifest_path.display()
        );
    }
}
