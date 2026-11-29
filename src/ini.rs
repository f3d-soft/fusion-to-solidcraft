//! The settings file, %APPDATA%\Fusion to SolidCraft\config.ini :
//!   [Preferences]  see main.rs
//! Order and unknown sections are kept as they are. (The INI code of G:\text-to-speech.)

use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Ini {
    path: PathBuf,
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn load(path: &Path) -> Ini {
        let mut ini = Ini { path: path.to_path_buf(), sections: Vec::new() };
        let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                ini.sections.push((line[1..line.len() - 1].to_string(), Vec::new()));
            } else if let (Some((k, v)), Some(sec)) = (line.split_once('='), ini.sections.last_mut()) {
                sec.1.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        ini
    }

    pub fn save(&self) -> Result<(), String> {
        let mut out = String::new();
        for (i, (name, keys)) in self.sections.iter().enumerate() {
            if i > 0 {
                out.push_str("\r\n");
            }
            out.push_str(&format!("[{name}]\r\n"));
            for (k, v) in keys {
                out.push_str(&format!("{k}={v}\r\n"));
            }
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&self.path, out).map_err(|e| format!("Can't save the settings ({}): {e}", self.path.display()))
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections.iter().find(|s| s.0.eq_ignore_ascii_case(section))?.1.iter().find(|k| k.0.eq_ignore_ascii_case(key)).map(|k| k.1.as_str())
    }

    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let value = value.replace(['\r', '\n'], " ");
        let sec = match self.sections.iter().position(|s| s.0.eq_ignore_ascii_case(section)) {
            Some(i) => &mut self.sections[i],
            None => {
                self.sections.push((section.to_string(), Vec::new()));
                self.sections.last_mut().unwrap()
            }
        };
        match sec.1.iter_mut().find(|k| k.0.eq_ignore_ascii_case(key)) {
            Some(k) => k.1 = value,
            None => sec.1.push((key.to_string(), value)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_settings() {
        let dir = std::env::temp_dir().join(format!("pdf2txt-ini-{}", std::process::id()));
        let p = dir.join("t.ini");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, "\u{feff}; note\r\n[Other]\r\nx=1\r\n\r\n[Preferences]\r\noutput_folder = G:\\out dir\r\n").unwrap();
        let mut ini = Ini::load(&p);
        assert_eq!(ini.get("preferences", "OUTPUT_FOLDER"), Some("G:\\out dir"));
        assert_eq!(ini.get("Preferences", "tesseract"), None);
        ini.set("Preferences", "tesseract", "C:\\T\r\nx.exe");
        ini.set("Preferences", "output_folder", "D:\\");
        ini.save().unwrap();
        let again = Ini::load(&p);
        assert_eq!(again.get("Other", "x"), Some("1"));
        assert_eq!(again.get("Preferences", "output_folder"), Some("D:\\"));
        assert_eq!(again.get("Preferences", "tesseract"), Some("C:\\T  x.exe"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_empty() {
        let ini = Ini::load(Path::new("Z:\\no\\such\\file.ini"));
        assert_eq!(ini.get("Preferences", "output_folder"), None);
    }
}
