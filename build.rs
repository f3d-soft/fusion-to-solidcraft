fn main() {
    // the cadmpeg commit linked in (Cargo.toml pins the same rev)
    println!("cargo:rustc-env=CADMPEG_REV=d0e427b");
    tauri_build::build();
}
