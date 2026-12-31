//! Small things remembered between runs: theme, recent files and signatures.

use std::path::{Path, PathBuf};

pub fn config_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
    };
    base.unwrap_or_else(std::env::temp_dir).join("Folio")
}

fn write(name: &str, content: &str) {
    let dir = config_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join(name), content);
    }
}

pub fn dark_mode() -> bool {
    std::fs::read_to_string(config_dir().join("theme.txt")).is_ok_and(|s| s.trim() == "dark")
}

pub fn set_dark_mode(dark: bool) {
    write("theme.txt", if dark { "dark" } else { "light" });
}

pub fn recent_files() -> Vec<PathBuf> {
    std::fs::read_to_string(config_dir().join("recent.txt"))
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .take(6)
        .collect()
}

pub fn remember_file(path: &Path) -> Vec<PathBuf> {
    let mut list = recent_files();
    list.retain(|p| p != path);
    list.insert(0, path.to_path_buf());
    list.truncate(6);
    let text: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
    write("recent.txt", &text.join("\n"));
    list
}

pub fn clear_recent() {
    write("recent.txt", "");
}

fn signature_dir() -> PathBuf {
    config_dir().join("signatures")
}

pub fn load_signatures() -> Vec<(PathBuf, image::RgbaImage)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(signature_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|p| image::open(&p).ok().map(|i| (p, i.into_rgba8())))
        .collect()
}

pub fn save_signature(img: &image::RgbaImage) -> anyhow::Result<PathBuf> {
    let dir = signature_dir();
    std::fs::create_dir_all(&dir)?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
    let path = dir.join(format!("signature-{stamp}.png"));
    img.save(&path)?;
    Ok(path)
}
