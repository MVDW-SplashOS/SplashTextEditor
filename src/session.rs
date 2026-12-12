//! The open tabs between runs, with the text of what was not saved.

use crate::text::Format;
use gtk::glib;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<Tab>,
    pub selected: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tab {
    pub uri: Option<String>,
    /// the name of the draft: its text differs from the file, or has none
    pub draft: Option<String>,
    /// of the file the draft started from
    pub etag: Option<String>,
    pub format: Option<Format>,
    pub language: Option<String>,
    pub line: i32,
    pub column: i32,
}

pub fn default_dir() -> PathBuf {
    glib::user_state_dir().join("splash-text-editor")
}

impl Session {
    pub fn load(dir: &Path) -> Session {
        std::fs::read(dir.join("session.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// The drafts first: the list never names one that is not there. Drafts
    /// nothing refers to any more go last.
    pub fn save(&self, dir: &Path, drafts: &[(String, String)]) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        // unsaved text is nobody else's business
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let put = |name: &str, bytes: &[u8]| {
            let tmp = dir.join(format!("{name}.new"));
            std::fs::write(&tmp, bytes)?;
            std::fs::rename(tmp, dir.join(name))
        };
        for (name, text) in drafts {
            put(name, text.as_bytes())?;
        }
        put("session.json", &serde_json::to_vec_pretty(self)?)?;
        for e in std::fs::read_dir(dir)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("draft-") && !self.tabs.iter().any(|t| t.draft.as_ref() == Some(&name)) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(())
    }

    pub fn draft(dir: &Path, name: &str) -> Option<String> {
        // a name, never a path
        if !name.starts_with("draft-") || name.contains('/') {
            return None;
        }
        std::fs::read_to_string(dir.join(name)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("splash-text-session-{}", std::process::id()));
        assert_eq!(Session::load(&dir), Session::default());
        let tab = |d: &str| Tab { draft: Some(d.into()), line: 3, ..Default::default() };
        let mut s = Session { tabs: vec![tab("draft-1"), tab("draft-2")], selected: 1 };
        s.save(&dir, &[("draft-1".into(), "één".into()), ("draft-2".into(), "two".into())]).unwrap();
        assert_eq!(Session::load(&dir), s);
        assert_eq!(Session::draft(&dir, "draft-1").unwrap(), "één");
        // a closed tab takes its draft with it; the others stay without
        // being written again
        s.tabs.remove(1);
        s.save(&dir, &[]).unwrap();
        assert!(Session::draft(&dir, "draft-1").is_some() && Session::draft(&dir, "draft-2").is_none());
        assert!(Session::draft(&dir, "draft-/../session.json").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
