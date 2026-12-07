fn main() {
    #[cfg(target_os = "linux")]
    ensure_xkbcommon_x11_link_target();
}

#[cfg(target_os = "linux")]
fn ensure_xkbcommon_x11_link_target() {
    use std::path::Path;

    let search_dirs = [
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
    ];

    if search_dirs
        .iter()
        .any(|dir| Path::new(dir).join("libxkbcommon-x11.so").exists())
    {
        return;
    }

    let Some(so0_path) = search_dirs
        .iter()
        .map(|dir| Path::new(dir).join("libxkbcommon-x11.so.0"))
        .find(|p| p.exists())
    else {
        return;
    };

    let Ok(out_dir) = std::env::var("OUT_DIR") else {
        return;
    };
    let out_path = Path::new(&out_dir);
    let link_path = out_path.join("libxkbcommon-x11.so");
    if link_path.exists() {
        let _ = std::fs::remove_file(&link_path);
    }

    if std::os::unix::fs::symlink(&so0_path, &link_path).is_ok() {
        println!("cargo:rustc-link-search=native={}", out_path.display());
    }
}
