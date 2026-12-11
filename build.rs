fn main() {
    // the cadmpeg commit linked in (Cargo.toml pins the same rev)
    println!("cargo:rustc-env=CADMPEG_REV=42ddd90");
    tauri_build::build();
}
