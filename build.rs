fn main() {
    // the cadmpeg commit linked in (Cargo.toml pins the same rev)
    println!("cargo:rustc-env=CADMPEG_REV=b01c2dc");
    tauri_build::build();
}
