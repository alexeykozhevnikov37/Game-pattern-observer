//! Run-length encoded (RLE) pattern files.

use crate::Cell;
use crate::shape::{bbox, normalize};
use crate::soup::MAX_SIDE;

/// A parsed pattern file.
pub struct Rle {
    /// Live cells relative to the pattern's top-left corner (0,0), sorted.
    pub cells: Vec<Cell>,
    /// Text of the `#C ` lines, without the prefix.
    pub comments: Vec<String>,
}

/// Why a text could not be read as a pattern.
#[derive(Debug)]
pub enum RleError {
    Syntax(String),
    UnsupportedRule(String),
}

/// Reads a B3/S23 pattern. The header line is optional, except for a pattern
/// that is just `!`. The closing `!` is required, and anything after it is
/// ignored. Never panics, whatever the input.
pub fn parse(text: &str) -> Result<Rle, RleError> {
    let mut comments = Vec::new();
    let mut body = Body::default();
    let mut header_allowed = true;
    let mut has_header = false;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim_start();
        if line.starts_with('#') {
            if let Some(comment) = line.strip_prefix("#C ") {
                comments.push(comment.to_string());
            } else if line == "#C" {
                comments.push(String::new());
            } else if let Some(rule) = line.strip_prefix("#r")
                && (rule.is_empty() || rule.starts_with(char::is_whitespace))
            {
                // XLife's rule line, in survival/birth order.
                check_rule(rule.trim(), true)?;
            }
        } else if !line.is_empty() {
            if header_allowed && line.starts_with('x') {
                check_header(line)?;
                has_header = true;
            } else if body.read(line)? {
                // Without a header, a leading `!` is more likely another format
                // (a plaintext `.cells` comment) than an empty pattern. Every
                // `b`, `o` or `$` moves the position away from (0,0).
                if !has_header && (body.x, body.y) == (0, 0) {
                    return Err(syntax("'!' before any cells and no header line"));
                }
                let mut cells = body.cells;
                cells.sort_unstable();
                return Ok(Rle { cells, comments });
            }
            header_allowed = false;
        }
    }
    Err(syntax("the pattern does not end with '!'"))
}

/// The pattern as an RLE file: comment lines, header and wrapped body.
pub fn write(cells: &[Cell], comments: &[String]) -> String {
    let (cells, _) = normalize(cells);
    let (width, height) = bbox(&cells).map_or((0, 0), |b| (b.width(), b.height()));
    let mut out = String::new();
    for line in comments.iter().flat_map(|c| c.split('\n')) {
        out.push_str("#C ");
        out.push_str(line.trim_end_matches('\r'));
        out.push('\n');
    }
    out.push_str(&format!("x = {width}, y = {height}, rule = B3/S23\n"));
    let mut used = 0;
    for token in tokens(&cells) {
        if used + token.len() > LINE_LIMIT {
            out.push('\n');
            used = 0;
        }
        used += token.len();
        out.push_str(&token);
    }
    out.push('\n');
    out
}

/// The body of the pattern on one line, for example `bo$2bo$3o!`.
pub fn body(cells: &[Cell]) -> String {
    tokens(&normalize(cells).0).concat()
}

/// Longest body line written.
const LINE_LIMIT: usize = 70;

/// Most live cells a file may hold: a full soup of the largest template.
const MAX_CELLS: u64 = (MAX_SIDE as u64) * (MAX_SIDE as u64);

/// Live cells lie below this coordinate, leaving `i32` room for the pattern to evolve.
const MAX_COORD: u64 = 1 << 30;

fn syntax(message: impl Into<String>) -> RleError {
    RleError::Syntax(message.into())
}

/// Checks `x = W, y = H[, rule = R]`. The size is not used: the body decides.
fn check_header(line: &str) -> Result<(), RleError> {
    // The rule is everything after its `=`, since some rule names contain commas.
    let (size, rule) = match line.split_once("rule") {
        Some((size, rule)) => (size, Some(rule)),
        None => (line, None),
    };
    let is_field = |part: &str, name: &str| {
        part.split_once('=').is_some_and(|(key, value)| {
            let value = value.trim();
            key.trim() == name && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
        })
    };
    let size = size.trim();
    let size = size.strip_suffix(',').unwrap_or(size);
    if !size
        .split_once(',')
        .is_some_and(|(x, y)| is_field(x, "x") && is_field(y, "y"))
    {
        return Err(syntax(format!("bad header line: {line}")));
    }
    let Some(rule) = rule else {
        return Ok(());
    };
    let Some(rule) = rule.trim_start().strip_prefix('=') else {
        return Err(syntax(format!("bad header line: {line}")));
    };
    check_rule(rule.trim(), false)
}

/// Accepts B3/S23 as `B3/S23` or `Life`, and as `23/3` in an XLife `#r` line.
fn check_rule(rule: &str, survival_first: bool) -> Result<(), RleError> {
    if rule.eq_ignore_ascii_case("B3/S23")
        || rule.eq_ignore_ascii_case("Life")
        || (survival_first && rule == "23/3")
    {
        Ok(())
    } else {
        Err(RleError::UnsupportedRule(rule.to_string()))
    }
}

/// Decoder state for the body, which may be split over any number of lines.
#[derive(Default)]
struct Body {
    cells: Vec<Cell>,
    x: u64,
    y: u64,
    /// The run count read so far, if any.
    count: Option<u64>,
}

impl Body {
    /// Decodes one line; `true` once the closing `!` has been read.
    fn read(&mut self, line: &str) -> Result<bool, RleError> {
        for c in line.chars() {
            if let Some(digit) = c.to_digit(10) {
                let count = self.count.unwrap_or(0);
                self.count = Some(count.saturating_mul(10).saturating_add(digit.into()));
                continue;
            }
            if c.is_whitespace() {
                continue;
            }
            let run = match self.count.take() {
                Some(0) => return Err(syntax("a run count of 0")),
                Some(_) if c == '!' => return Err(syntax("a run count before '!'")),
                count => count.unwrap_or(1),
            };
            // Positions saturate: only a live cell out of range is an error.
            match c {
                'b' => self.x = self.x.saturating_add(run),
                'o' => self.live(run)?,
                '$' => {
                    self.x = 0;
                    self.y = self.y.saturating_add(run);
                }
                '!' => return Ok(true),
                _ => return Err(syntax(format!("unexpected character {c:?}"))),
            }
        }
        Ok(false)
    }

    /// Adds a run of live cells, refusing one that would not fit in memory or
    /// in the coordinate range.
    fn live(&mut self, run: u64) -> Result<(), RleError> {
        let end = self.x.saturating_add(run);
        let total = (self.cells.len() as u64).saturating_add(run);
        if total > MAX_CELLS || end > MAX_COORD || self.y >= MAX_COORD {
            return Err(syntax("the pattern is too large"));
        }
        let y = self.y as i32;
        self.cells
            .extend((self.x as i32..end as i32).map(|x| (x, y)));
        self.x = end;
        Ok(())
    }
}

/// The body of already normalised cells as `<count><tag>` pieces.
fn tokens(cells: &[Cell]) -> Vec<String> {
    fn push(out: &mut Vec<String>, run: i32, tag: char) {
        match run {
            0 => {}
            1 => out.push(tag.to_string()),
            _ => out.push(format!("{run}{tag}")),
        }
    }

    let mut rows: Vec<Cell> = cells.iter().map(|&(x, y)| (y, x)).collect();
    rows.sort_unstable();
    let mut out = Vec::new();
    // `x` is the column after the last run written, `live` the unwritten run
    // of live cells that ends there.
    let (mut x, mut y, mut live) = (0, 0, 0);
    for (row, column) in rows {
        if row != y || column != x {
            push(&mut out, live, 'o');
            live = 0;
            if row != y {
                push(&mut out, row - y, '$');
                (x, y) = (0, row);
            }
            push(&mut out, column - x, 'b');
        }
        live += 1;
        x = column + 1;
    }
    push(&mut out, live, 'o');
    out.push("!".to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::normalize;
    use proptest::collection::{btree_set, vec};
    use proptest::prelude::*;

    fn cells_of(text: &str) -> Vec<Cell> {
        parse(text).expect("should parse").cells
    }

    fn is_syntax_error(text: &str) -> bool {
        matches!(parse(text), Err(RleError::Syntax(_)))
    }

    #[test]
    fn parse_glider() {
        assert_eq!(
            cells_of("x = 3, y = 3, rule = B3/S23\nbo$2bo$3o!"),
            [(0, 2), (1, 0), (1, 2), (2, 1), (2, 2)]
        );
    }

    #[test]
    fn parse_without_header() {
        assert_eq!(cells_of("3o!"), [(0, 0), (1, 0), (2, 0)]);
    }

    #[test]
    fn parse_keeps_comments() {
        let rle = parse("#C seed=0x2a\n#N ignored\nx = 1, y = 1\no!").expect("should parse");
        assert_eq!(rle.comments, ["seed=0x2a"]);
        assert_eq!(rle.cells, [(0, 0)]);
    }

    #[test]
    fn parse_multiline_and_run_counts() {
        assert_eq!(
            cells_of("x = 5, y = 3\n2b3o2$\no!"),
            [(0, 2), (2, 0), (3, 0), (4, 0)]
        );
    }

    #[test]
    fn parse_accepts_crlf_bom_and_life_rule() {
        let rle = parse("\u{feff}#C a\r\nx=2,y=1,rule=life\r\n2o!\r\n").expect("should parse");
        assert_eq!(rle.comments, ["a"]);
        assert_eq!(rle.cells, [(0, 0), (1, 0)]);
        assert_eq!(cells_of("x = 1, y = 1, rule = b3/s23\no!"), [(0, 0)]);
    }

    #[test]
    fn parse_ignores_text_after_the_end() {
        assert_eq!(cells_of("o! anything at all\nmore"), [(0, 0)]);
    }

    #[test]
    fn rejects_other_rule() {
        for rule in ["B36/S23", "B3/S23:T100,100", "23/3"] {
            let text = format!("x = 1, y = 1, rule = {rule}\no!");
            match parse(&text) {
                Err(RleError::UnsupportedRule(r)) => assert_eq!(r, rule),
                _ => panic!("{rule} was not rejected as a rule"),
            }
        }
    }

    #[test]
    fn xlife_rule_line_is_checked() {
        for rule in ["23/3", "B3/S23", "life", " 23/3 "] {
            let text = format!("#r {rule}\nx = 1, y = 1\no!");
            assert_eq!(cells_of(&text), [(0, 0)], "{rule}");
        }
        for rule in ["23/36", "3/23", "B36/S23"] {
            let text = format!("#r {rule}\nx = 1, y = 1\no!");
            match parse(&text) {
                Err(RleError::UnsupportedRule(r)) => assert_eq!(r, rule),
                _ => panic!("{rule} was not rejected as a rule"),
            }
        }
    }

    #[test]
    fn rejects_garbage() {
        for text in [
            "hello world",
            "!Name: Glider\n!\n.O.\n..O\nOOO\n",
            "!",
            "",
            "#C only a comment",
            "bo$2bo$3o",
            "0o!",
            "3!",
            "x = 1\no!",
            "x = a, y = 1\no!",
            "x = 1, y = 1, colour = red\no!",
        ] {
            assert!(is_syntax_error(text), "{text:?} was accepted");
        }
    }

    #[test]
    fn accepts_empty_pattern() {
        assert!(cells_of("x = 0, y = 0, rule = B3/S23\n!").is_empty());
        assert!(cells_of(&write(&[], &[])).is_empty());
    }

    #[test]
    fn rejects_patterns_too_large_to_load() {
        for text in [
            "2000000000o!",
            "99999999999999999999999999o!",
            "2000000000bo!",
            "2000000000$o!",
            "99999999999999999999b99999999999999999999bo!",
            "8000$64000001o!",
        ] {
            assert!(is_syntax_error(text), "{text:?} was accepted");
        }
        // Dead space past the limit holds no cell, so it is harmless.
        assert_eq!(
            cells_of("o99999999999999999999b99999999999999999999$!"),
            [(0, 0)]
        );
    }

    #[test]
    fn body_is_one_compact_line() {
        assert_eq!(
            body(&[(6, 5), (7, 6), (5, 7), (6, 7), (7, 7)]),
            "bo$2bo$3o!"
        );
        assert_eq!(body(&[(0, 0), (0, 2)]), "o2$o!");
        assert_eq!(body(&[]), "!");
    }

    #[test]
    fn write_puts_comments_and_header_first() {
        let comments = ["seed=0x2a".to_string(), "two\nlines".to_string()];
        assert_eq!(
            write(&[(9, 9), (10, 9)], &comments),
            "#C seed=0x2a\n#C two\n#C lines\nx = 2, y = 1, rule = B3/S23\n2o!\n"
        );
        assert_eq!(write(&[], &[]), "x = 0, y = 0, rule = B3/S23\n!\n");
    }

    #[test]
    fn write_wraps_body_lines_at_70() {
        let cells: Vec<Cell> = (0..200).map(|i| (i * 2, 0)).collect();
        let text = write(&cells, &[]);
        assert!(text.lines().count() > 2);
        assert!(text.lines().all(|l| l.len() <= 70));
        assert_eq!(cells_of(&text), cells);
    }

    proptest! {
        #[test]
        fn roundtrip(cells in btree_set((0i32..90, 0i32..90), 1..300)) {
            let c: Vec<Cell> = cells.into_iter().collect();
            prop_assert_eq!(cells_of(&write(&c, &[])), normalize(&c).0);
        }

        #[test]
        fn parse_never_panics(text in any::<String>()) {
            let _ = parse(&text);
        }

        #[test]
        fn parse_never_panics_on_rle_like_text(
            parts in vec("[0-9]{1,25}|[bo$! \n#x=,]|rule|B3/S23|#C ", 0..40)
        ) {
            let _ = parse(&parts.concat());
        }
    }
}
