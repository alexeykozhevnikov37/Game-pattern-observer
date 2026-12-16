//! Pattern statistics over many soups, one file per kind of soup, and the
//! files that keep unsettled soups (spec §10).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::pattern::{Category, PatternKey, from_key};
use crate::rle::{self, RleError};
use crate::shape::{bbox, translate};
use crate::sim::{Outcome, RunResult};
use crate::soup::{SoupKind, SoupSpec, validate};
use crate::{Cell, PERIOD_LIMIT, STEP_LIMIT};

/// Version of the statistics file schema.
const VERSION: u32 = 1;

/// The comment line that marks a soup file written by [`write_unsettled`].
const MARKER: &str = "life-observer soup";

/// A saved origin lies within this distance of (0,0), so that adding a cell
/// offset to it cannot overflow.
const MAX_ORIGIN: u32 = 1 << 30;

/// What is known about one pattern. Its name is not kept: the catalogue has it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct PatternStat {
    pub occurrences: u64,
    pub category: Category,
    pub period: u32,
}

/// The accumulated statistics of one kind of soup.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct StatsFile {
    pub version: u32,
    pub soup: SoupKind,
    pub step_limit: u64,
    pub period_limit: u32,
    pub soups_run: u64,
    pub soups_settled: u64,
    pub soups_unsettled: u64,
    /// Live cells at generation 0, over the settled soups only.
    pub starting_cells_settled: u64,
    /// By [`PatternKey::to_rle`].
    pub patterns: BTreeMap<String, PatternStat>,
}

/// Why a statistics file could not be read or written.
#[derive(Debug)]
pub enum StatsError {
    Io(io::Error),
    Corrupt(String),
    KindMismatch,
    LimitMismatch { file_step: u64, file_period: u32 },
}

impl fmt::Display for StatsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StatsError::Io(e) => e.fmt(f),
            StatsError::Corrupt(why) => write!(f, "the file is corrupt: {why}"),
            StatsError::KindMismatch => write!(f, "the file is for another kind of soup"),
            StatsError::LimitMismatch {
                file_step,
                file_period,
            } => write!(
                f,
                "the file was built with step limit {file_step} and period limit {file_period}, \
                 not {STEP_LIMIT} and {PERIOD_LIMIT}"
            ),
        }
    }
}

impl StatsFile {
    /// Empty statistics under the current limits.
    pub fn new(kind: &SoupKind) -> Self {
        StatsFile {
            version: VERSION,
            soup: kind.clone(),
            step_limit: STEP_LIMIT,
            period_limit: PERIOD_LIMIT,
            soups_run: 0,
            soups_settled: 0,
            soups_unsettled: 0,
            starting_cells_settled: 0,
            patterns: BTreeMap::new(),
        }
    }

    /// Where the statistics of `kind` are kept: the `stats` folder of `dir`.
    pub fn path(dir: &Path, kind: &SoupKind) -> PathBuf {
        dir.join("stats").join(format!("{}.json", kind.slug()))
    }

    /// The statistics saved in `dir`, or empty ones if there is no file. A
    /// file that cannot be merged into is an error and is left as it is.
    pub fn load_or_new(dir: &Path, kind: &SoupKind) -> Result<Self, StatsError> {
        let bytes = match fs::read(Self::path(dir, kind)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::new(kind)),
            Err(e) => return Err(StatsError::Io(e)),
        };
        let file: StatsFile =
            serde_json::from_slice(&bytes).map_err(|e| StatsError::Corrupt(e.to_string()))?;
        if file.version != VERSION {
            let why = format!("unknown version {}", file.version);
            return Err(StatsError::Corrupt(why));
        }
        if (file.step_limit, file.period_limit) != (STEP_LIMIT, PERIOD_LIMIT) {
            return Err(StatsError::LimitMismatch {
                file_step: file.step_limit,
                file_period: file.period_limit,
            });
        }
        if file.soup != *kind {
            return Err(StatsError::KindMismatch);
        }
        Ok(file)
    }

    /// Counts one run. An unsettled soup is only counted as run.
    pub fn add(&mut self, r: &RunResult) {
        self.soups_run += 1;
        if r.outcome != Outcome::Settled {
            self.soups_unsettled += 1;
            return;
        }
        self.soups_settled += 1;
        self.starting_cells_settled += r.initial_population;
        for (key, &occurrences) in &r.census {
            self.patterns
                .entry(key.to_rle())
                .or_insert_with(|| new_stat(key))
                .occurrences += occurrences;
        }
    }

    /// Adds the counts of `other`, which is of the same kind of soup.
    pub fn merge(&mut self, other: &StatsFile) {
        self.soups_run += other.soups_run;
        self.soups_settled += other.soups_settled;
        self.soups_unsettled += other.soups_unsettled;
        self.starting_cells_settled += other.starting_cells_settled;
        for (key, stat) in &other.patterns {
            match self.patterns.get_mut(key) {
                Some(mine) => mine.occurrences += stat.occurrences,
                None => {
                    self.patterns.insert(key.clone(), stat.clone());
                }
            }
        }
    }

    /// Writes the file through a temporary one, so that a killed run cannot
    /// leave it half written.
    pub fn save(&self, dir: &Path) -> Result<(), StatsError> {
        let path = Self::path(dir, &self.soup);
        fs::create_dir_all(dir.join("stats")).map_err(StatsError::Io)?;
        // Named after the process, so that two runs do not share it.
        let mut temporary = OsString::from(&path);
        temporary.push(format!(".{}.tmp", std::process::id()));
        fs::File::create(&temporary)
            .and_then(|mut file| {
                file.write_all(self.to_json().as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&temporary, &path))
            .map_err(|e| {
                // The error to report is the first one.
                let _ = fs::remove_file(&temporary);
                StatsError::Io(e)
            })
    }

    /// Writes these statistics to a new file beside the one of their kind,
    /// for when they cannot be merged into it, and returns its path.
    pub fn save_unsaved(&self, dir: &Path) -> io::Result<PathBuf> {
        let folder = dir.join("stats");
        let path = folder.join(format!(
            "{}.unsaved-{}.json",
            self.soup.slug(),
            std::process::id()
        ));
        fs::create_dir_all(&folder)?;
        fs::File::create_new(&path)?.write_all(self.to_json().as_bytes())?;
        Ok(path)
    }

    fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("statistics serialise")
    }

    /// Occurrences per cell of soup area, dead cells included, over the
    /// settled soups; 0 if there are none.
    pub fn per_cell(&self, occurrences: u64) -> f64 {
        if self.soups_settled == 0 {
            0.0
        } else {
            occurrences as f64 / (self.soups_settled as f64 * self.soup.area() as f64)
        }
    }
}

/// The entry of a pattern not yet counted.
fn new_stat(key: &PatternKey) -> PatternStat {
    let pattern = from_key(key);
    PatternStat {
        occurrences: 0,
        category: pattern.category(),
        period: pattern.period,
    }
}

/// Saves a soup's starting cells and definition as an RLE file in the
/// `unsettled` directory of `dir`, and returns its path.
pub fn write_unsettled(dir: &Path, spec: &SoupSpec, cells: &[Cell]) -> io::Result<PathBuf> {
    let (x, y) = bbox(cells).map_or((0, 0), |b| (b.x0, b.y0));
    let kind = serde_json::to_string(&spec.kind).expect("a soup kind serialises");
    let comments = [
        MARKER.to_string(),
        format!("kind={kind}"),
        format!("seed=0x{:016x}", spec.seed),
        format!("origin={x},{y}"),
    ];
    let dir = dir.join("unsettled");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}-seed{:016x}.rle", spec.kind.slug(), spec.seed));
    fs::write(&path, rle::write(cells, &comments))?;
    Ok(path)
}

/// A soup read from a file.
pub struct LoadedSoup {
    pub cells: Vec<Cell>,
    pub spec: Option<SoupSpec>,
}

/// Reads an RLE file, with the soup definition if [`write_unsettled`] wrote
/// it. The cells go to the saved origin, else are centred on (0,0). Metadata
/// that cannot be trusted is ignored.
pub fn read_soup(text: &str) -> Result<LoadedSoup, RleError> {
    let rle = rle::parse(text)?;
    let marked = rle.comments.iter().any(|c| c == MARKER);
    let field = |name: &str| {
        rle.comments
            .iter()
            .filter(|_| marked)
            .find_map(|c| c.strip_prefix(name))
    };
    let kind = field("kind=")
        .and_then(|json| serde_json::from_str::<SoupKind>(json).ok())
        .filter(|kind| validate(kind).is_ok());
    let seed = field("seed=0x").and_then(|hex| u64::from_str_radix(hex, 16).ok());
    let spec = kind.zip(seed).map(|(kind, seed)| SoupSpec { kind, seed });
    let origin = field("origin=").and_then(parse_origin).unwrap_or_else(|| {
        let (width, height) = bbox(&rle.cells).map_or((0, 0), |b| (b.width(), b.height()));
        (-(width / 2), -(height / 2))
    });
    Ok(LoadedSoup {
        cells: translate(&rle.cells, origin),
        spec,
    })
}

/// Reads `x,y`, refusing a corner too far out to add the cells to.
fn parse_origin(text: &str) -> Option<Cell> {
    let (x, y) = text.split_once(',')?;
    let coordinate = |t: &str| {
        t.parse::<i32>()
            .ok()
            .filter(|v| v.unsigned_abs() < MAX_ORIGIN)
    };
    Some((coordinate(x)?, coordinate(y)?))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::classifier::Census;
    use crate::rng::SplitMix64;
    use crate::shape::bbox;
    use crate::soup::{Symmetry, Template, generate};
    use crate::{Rect, rle};

    const BLOCK: &str = "2o$2o!";
    const GLIDER: &str = "bo$2bo$3o!";

    fn rect_kind(p: f64) -> SoupKind {
        SoupKind {
            template: Template::Rect { m: 16, n: 16, p },
            symmetry: Symmetry::None,
        }
    }

    fn key(body: &str) -> PatternKey {
        PatternKey::from_rle(body).expect("periodic")
    }

    fn settled(initial_population: u64, patterns: &[(&str, u64)]) -> RunResult {
        RunResult {
            outcome: Outcome::Settled,
            generation: 100,
            census: patterns.iter().map(|&(body, n)| (key(body), n)).collect(),
            initial_population,
        }
    }

    fn unsettled() -> RunResult {
        RunResult {
            outcome: Outcome::StepLimit,
            generation: 50_000,
            census: Census::from([(key(GLIDER), 3)]),
            initial_population: 70,
        }
    }

    fn sample() -> StatsFile {
        let mut stats = StatsFile::new(&rect_kind(0.5));
        stats.add(&settled(100, &[(BLOCK, 2), (GLIDER, 1)]));
        stats.add(&unsettled());
        stats
    }

    #[test]
    fn add_settled_and_unsettled() {
        let mut stats = StatsFile::new(&rect_kind(0.5));
        stats.add(&settled(100, &[(BLOCK, 2)]));
        stats.add(&unsettled());
        assert_eq!(
            (stats.soups_run, stats.soups_settled, stats.soups_unsettled),
            (2, 1, 1)
        );
        assert_eq!(stats.starting_cells_settled, 100);
        let block = PatternStat {
            occurrences: 2,
            category: Category::Still,
            period: 1,
        };
        assert_eq!(
            stats.patterns,
            BTreeMap::from([(key(BLOCK).to_rle(), block)])
        );
    }

    #[test]
    fn per_cell_divides_by_the_area_of_the_settled_soups() {
        let kind = SoupKind {
            template: Template::Rect {
                m: 100,
                n: 50,
                p: 0.5,
            },
            symmetry: Symmetry::None,
        };
        let mut stats = StatsFile::new(&kind);
        // How many cells were alive at the start does not matter.
        stats.add(&settled(100, &[(BLOCK, 2)]));
        assert_eq!(stats.per_cell(2), 2.0 / 5000.0);
        stats.add(&settled(2000, &[(BLOCK, 3)]));
        stats.add(&unsettled());
        assert_eq!(stats.per_cell(5), 5.0 / 10_000.0);
    }

    #[test]
    fn patterns_have_no_name_and_files_that_have_one_still_load() {
        let text = json(&sample());
        assert!(!text.contains("\"name\""), "{text}");
        let named = text.replace("\"occurrences\"", "\"name\":\"old\",\"occurrences\"");
        assert_ne!(named, text);
        let dir = tempfile::tempdir().expect("a temporary directory");
        write_file(dir.path(), &named);
        let read = StatsFile::load_or_new(dir.path(), &rect_kind(0.5)).expect("loaded");
        assert_eq!(read, sample());
    }

    #[test]
    fn merge_sums_everything() {
        let mut stats = sample();
        let mut other = StatsFile::new(&rect_kind(0.5));
        other.add(&settled(50, &[(BLOCK, 1), ("3o!", 4)]));
        stats.merge(&other);
        assert_eq!(
            (stats.soups_run, stats.soups_settled, stats.soups_unsettled),
            (3, 2, 1)
        );
        assert_eq!(stats.starting_cells_settled, 150);
        assert_eq!(stats.patterns[&key(BLOCK).to_rle()].occurrences, 3);
        assert_eq!(stats.patterns[&key(GLIDER).to_rle()].occurrences, 1);
        assert_eq!(stats.patterns[&key("3o!").to_rle()].occurrences, 4);
        assert_eq!(stats.patterns[&key("3o!").to_rle()].period, 2);
    }

    #[test]
    fn per_cell_zero_denominator() {
        assert_eq!(StatsFile::new(&rect_kind(0.5)).per_cell(5), 0.0);
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let stats = sample();
        stats.save(dir.path()).expect("saved");
        let path = StatsFile::path(dir.path(), &stats.soup);
        assert_eq!(
            path,
            dir.path().join("stats").join("rect-16x16-p0.5-none.json")
        );
        assert!(path.exists());
        let read = StatsFile::load_or_new(dir.path(), &stats.soup).expect("loaded");
        assert_eq!(read, stats);
    }

    #[test]
    fn accumulates_across_runs() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        sample().save(dir.path()).expect("saved");
        let mut second = StatsFile::load_or_new(dir.path(), &rect_kind(0.5)).expect("loaded");
        second.add(&settled(10, &[(BLOCK, 5)]));
        second.save(dir.path()).expect("saved");
        let read = StatsFile::load_or_new(dir.path(), &rect_kind(0.5)).expect("loaded");
        assert_eq!(
            (read.soups_run, read.soups_settled, read.soups_unsettled),
            (3, 2, 1)
        );
        assert_eq!(read.starting_cells_settled, 110);
        assert_eq!(read.patterns[&key(BLOCK).to_rle()].occurrences, 7);
    }

    /// Writes `text` where the statistics of `rect_kind(0.5)` are kept.
    fn write_file(dir: &Path, text: &str) -> PathBuf {
        let path = StatsFile::path(dir, &rect_kind(0.5));
        fs::create_dir_all(path.parent().expect("a folder")).expect("made");
        fs::write(&path, text).expect("written");
        path
    }

    /// Writes `text`, then expects `load_or_new` to fail and leave the file alone.
    fn refused(text: &str) -> StatsError {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = write_file(dir.path(), text);
        let error = StatsFile::load_or_new(dir.path(), &rect_kind(0.5)).expect_err("refused");
        assert_eq!(fs::read(&path).expect("read"), text.as_bytes());
        error
    }

    fn json(stats: &StatsFile) -> String {
        serde_json::to_string(stats).expect("serialises")
    }

    #[test]
    fn refuses_other_limits() {
        let mut stats = sample();
        stats.step_limit = 40_000;
        assert!(matches!(
            refused(&json(&stats)),
            StatsError::LimitMismatch {
                file_step: 40_000,
                file_period: 60
            }
        ));
        let mut stats = sample();
        stats.period_limit = 30;
        assert!(matches!(
            refused(&json(&stats)),
            StatsError::LimitMismatch {
                file_step: 50_000,
                file_period: 30
            }
        ));
    }

    #[test]
    fn refuses_other_kind() {
        let mut stats = sample();
        stats.soup = rect_kind(0.25);
        assert!(matches!(refused(&json(&stats)), StatsError::KindMismatch));
    }

    #[test]
    fn refuses_corrupt_file() {
        let mut newer = sample();
        newer.version = 2;
        for text in ["{", "", "[]", &json(&newer)] {
            assert!(matches!(refused(text), StatsError::Corrupt(_)), "{text:?}");
        }
    }

    #[test]
    fn no_tmp_file_left_after_save() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        sample().save(dir.path()).expect("saved");
        sample().save(dir.path()).expect("saved over");
        let names: Vec<_> = fs::read_dir(dir.path())
            .expect("listed")
            .map(|e| e.expect("an entry").file_name())
            .collect();
        assert_eq!(names, ["stats"]);
        let folder: Vec<_> = fs::read_dir(dir.path().join("stats"))
            .expect("listed")
            .map(|e| e.expect("an entry").file_name())
            .collect();
        assert_eq!(folder, ["rect-16x16-p0.5-none.json"]);
    }

    #[test]
    fn unsettled_roundtrip() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let spec = SoupSpec {
            kind: rect_kind(0.5),
            seed: 0x2a,
        };
        let cells = generate(&spec);
        let path = write_unsettled(dir.path(), &spec, &cells).expect("written");
        let name = "rect-16x16-p0.5-none-seed000000000000002a.rle";
        assert_eq!(path, dir.path().join("unsettled").join(name));
        let text = fs::read_to_string(&path).expect("read");
        let parsed = rle::parse(&text).expect("plain RLE to other tools");
        let corner = bbox(&cells).expect("not empty");
        assert_eq!(
            parsed.comments,
            [
                "life-observer soup".to_string(),
                format!("kind={}", serde_json::to_string(&spec.kind).expect("json")),
                "seed=0x000000000000002a".to_string(),
                format!("origin={},{}", corner.x0, corner.y0),
            ]
        );
        let loaded = read_soup(&text).expect("loads");
        assert_eq!(loaded.cells, cells);
        assert_eq!(loaded.spec, Some(spec));
    }

    #[test]
    fn unsettled_roundtrip_empty_soup() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let spec = SoupSpec {
            kind: rect_kind(0.0),
            seed: 1,
        };
        let path = write_unsettled(dir.path(), &spec, &[]).expect("written");
        let loaded = read_soup(&fs::read_to_string(path).expect("read")).expect("loads");
        assert!(loaded.cells.is_empty());
        assert_eq!(loaded.spec, Some(spec));
    }

    #[test]
    fn awkward_probabilities_survive_both_files() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let mut rng = SplitMix64::new(1);
        for _ in 0..200 {
            let kind = rect_kind(rng.next_f64());
            let spec = SoupSpec {
                kind: kind.clone(),
                seed: u64::MAX,
            };
            let path = write_unsettled(dir.path(), &spec, &[(0, 0)]).expect("written");
            let loaded = read_soup(&fs::read_to_string(path).expect("read")).expect("loads");
            assert_eq!(loaded.spec, Some(spec));
            StatsFile::new(&kind).save(dir.path()).expect("saved");
            StatsFile::load_or_new(dir.path(), &kind).expect("the same kind");
        }
    }

    #[test]
    fn read_plain_rle() {
        let loaded = read_soup("x = 3, y = 3, rule = B3/S23\nbo$2bo$3o!").expect("loads");
        assert!(loaded.spec.is_none());
        assert_eq!(loaded.cells.len(), 5);
        let centred = Rect {
            x0: -1,
            y0: -1,
            x1: 1,
            y1: 1,
        };
        assert_eq!(bbox(&loaded.cells), Some(centred));
    }

    #[test]
    fn read_soup_with_damaged_metadata() {
        // The cells still load; only what cannot be trusted is dropped.
        let kind = serde_json::to_string(&rect_kind(0.5)).expect("json");
        let bad_kind = kind.replace("0.5", "1.5");
        for comments in [
            format!("#C life-observer soup\n#C kind={bad_kind}\n#C seed=0x1\n"),
            "#C life-observer soup\n#C kind={\n#C seed=0x1\n".to_string(),
            format!("#C life-observer soup\n#C kind={kind}\n#C seed=zz\n"),
            format!("#C kind={kind}\n#C seed=0x1\n#C origin=5,5\n"),
        ] {
            let loaded = read_soup(&format!("{comments}3o!")).expect("loads");
            assert!(loaded.spec.is_none(), "{comments}");
            assert_eq!(loaded.cells, [(-1, 0), (0, 0), (1, 0)], "{comments}");
        }
        for origin in ["2147483647,0", "0,-2147483648", "1", "a,b"] {
            let text = format!("#C life-observer soup\n#C origin={origin}\n3o!");
            let loaded = read_soup(&text).expect("loads");
            assert_eq!(loaded.cells, [(-1, 0), (0, 0), (1, 0)], "{origin}");
        }
    }

    #[test]
    fn read_soup_refuses_what_is_not_rle() {
        assert!(matches!(read_soup("hello"), Err(RleError::Syntax(_))));
        assert!(matches!(
            read_soup("x = 1, y = 1, rule = B36/S23\no!"),
            Err(RleError::UnsupportedRule(_))
        ));
    }
}
