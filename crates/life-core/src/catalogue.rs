//! Names of periodic patterns, kept in a JSON file.

use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::pattern::{Category, PatternKey, Periodic, from_key};
use crate::rle;
use crate::shape::bbox;

/// The starting catalogue.
const BUILTIN: &str = include_str!("../../../assets/catalogue.json");

/// Version of the file schema.
const VERSION: u32 = 1;

/// Largest bounding box of an entry, in cells: the solo test needs a grid of
/// that size, so a mistyped run count must not ask for all the memory.
const MAX_AREA: i64 = 1 << 26;

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Entry {
    pub name: String,
    pub rle: String,
    pub category: Category,
    pub period: u32,
    /// Displacement over one period of the phase in `rle`.
    pub dx: i32,
    pub dy: i32,
}

#[derive(Debug)]
pub enum CatalogueError {
    Io(io::Error),
    Corrupt(String),
    EmptyName,
    DuplicateName(String),
    AlreadyNamed(String),
    NotPeriodic,
}

#[derive(Serialize, Deserialize)]
struct CatalogueFile {
    version: u32,
    patterns: Vec<Entry>,
}

/// Named patterns, found by name or by shape.
pub struct Catalogue {
    entries: Vec<Entry>,
    /// The entry of each shape.
    index: FxHashMap<PatternKey, usize>,
    /// Where changes are saved, if anywhere.
    path: Option<PathBuf>,
}

impl Catalogue {
    /// The starting catalogue, which is not saved anywhere.
    pub fn builtin() -> Catalogue {
        Catalogue::parse(BUILTIN.as_bytes()).expect("the embedded catalogue is valid")
    }

    /// The catalogue of the file, which is first written from the builtin one
    /// if missing. A file that cannot be understood is left as it is.
    pub fn load_or_init(path: &Path) -> Result<Catalogue, CatalogueError> {
        let (mut catalogue, missing) = match fs::read(path) {
            Ok(bytes) => (Catalogue::parse(&bytes)?, false),
            Err(e) if e.kind() == ErrorKind::NotFound => (Catalogue::builtin(), true),
            Err(e) => return Err(CatalogueError::Io(e)),
        };
        catalogue.path = Some(path.to_path_buf());
        if missing {
            catalogue.save()?;
        }
        Ok(catalogue)
    }

    /// `catalogue.json` beside the executable.
    pub fn default_path() -> PathBuf {
        let exe = std::env::current_exe().unwrap_or_default();
        exe.parent().unwrap_or(Path::new("")).join("catalogue.json")
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn name_of(&self, key: &PatternKey) -> Option<&str> {
        self.index.get(key).map(|&i| self.entries[i].name.as_str())
    }

    /// Names a new shape and saves the file, if there is one. Nothing changes
    /// on an error.
    pub fn add(&mut self, name: &str, pattern: &Periodic) -> Result<(), CatalogueError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(CatalogueError::EmptyName);
        }
        if self.entries.iter().any(|e| e.name == name) {
            return Err(CatalogueError::DuplicateName(name.to_string()));
        }
        if let Some(old) = self.name_of(&pattern.key) {
            return Err(CatalogueError::AlreadyNamed(old.to_string()));
        }
        // The stored cells are the key's, which may be turned from `pattern`.
        let stored = from_key(&pattern.key);
        self.entries.push(Entry {
            name: name.to_string(),
            rle: pattern.key.to_rle(),
            category: stored.category(),
            period: stored.period,
            dx: stored.dx,
            dy: stored.dy,
        });
        self.index
            .insert(pattern.key.clone(), self.entries.len() - 1);
        self.save().inspect_err(|_| {
            self.entries.pop();
            self.index.remove(&pattern.key);
        })
    }

    /// Writes the file through a temporary one, so that it is never half
    /// written. Does nothing without a path.
    pub fn save(&self) -> Result<(), CatalogueError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let file = CatalogueFile {
            version: VERSION,
            patterns: self.entries.clone(),
        };
        let text = serde_json::to_string_pretty(&file).expect("entries serialise");
        let mut temporary = OsString::from(path);
        temporary.push(".tmp");
        fs::write(&temporary, text)
            .and_then(|()| fs::rename(&temporary, path))
            .map_err(CatalogueError::Io)
    }

    fn parse(bytes: &[u8]) -> Result<Catalogue, CatalogueError> {
        let file: CatalogueFile =
            serde_json::from_slice(bytes).map_err(|e| CatalogueError::Corrupt(e.to_string()))?;
        if file.version != VERSION {
            return Err(CatalogueError::Corrupt(format!(
                "unknown version {}",
                file.version
            )));
        }
        let mut index = FxHashMap::default();
        for (i, entry) in file.patterns.iter().enumerate() {
            let key = key_of(&entry.rle).ok_or_else(|| {
                CatalogueError::Corrupt(format!("bad pattern for {:?}", entry.name))
            })?;
            index.entry(key).or_insert(i);
        }
        Ok(Catalogue {
            entries: file.patterns,
            index,
            path: None,
        })
    }
}

/// The key of an entry's RLE, if it is a periodic pattern of a testable size.
fn key_of(body: &str) -> Option<PatternKey> {
    let cells = rle::parse(body).ok()?.cells;
    let b = bbox(&cells)?;
    if i64::from(b.width()) * i64::from(b.height()) > MAX_AREA {
        return None;
    }
    PatternKey::from_rle(body).ok()
}

/// A label for a pattern without a name, for example `osc-p2-6c-3fa9c1`.
pub fn auto_label(p: &Periodic) -> String {
    let kind = match p.category() {
        Category::Still => "still",
        Category::Oscillator => "osc",
        Category::Ship => "ship",
        Category::Other => unreachable!("a periodic pattern has a periodic category"),
    };
    format!(
        "{kind}-p{}-{}c-{}",
        p.period,
        p.key.cells().len(),
        p.fingerprint()
    )
}

/// The pattern's name, or "unknown " and its label.
pub fn display_name(cat: &Catalogue, p: &Periodic) -> String {
    match cat.name_of(&p.key) {
        Some(name) => name.to_string(),
        None => format!("unknown {}", auto_label(p)),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use tempfile::TempDir;

    use super::*;
    use crate::pattern::{Verdict, solo};
    use crate::shape::{normalize, orientations};
    use crate::{Cell, rle};

    const BLOCK: &str = "2o$2o!";
    const BEACON: &str = "2o2b$o3b$3bo$2b2o!";
    /// Periodic, but two patterns under the independence rule, so never built in.
    const TWO_BLOCKS: &str = "2o5b2o$2o5b2o!";

    fn shape(body: &str) -> Vec<Cell> {
        normalize(&rle::parse(body).expect("should parse").cells).0
    }

    fn periodic(cells: &[Cell]) -> Arc<Periodic> {
        match solo(cells) {
            Verdict::Periodic(p) => p,
            Verdict::Other => panic!("not periodic"),
        }
    }

    /// A directory and the catalogue path in it, with no file yet.
    fn scratch() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("catalogue.json");
        (dir, path)
    }

    fn json(entries: &[Entry]) -> String {
        serde_json::to_string(entries).expect("entries serialise")
    }

    #[test]
    fn missing_file_is_created() {
        let (dir, path) = scratch();
        let made = Catalogue::load_or_init(&path).expect("created");
        assert!(path.exists());
        let builtin = json(Catalogue::builtin().entries());
        assert_eq!(json(made.entries()), builtin);
        let read = Catalogue::load_or_init(&path).expect("readable");
        assert_eq!(json(read.entries()), builtin);
        assert_eq!(fs::read_dir(dir.path()).expect("listed").count(), 1);
    }

    #[test]
    fn corrupt_file_is_refused_and_kept() {
        let (_dir, path) = scratch();
        for text in [
            "{not json",
            r#"{"version": 2, "patterns": []}"#,
            r#"{"patterns": []}"#,
        ] {
            fs::write(&path, text).expect("written");
            let result = Catalogue::load_or_init(&path);
            assert!(matches!(result, Err(CatalogueError::Corrupt(_))), "{text}");
            assert_eq!(fs::read(&path).expect("read"), text.as_bytes());
        }
    }

    #[test]
    fn bad_entry_is_refused() {
        let (_dir, path) = scratch();
        // Not RLE, not periodic, and too spread out to simulate.
        for body in ["zz!", "o!", "o1000000000$o!"] {
            let text = format!(
                r#"{{"version": 1, "patterns": [{{"name": "x", "rle": "{body}",
                "category": "still", "period": 1, "dx": 0, "dy": 0}}]}}"#
            );
            fs::write(&path, &text).expect("written");
            let result = Catalogue::load_or_init(&path);
            assert!(matches!(result, Err(CatalogueError::Corrupt(_))), "{body}");
            assert_eq!(fs::read_to_string(&path).expect("read"), text);
        }
    }

    #[test]
    fn add_persists() {
        let (_dir, path) = scratch();
        let mut catalogue = Catalogue::load_or_init(&path).expect("created");
        // A moving pattern shows that the movement stored is that of the RLE.
        let moving = periodic(&shape("bo$2bo$3o2$10bo$11bo$9b3o!"));
        let still = periodic(&shape(TWO_BLOCKS));
        catalogue.add("  my thing ", &still).expect("added");
        catalogue.add("my fleet", &moving).expect("added");
        let read = Catalogue::load_or_init(&path).expect("readable");
        assert_eq!(read.name_of(&still.key), Some("my thing"));
        assert_eq!(read.name_of(&moving.key), Some("my fleet"));
        assert_eq!(display_name(&read, &still), "my thing");
        let entry = read.entries().last().expect("not empty");
        let stored = periodic(&shape(&entry.rle));
        assert_eq!(
            (entry.category, entry.period, entry.dx, entry.dy),
            (stored.category(), stored.period, stored.dx, stored.dy)
        );
    }

    #[test]
    fn add_rejects() {
        let mut catalogue = Catalogue::builtin();
        let count = catalogue.entries().len();
        let new = periodic(&shape(TWO_BLOCKS));
        for name in ["", "   "] {
            assert!(matches!(
                catalogue.add(name, &new),
                Err(CatalogueError::EmptyName)
            ));
        }
        assert!(matches!(
            catalogue.add(" block ", &new),
            Err(CatalogueError::DuplicateName(name)) if name == "block"
        ));
        assert!(matches!(
            catalogue.add("brick", &periodic(&shape(BLOCK))),
            Err(CatalogueError::AlreadyNamed(name)) if name == "block"
        ));
        assert_eq!(catalogue.entries().len(), count);
        assert_eq!(catalogue.name_of(&new.key), None);
        let unknown = format!("unknown {}", auto_label(&new));
        assert_eq!(display_name(&catalogue, &new), unknown);
    }

    #[test]
    fn add_that_cannot_be_saved_changes_nothing() {
        let (dir, path) = scratch();
        let mut catalogue = Catalogue::load_or_init(&path).expect("created");
        drop(dir);
        let new = periodic(&shape(TWO_BLOCKS));
        assert!(matches!(
            catalogue.add("my thing", &new),
            Err(CatalogueError::Io(_))
        ));
        assert_eq!(catalogue.name_of(&new.key), None);
        assert!(catalogue.entries().iter().all(|e| e.name != "my thing"));
    }

    #[test]
    fn name_found_from_any_phase() {
        let catalogue = Catalogue::builtin();
        let beacon = periodic(&shape(BEACON));
        for phase in &beacon.phases {
            for turned in orientations(phase) {
                let key = &periodic(&turned).key;
                assert_eq!(catalogue.name_of(key), Some("beacon"));
            }
        }
    }

    #[test]
    fn auto_label_format() {
        let label = auto_label(&periodic(&shape(BEACON)));
        let hash = label.strip_prefix("osc-p2-6c-").expect("the prefix");
        assert_eq!(hash.len(), 6);
        assert!(hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert!(auto_label(&periodic(&shape(BLOCK))).starts_with("still-p1-4c-"));
        assert!(auto_label(&periodic(&shape("bo$2bo$3o!"))).starts_with("ship-p4-5c-"));
    }
}
