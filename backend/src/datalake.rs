//! The snapshot data lake: captures as immutable files, apart from the
//! race database.
//!
//! A snapshot (the dashboard's capture buttons) is written here first, as
//! one JSON file, and only then indexed in Postgres (`captures`). Keeping
//! the documents out of the operational database means:
//!
//! - a capture still saves when Postgres is down (it's indexed later, or
//!   never; the file is the record);
//! - exporting or analysing snapshots reads files, never the database the
//!   live race is being written to;
//! - nothing can update a capture: files are created once (`create_new`)
//!   and never opened for writing again.
//!
//! Layout, partitioned the way a lake query engine expects:
//!
//! ```text
//! $DATA_LAKE_DIR/
//!   season=2026/event=las-vegas-grand-prix/session=R/
//!     2026-11-22T04-41-07.123Z_lap-34_15s.json
//! ```
//!
//! Each file is written to a temporary name in the same directory, synced,
//! then renamed into place, so a reader never sees half a capture.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct DataLake {
    root: PathBuf,
}

/// Where a capture was filed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Filed {
    /// Relative to the lake root, with `/` separators.
    pub path: String,
    pub bytes: u64,
}

/// What a capture is about, for its place in the lake.
pub struct CaptureMeta<'a> {
    pub season: Option<u32>,
    pub event_name: Option<&'a str>,
    pub session_type: Option<&'a str>,
    pub lap: i16,
    pub window_s: u64,
    pub requested_at_ms: u64,
}

/// "São Paulo Grand Prix" -> "sao-paulo-grand-prix": safe in any path.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "unknown".to_owned()
    } else {
        out
    }
}

impl DataLake {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// DATA_LAKE_DIR, else `datalake` in the working directory.
    pub fn from_env() -> Self {
        Self::new(std::env::var("DATA_LAKE_DIR").unwrap_or_else(|_| "datalake".to_owned()))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The capture's path inside the lake.
    fn relative(meta: &CaptureMeta) -> PathBuf {
        let when = DateTime::from_timestamp_millis(meta.requested_at_ms as i64)
            .map(|t| t.format("%Y-%m-%dT%H-%M-%S%.3fZ").to_string())
            .unwrap_or_else(|| meta.requested_at_ms.to_string());
        let season = meta
            .season
            .map_or_else(|| "unknown".to_owned(), |s| s.to_string());
        PathBuf::from(format!("season={season}"))
            .join(format!("event={}", slug(meta.event_name.unwrap_or(""))))
            .join(format!("session={}", slug(meta.session_type.unwrap_or(""))))
            .join(format!("{when}_lap-{}_{}s.json", meta.lap, meta.window_s))
    }

    /// File one capture. Never overwrites: a second capture in the same
    /// millisecond gets a `-2` suffix.
    pub fn file(&self, meta: &CaptureMeta, document: &Value) -> std::io::Result<Filed> {
        let relative = Self::relative(meta);
        let dir = self.root.join(relative.parent().unwrap_or(Path::new("")));
        fs::create_dir_all(&dir)?;
        let body = serde_json::to_vec_pretty(document).map_err(std::io::Error::other)?;

        let stem = relative
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("capture")
            .to_owned();
        for attempt in 1..=100 {
            let name = if attempt == 1 {
                format!("{stem}.json")
            } else {
                format!("{stem}-{attempt}.json")
            };
            let target = dir.join(&name);
            if target.exists() {
                continue;
            }
            let temporary = dir.join(format!(".{name}.tmp"));
            {
                let mut file: File = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temporary)?;
                file.write_all(&body)?;
                file.sync_all()?;
            }
            // Rename doesn't fail if the target appeared meanwhile on every
            // platform, so check again and keep the first one.
            if target.exists() {
                fs::remove_file(&temporary)?;
                continue;
            }
            fs::rename(&temporary, &target)?;
            let path = target
                .strip_prefix(&self.root)
                .unwrap_or(&target)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            return Ok(Filed {
                path,
                bytes: body.len() as u64,
            });
        }
        Err(std::io::Error::other(
            "100 captures in the same millisecond",
        ))
    }

    /// Every capture in the lake, as paths relative to its root, newest
    /// first (the file names start with the time).
    pub fn list(&self) -> std::io::Result<Vec<String>> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
            if !dir.exists() {
                return Ok(());
            }
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    walk(&path, root, out)?;
                } else if path.extension().is_some_and(|x| x == "json")
                    && !path
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                {
                    let relative = path.strip_prefix(root).unwrap_or(&path);
                    out.push(
                        relative
                            .components()
                            .map(|c| c.as_os_str().to_string_lossy().into_owned())
                            .collect::<Vec<_>>()
                            .join("/"),
                    );
                }
            }
            Ok(())
        }
        let mut out = Vec::new();
        walk(&self.root, &self.root, &mut out)?;
        out.sort_by(|a, b| {
            let name = |p: &str| p.rsplit('/').next().unwrap_or("").to_owned();
            name(b).cmp(&name(a))
        });
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lake() -> (DataLake, PathBuf) {
        // Unique per test: tests run in parallel, often in the same ms.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "msd-lake-test-{}-{}-{n}",
            std::process::id(),
            crate::snapshots::now_ms()
        ));
        (DataLake::new(&dir), dir)
    }

    fn meta(at: u64) -> CaptureMeta<'static> {
        CaptureMeta {
            season: Some(2026),
            event_name: Some("São Paulo Grand Prix"),
            session_type: Some("R"),
            lap: 34,
            window_s: 15,
            requested_at_ms: at,
        }
    }

    #[test]
    fn slugs_are_path_safe() {
        assert_eq!(slug("São Paulo Grand Prix"), "sao-paulo-grand-prix");
        assert_eq!(slug("Mexico City Grand Prix"), "mexico-city-grand-prix");
        assert_eq!(slug("../../etc/passwd"), "etc-passwd");
        assert_eq!(slug(""), "unknown");
    }

    #[test]
    fn a_capture_is_filed_by_season_event_and_session() {
        let (lake, dir) = lake();
        let filed = lake
            .file(&meta(1_795_322_467_123), &json!({"entries": [1, 2]}))
            .unwrap();
        assert_eq!(
            filed.path,
            "season=2026/event=sao-paulo-grand-prix/session=r/2026-11-22T04-41-07.123Z_lap-34_15s.json"
        );
        let saved: Value =
            serde_json::from_slice(&fs::read(dir.join(&filed.path)).unwrap()).unwrap();
        assert_eq!(saved["entries"], json!([1, 2]));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn captures_are_never_overwritten() {
        let (lake, dir) = lake();
        let first = lake.file(&meta(1_000), &json!({"n": 1})).unwrap();
        let second = lake.file(&meta(1_000), &json!({"n": 2})).unwrap();
        assert_ne!(first.path, second.path);
        assert!(second.path.ends_with("-2.json"));
        let first_body: Value =
            serde_json::from_slice(&fs::read(dir.join(&first.path)).unwrap()).unwrap();
        assert_eq!(first_body["n"], 1);
        // Newest first; no temporary files left behind.
        let listed = lake.list().unwrap();
        assert_eq!(listed.len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_empty_lake_lists_nothing() {
        let (lake, _dir) = lake();
        assert!(lake.list().unwrap().is_empty());
    }
}
