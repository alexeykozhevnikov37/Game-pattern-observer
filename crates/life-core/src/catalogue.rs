//! Names of periodic patterns, kept in a JSON file.

use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::pattern::{Category, PatternKey, Periodic, from_key};
use crate::rle;
use crate::shape::bbox;

/// The starting catalogue.
const ETALON: &str = include_str!("../../../assets/catalogue_etalon.json");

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
    /// The reference catalogue that the tests use; not the working one and not saved anywhere.
    pub fn etalon() -> Catalogue {
        Catalogue::parse(ETALON.as_bytes()).expect("the embedded catalogue is valid")
    }

    /// The catalogue of the file. A missing or unreadable file is an error and
    /// nothing is created.
    pub fn load(path: &Path) -> Result<Catalogue, CatalogueError> {
        let bytes = fs::read(path).map_err(CatalogueError::Io)?;
        let mut catalogue = Catalogue::parse(&bytes)?;
        catalogue.path = Some(path.to_path_buf());
        Ok(catalogue)
    }

    pub fn default_path() -> PathBuf {
        // The one catalogue: `assets/catalogue.json` in the workspace.
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/catalogue.json")
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The shapes named, in no particular order.
    pub fn keys(&self) -> impl Iterator<Item = &PatternKey> {
        self.index.keys()
    }

    pub fn name_of(&self, key: &PatternKey) -> Option<&str> {
        self.index.get(key).map(|&i| self.entries[i].name.as_str())
    }

    /// No names at all, for when the working file cannot be read.
    pub fn empty() -> Catalogue {
        Catalogue {
            entries: Vec::new(),
            index: FxHashMap::default(),
            path: None,
        }
    }

    /// Names a new shape and saves the file, if there is one. The file is read
    /// again first, so that names saved since it was loaded (by another window
    /// or by hand) are kept and checked against. Nothing changes on an error;
    /// a file that no longer parses is left as it is.
    pub fn add(&mut self, name: &str, pattern: &Periodic) -> Result<(), CatalogueError> {
        let mut fresh = match &self.path {
            Some(path) => match fs::read(path) {
                Ok(bytes) => Catalogue::parse(&bytes)?,
                // Written again from what this catalogue holds.
                Err(e) if e.kind() == ErrorKind::NotFound => self.copy(),
                Err(e) => return Err(CatalogueError::Io(e)),
            },
            None => self.copy(),
        };
        fresh.path = self.path.clone();
        fresh.push(name, pattern)?;
        fresh.save()?;
        *self = fresh;
        Ok(())
    }

    /// The entries and index, without the path.
    fn copy(&self) -> Catalogue {
        Catalogue {
            entries: self.entries.clone(),
            index: self.index.clone(),
            path: None,
        }
    }

    /// Adds the entry in memory only.
    fn push(&mut self, name: &str, pattern: &Periodic) -> Result<(), CatalogueError> {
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
        Ok(())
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
        fs::File::create(&temporary)
            .and_then(|mut file| {
                file.write_all(text.as_bytes())?;
                file.sync_all()
            })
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

    /// A directory with the working file in it, as a copy of the seed.
    fn scratch() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("catalogue.json");
        let seed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/catalogue_etalon.json");
        fs::copy(seed, &path).expect("seeded");
        (dir, path)
    }

    fn json(entries: &[Entry]) -> String {
        serde_json::to_string(entries).expect("entries serialise")
    }

    #[test]
    fn missing_file_is_refused_and_not_created() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("catalogue.json");
        let result = Catalogue::load(&path);
        assert!(matches!(result, Err(CatalogueError::Io(ref e)) if e.kind() == ErrorKind::NotFound));
        assert!(!path.exists());
        assert_eq!(fs::read_dir(dir.path()).expect("listed").count(), 0);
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
            let result = Catalogue::load(&path);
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
            let result = Catalogue::load(&path);
            assert!(matches!(result, Err(CatalogueError::Corrupt(_))), "{body}");
            assert_eq!(fs::read_to_string(&path).expect("read"), text);
        }
    }

    #[test]
    fn add_persists() {
        let (_dir, path) = scratch();
        let mut catalogue = Catalogue::load(&path).expect("created");
        // A moving pattern shows that the movement stored is that of the RLE.
        let moving = periodic(&shape("bo$2bo$3o2$10bo$11bo$9b3o!"));
        let still = periodic(&shape(TWO_BLOCKS));
        catalogue.add("  my thing ", &still).expect("added");
        catalogue.add("my fleet", &moving).expect("added");
        let read = Catalogue::load(&path).expect("readable");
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
        let mut catalogue = Catalogue::etalon();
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
        let mut catalogue = Catalogue::load(&path).expect("created");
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
    fn add_keeps_names_added_elsewhere() {
        let (_dir, path) = scratch();
        let mut first = Catalogue::load(&path).expect("created");
        let mut second = Catalogue::load(&path).expect("readable");
        let two_blocks = periodic(&shape(TWO_BLOCKS));
        let fleet = periodic(&shape("bo$2bo$3o2$10bo$11bo$9b3o!"));
        first.add("my thing", &two_blocks).expect("added");
        // Checked against the file as it is now, not as it was loaded.
        assert!(matches!(
            second.add("my thing", &fleet),
            Err(CatalogueError::DuplicateName(_))
        ));
        assert!(matches!(
            second.add("another", &two_blocks),
            Err(CatalogueError::AlreadyNamed(name)) if name == "my thing"
        ));
        second.add("my fleet", &fleet).expect("added");
        assert_eq!(second.name_of(&two_blocks.key), Some("my thing"));
        let read = Catalogue::load(&path).expect("readable");
        assert_eq!(read.name_of(&two_blocks.key), Some("my thing"));
        assert_eq!(read.name_of(&fleet.key), Some("my fleet"));
    }

    #[test]
    fn add_refuses_a_file_that_no_longer_parses() {
        let (_dir, path) = scratch();
        let mut catalogue = Catalogue::load(&path).expect("created");
        fs::write(&path, "{oops").expect("written");
        let new = periodic(&shape(TWO_BLOCKS));
        assert!(matches!(
            catalogue.add("my thing", &new),
            Err(CatalogueError::Corrupt(_))
        ));
        assert_eq!(fs::read_to_string(&path).expect("read"), "{oops");
        assert_eq!(catalogue.name_of(&new.key), None);
    }

    #[test]
    fn name_found_from_any_phase() {
        let catalogue = Catalogue::etalon();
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

    #[test]
    fn default_path_is_the_one_file_in_assets() {
        let path = Catalogue::default_path();
        assert_eq!(path.file_name().unwrap(), "catalogue.json");
        let folder = path.parent().unwrap().canonicalize().unwrap();
        assert_eq!(folder.file_name().unwrap(), "assets");
        assert!(folder.parent().unwrap().join("Cargo.toml").is_file());
    }
}
