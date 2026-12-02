//! Licence agreement (EULA): which version the user accepted, kept in its own file in the app
//! config dir (not in the settings, so a settings reset or a damaged settings file never
//! touches it). Until the current version is accepted JBJ processes nothing: no manual job,
//! no hot folder.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Version of the text in `legal/EULA.*.md`: change it whenever the text changes, so JBJ asks
/// to accept the new one.
pub const VERSION: &str = "1.0";
pub const FILE_NAME: &str = "eula.json";

/// What was accepted, when and in which language.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Acceptance {
    pub version: String,
    /// Seconds since the epoch (UTC).
    pub accepted_at: u64,
    /// Language of the text shown ("it" | "en").
    pub language: String,
    /// JBJ version at the time.
    pub app_version: String,
    /// The clauses listed under articles 1341–1342 of the Italian Civil Code were approved
    /// with their own check box.
    pub clauses_approved: bool,
}

/// The acceptance on file, if readable.
pub fn read(path: &Path) -> Option<Acceptance> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// True when the current version was accepted, with the specific approval of the clauses.
pub fn accepted(path: &Path) -> bool {
    read(path).is_some_and(|a| a.version == VERSION && a.clauses_approved)
}

/// Records the acceptance of the current version (written to a temporary file, then renamed).
pub fn record(path: &Path, language: &str, now: u64) -> std::io::Result<Acceptance> {
    let a = Acceptance {
        version: VERSION.into(),
        accepted_at: now,
        language: if language == "en" { "en" } else { "it" }.into(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        clauses_approved: true,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&a).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_version_counts() {
        let dir = std::env::temp_dir().join(format!("jbj-eula-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(FILE_NAME);
        assert!(!accepted(&path), "nothing on file");
        let a = record(&path, "en", 1_800_000_000).unwrap();
        assert_eq!(read(&path), Some(a.clone()));
        assert!(accepted(&path));
        // an older text, or one without the clause approval, asks again
        let old = Acceptance { version: "0.9".into(), ..a.clone() };
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(!accepted(&path));
        let partial = Acceptance { clauses_approved: false, ..a };
        std::fs::write(&path, serde_json::to_vec(&partial).unwrap()).unwrap();
        assert!(!accepted(&path));
        std::fs::write(&path, b"not json").unwrap();
        assert!(!accepted(&path), "unreadable: asks again");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
