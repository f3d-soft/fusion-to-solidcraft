fn main() {
    // the cadmpeg commit linked in (Cargo.toml pins the same rev)
    println!("cargo:rustc-env=CADMPEG_REV=f752d32");
    tauri_build::build();
}
