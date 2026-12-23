//! Positions in source text (ENG-02), in the contract's units.
//!
//! The contract (`Position`, `Range`, `SourceLocation`) uses zero-based lines and counts
//! `character` in UTF-16 code units, as VS Code and the Language Server Protocol do. Parsers
//! work in UTF-8 byte offsets, so [`LineIndex`] converts byte offsets into positions.
//!
//! Line breaks are `\n`, `\r\n` and a lone `\r`, as in the Language Server Protocol. The
//! Unicode separators U+2028 and U+2029 are not line breaks here, also as in LSP and VS Code,
//! even though JavaScript treats them as line terminators.

use std::fmt;

use crate::source::RepoPath;

/// A zero-based position: `line`, and `character` in UTF-16 code units within that line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

impl Position {
    pub const fn new(line: u32, character: u32) -> Self {
        Position { line, character }
    }
}

impl fmt::Display for Position {
    /// One-based `line:column`, the way editors and compilers print positions.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}",
            u64::from(self.line) + 1,
            u64::from(self.character) + 1
        )
    }
}

/// A half-open range `[start, end)`. Invariant: `start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Range {
    start: Position,
    end: Position,
}

/// A [`Range`] whose end comes before its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReversedRange {
    pub start: Position,
    pub end: Position,
}

impl fmt::Display for ReversedRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "range end {} is before its start {}",
            self.end, self.start
        )
    }
}

impl std::error::Error for ReversedRange {}

impl Range {
    pub fn new(start: Position, end: Position) -> Result<Self, ReversedRange> {
        if end < start {
            return Err(ReversedRange { start, end });
        }
        Ok(Range { start, end })
    }

    /// An empty range at `at`, for example where a parser expected a missing token.
    pub const fn empty(at: Position) -> Self {
        Range { start: at, end: at }
    }

    pub const fn start(&self) -> Position {
        self.start
    }

    pub const fn end(&self) -> Position {
        self.end
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }
}

/// A range in one repository file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceLocation {
    pub path: RepoPath,
    pub range: Range,
}

/// Bytes between two checkpoints of a [`LineIndex`].
const CHECKPOINT_BYTES: usize = 1024;

/// Converts UTF-8 byte offsets in one text into [`Position`]s.
///
/// Building the index scans the text once. Each lookup is a binary search for the line,
/// then a count of UTF-16 units from the nearest earlier checkpoint on that line. Checkpoints
/// are at most about 1 KiB apart, so a lookup costs the same on a minified file whose whole
/// content is one line as on hand-written code (ENG-03 looks up four positions per symbol).
#[derive(Debug, Clone)]
pub struct LineIndex<'a> {
    text: &'a str,
    /// Byte offset where each line starts. Always starts with 0.
    line_starts: Vec<usize>,
    /// `(byte offset, UTF-16 units from the start of its line)`, in increasing offset order.
    /// Every offset is a character boundary and never the `\n` of a `\r\n`.
    checkpoints: Vec<(usize, usize)>,
}

impl<'a> LineIndex<'a> {
    pub fn new(text: &'a str) -> Self {
        Self::try_new(text, || Ok::<_, std::convert::Infallible>(())).unwrap()
    }

    /// Let a caller stop indexing long inputs without exposing a partial index.
    pub fn try_new<E>(text: &'a str, mut check: impl FnMut() -> Result<(), E>) -> Result<Self, E> {
        let bytes = text.as_bytes();
        let mut line_starts = vec![0];
        let mut checkpoints = Vec::new();
        let mut next_checkpoint = CHECKPOINT_BYTES;
        let mut units = 0;
        let mut i = 0;
        let mut poll_at = 0;
        while i < bytes.len() {
            if i >= poll_at {
                check()?;
                poll_at = i + 16 * 1024;
            }
            let byte = bytes[i];
            if i >= next_checkpoint && !is_continuation(byte) {
                checkpoints.push((i, units));
                next_checkpoint = i + CHECKPOINT_BYTES;
            }
            match byte {
                b'\n' => {
                    line_starts.push(i + 1);
                    units = 0;
                }
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    line_starts.push(i + 2);
                    units = 0;
                    i += 1;
                }
                b'\r' => {
                    line_starts.push(i + 1);
                    units = 0;
                }
                _ => units += utf16_units_started_by(byte),
            }
            i += 1;
        }
        Ok(LineIndex {
            text,
            line_starts,
            checkpoints,
        })
    }

    /// Number of lines. An empty text, and a text ending in a line break, end with an empty line.
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// The position of byte `offset`.
    ///
    /// An offset past the end gives the end of the text. An offset inside a multi-byte
    /// character, or between the `\r` and `\n` of a `\r\n`, moves back to the nearest valid
    /// place, so every result names a real place in the text.
    pub fn position(&self, offset: usize) -> Position {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.line_starts.partition_point(|&start| start <= offset) - 1;
        let line_start = self.line_starts[line];
        let nearest = self
            .checkpoints
            .partition_point(|&(at, _)| at <= offset)
            .checked_sub(1)
            .map(|k| self.checkpoints[k]);
        let (from, units_before) = match nearest {
            Some((at, units)) if at >= line_start => (at, units),
            _ => (line_start, 0),
        };
        let mut rest = &self.text[from..offset];
        // The `\n` of a `\r\n` belongs to the previous line's break: stop before the `\r`.
        if let Some(stripped) = rest.strip_suffix('\r') {
            rest = stripped;
        }
        let character = units_before + rest.chars().map(char::len_utf16).sum::<usize>();
        Position::new(saturate(line), saturate(character))
    }

    /// The range covering bytes `start..end`. The ends are swapped if `end < start`.
    pub fn range(&self, start: usize, end: usize) -> Range {
        let (a, b) = (self.position(start.min(end)), self.position(start.max(end)));
        Range::new(a, b).unwrap_or(Range::empty(a))
    }
}

fn saturate(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A UTF-8 continuation byte (`10xxxxxx`), which never starts a character.
fn is_continuation(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

/// UTF-16 units of the character that `byte` starts: 2 for a four-byte sequence (outside the
/// Basic Multilingual Plane), 0 for a continuation byte, otherwise 1.
fn utf16_units_started_by(byte: u8) -> usize {
    if is_continuation(byte) {
        0
    } else if byte >= 0xF0 {
        2
    } else {
        1
    }
}

/// Locale-independent full Unicode case folding for symbol substring search.
/// Uses Rust's scalar lowercase mappings, with Unicode 15.1.0 full-fold overrides
/// (including expansions and Cherokee's uppercase folding). No normalization is applied.
pub fn case_fold(text: &str) -> String {
    let mut folded = String::new();
    for c in text.chars() {
        match c {
            '\u{b5}' => folded.push('\u{3bc}'),
            '\u{df}' => folded.push_str("\u{73}\u{73}"),
            '\u{149}' => folded.push_str("\u{2bc}\u{6e}"),
            '\u{17f}' => folded.push('\u{73}'),
            '\u{1f0}' => folded.push_str("\u{6a}\u{30c}"),
            '\u{345}' => folded.push('\u{3b9}'),
            '\u{390}' => folded.push_str("\u{3b9}\u{308}\u{301}"),
            '\u{3b0}' => folded.push_str("\u{3c5}\u{308}\u{301}"),
            '\u{3c2}' => folded.push('\u{3c3}'),
            '\u{3d0}' => folded.push('\u{3b2}'),
            '\u{3d1}' => folded.push('\u{3b8}'),
            '\u{3d5}' => folded.push('\u{3c6}'),
            '\u{3d6}' => folded.push('\u{3c0}'),
            '\u{3f0}' => folded.push('\u{3ba}'),
            '\u{3f1}' => folded.push('\u{3c1}'),
            '\u{3f5}' => folded.push('\u{3b5}'),
            '\u{587}' => folded.push_str("\u{565}\u{582}"),
            '\u{13a0}' => folded.push('\u{13a0}'),
            '\u{13a1}' => folded.push('\u{13a1}'),
            '\u{13a2}' => folded.push('\u{13a2}'),
            '\u{13a3}' => folded.push('\u{13a3}'),
            '\u{13a4}' => folded.push('\u{13a4}'),
            '\u{13a5}' => folded.push('\u{13a5}'),
            '\u{13a6}' => folded.push('\u{13a6}'),
            '\u{13a7}' => folded.push('\u{13a7}'),
            '\u{13a8}' => folded.push('\u{13a8}'),
            '\u{13a9}' => folded.push('\u{13a9}'),
            '\u{13aa}' => folded.push('\u{13aa}'),
            '\u{13ab}' => folded.push('\u{13ab}'),
            '\u{13ac}' => folded.push('\u{13ac}'),
            '\u{13ad}' => folded.push('\u{13ad}'),
            '\u{13ae}' => folded.push('\u{13ae}'),
            '\u{13af}' => folded.push('\u{13af}'),
            '\u{13b0}' => folded.push('\u{13b0}'),
            '\u{13b1}' => folded.push('\u{13b1}'),
            '\u{13b2}' => folded.push('\u{13b2}'),
            '\u{13b3}' => folded.push('\u{13b3}'),
            '\u{13b4}' => folded.push('\u{13b4}'),
            '\u{13b5}' => folded.push('\u{13b5}'),
            '\u{13b6}' => folded.push('\u{13b6}'),
            '\u{13b7}' => folded.push('\u{13b7}'),
            '\u{13b8}' => folded.push('\u{13b8}'),
            '\u{13b9}' => folded.push('\u{13b9}'),
            '\u{13ba}' => folded.push('\u{13ba}'),
            '\u{13bb}' => folded.push('\u{13bb}'),
            '\u{13bc}' => folded.push('\u{13bc}'),
            '\u{13bd}' => folded.push('\u{13bd}'),
            '\u{13be}' => folded.push('\u{13be}'),
            '\u{13bf}' => folded.push('\u{13bf}'),
            '\u{13c0}' => folded.push('\u{13c0}'),
            '\u{13c1}' => folded.push('\u{13c1}'),
            '\u{13c2}' => folded.push('\u{13c2}'),
            '\u{13c3}' => folded.push('\u{13c3}'),
            '\u{13c4}' => folded.push('\u{13c4}'),
            '\u{13c5}' => folded.push('\u{13c5}'),
            '\u{13c6}' => folded.push('\u{13c6}'),
            '\u{13c7}' => folded.push('\u{13c7}'),
            '\u{13c8}' => folded.push('\u{13c8}'),
            '\u{13c9}' => folded.push('\u{13c9}'),
            '\u{13ca}' => folded.push('\u{13ca}'),
            '\u{13cb}' => folded.push('\u{13cb}'),
            '\u{13cc}' => folded.push('\u{13cc}'),
            '\u{13cd}' => folded.push('\u{13cd}'),
            '\u{13ce}' => folded.push('\u{13ce}'),
            '\u{13cf}' => folded.push('\u{13cf}'),
            '\u{13d0}' => folded.push('\u{13d0}'),
            '\u{13d1}' => folded.push('\u{13d1}'),
            '\u{13d2}' => folded.push('\u{13d2}'),
            '\u{13d3}' => folded.push('\u{13d3}'),
            '\u{13d4}' => folded.push('\u{13d4}'),
            '\u{13d5}' => folded.push('\u{13d5}'),
            '\u{13d6}' => folded.push('\u{13d6}'),
            '\u{13d7}' => folded.push('\u{13d7}'),
            '\u{13d8}' => folded.push('\u{13d8}'),
            '\u{13d9}' => folded.push('\u{13d9}'),
            '\u{13da}' => folded.push('\u{13da}'),
            '\u{13db}' => folded.push('\u{13db}'),
            '\u{13dc}' => folded.push('\u{13dc}'),
            '\u{13dd}' => folded.push('\u{13dd}'),
            '\u{13de}' => folded.push('\u{13de}'),
            '\u{13df}' => folded.push('\u{13df}'),
            '\u{13e0}' => folded.push('\u{13e0}'),
            '\u{13e1}' => folded.push('\u{13e1}'),
            '\u{13e2}' => folded.push('\u{13e2}'),
            '\u{13e3}' => folded.push('\u{13e3}'),
            '\u{13e4}' => folded.push('\u{13e4}'),
            '\u{13e5}' => folded.push('\u{13e5}'),
            '\u{13e6}' => folded.push('\u{13e6}'),
            '\u{13e7}' => folded.push('\u{13e7}'),
            '\u{13e8}' => folded.push('\u{13e8}'),
            '\u{13e9}' => folded.push('\u{13e9}'),
            '\u{13ea}' => folded.push('\u{13ea}'),
            '\u{13eb}' => folded.push('\u{13eb}'),
            '\u{13ec}' => folded.push('\u{13ec}'),
            '\u{13ed}' => folded.push('\u{13ed}'),
            '\u{13ee}' => folded.push('\u{13ee}'),
            '\u{13ef}' => folded.push('\u{13ef}'),
            '\u{13f0}' => folded.push('\u{13f0}'),
            '\u{13f1}' => folded.push('\u{13f1}'),
            '\u{13f2}' => folded.push('\u{13f2}'),
            '\u{13f3}' => folded.push('\u{13f3}'),
            '\u{13f4}' => folded.push('\u{13f4}'),
            '\u{13f5}' => folded.push('\u{13f5}'),
            '\u{13f8}' => folded.push('\u{13f0}'),
            '\u{13f9}' => folded.push('\u{13f1}'),
            '\u{13fa}' => folded.push('\u{13f2}'),
            '\u{13fb}' => folded.push('\u{13f3}'),
            '\u{13fc}' => folded.push('\u{13f4}'),
            '\u{13fd}' => folded.push('\u{13f5}'),
            '\u{1c80}' => folded.push('\u{432}'),
            '\u{1c81}' => folded.push('\u{434}'),
            '\u{1c82}' => folded.push('\u{43e}'),
            '\u{1c83}' => folded.push('\u{441}'),
            '\u{1c84}' => folded.push('\u{442}'),
            '\u{1c85}' => folded.push('\u{442}'),
            '\u{1c86}' => folded.push('\u{44a}'),
            '\u{1c87}' => folded.push('\u{463}'),
            '\u{1c88}' => folded.push('\u{a64b}'),
            '\u{1e96}' => folded.push_str("\u{68}\u{331}"),
            '\u{1e97}' => folded.push_str("\u{74}\u{308}"),
            '\u{1e98}' => folded.push_str("\u{77}\u{30a}"),
            '\u{1e99}' => folded.push_str("\u{79}\u{30a}"),
            '\u{1e9a}' => folded.push_str("\u{61}\u{2be}"),
            '\u{1e9b}' => folded.push('\u{1e61}'),
            '\u{1e9e}' => folded.push_str("\u{73}\u{73}"),
            '\u{1f50}' => folded.push_str("\u{3c5}\u{313}"),
            '\u{1f52}' => folded.push_str("\u{3c5}\u{313}\u{300}"),
            '\u{1f54}' => folded.push_str("\u{3c5}\u{313}\u{301}"),
            '\u{1f56}' => folded.push_str("\u{3c5}\u{313}\u{342}"),
            '\u{1f80}' => folded.push_str("\u{1f00}\u{3b9}"),
            '\u{1f81}' => folded.push_str("\u{1f01}\u{3b9}"),
            '\u{1f82}' => folded.push_str("\u{1f02}\u{3b9}"),
            '\u{1f83}' => folded.push_str("\u{1f03}\u{3b9}"),
            '\u{1f84}' => folded.push_str("\u{1f04}\u{3b9}"),
            '\u{1f85}' => folded.push_str("\u{1f05}\u{3b9}"),
            '\u{1f86}' => folded.push_str("\u{1f06}\u{3b9}"),
            '\u{1f87}' => folded.push_str("\u{1f07}\u{3b9}"),
            '\u{1f88}' => folded.push_str("\u{1f00}\u{3b9}"),
            '\u{1f89}' => folded.push_str("\u{1f01}\u{3b9}"),
            '\u{1f8a}' => folded.push_str("\u{1f02}\u{3b9}"),
            '\u{1f8b}' => folded.push_str("\u{1f03}\u{3b9}"),
            '\u{1f8c}' => folded.push_str("\u{1f04}\u{3b9}"),
            '\u{1f8d}' => folded.push_str("\u{1f05}\u{3b9}"),
            '\u{1f8e}' => folded.push_str("\u{1f06}\u{3b9}"),
            '\u{1f8f}' => folded.push_str("\u{1f07}\u{3b9}"),
            '\u{1f90}' => folded.push_str("\u{1f20}\u{3b9}"),
            '\u{1f91}' => folded.push_str("\u{1f21}\u{3b9}"),
            '\u{1f92}' => folded.push_str("\u{1f22}\u{3b9}"),
            '\u{1f93}' => folded.push_str("\u{1f23}\u{3b9}"),
            '\u{1f94}' => folded.push_str("\u{1f24}\u{3b9}"),
            '\u{1f95}' => folded.push_str("\u{1f25}\u{3b9}"),
            '\u{1f96}' => folded.push_str("\u{1f26}\u{3b9}"),
            '\u{1f97}' => folded.push_str("\u{1f27}\u{3b9}"),
            '\u{1f98}' => folded.push_str("\u{1f20}\u{3b9}"),
            '\u{1f99}' => folded.push_str("\u{1f21}\u{3b9}"),
            '\u{1f9a}' => folded.push_str("\u{1f22}\u{3b9}"),
            '\u{1f9b}' => folded.push_str("\u{1f23}\u{3b9}"),
            '\u{1f9c}' => folded.push_str("\u{1f24}\u{3b9}"),
            '\u{1f9d}' => folded.push_str("\u{1f25}\u{3b9}"),
            '\u{1f9e}' => folded.push_str("\u{1f26}\u{3b9}"),
            '\u{1f9f}' => folded.push_str("\u{1f27}\u{3b9}"),
            '\u{1fa0}' => folded.push_str("\u{1f60}\u{3b9}"),
            '\u{1fa1}' => folded.push_str("\u{1f61}\u{3b9}"),
            '\u{1fa2}' => folded.push_str("\u{1f62}\u{3b9}"),
            '\u{1fa3}' => folded.push_str("\u{1f63}\u{3b9}"),
            '\u{1fa4}' => folded.push_str("\u{1f64}\u{3b9}"),
            '\u{1fa5}' => folded.push_str("\u{1f65}\u{3b9}"),
            '\u{1fa6}' => folded.push_str("\u{1f66}\u{3b9}"),
            '\u{1fa7}' => folded.push_str("\u{1f67}\u{3b9}"),
            '\u{1fa8}' => folded.push_str("\u{1f60}\u{3b9}"),
            '\u{1fa9}' => folded.push_str("\u{1f61}\u{3b9}"),
            '\u{1faa}' => folded.push_str("\u{1f62}\u{3b9}"),
            '\u{1fab}' => folded.push_str("\u{1f63}\u{3b9}"),
            '\u{1fac}' => folded.push_str("\u{1f64}\u{3b9}"),
            '\u{1fad}' => folded.push_str("\u{1f65}\u{3b9}"),
            '\u{1fae}' => folded.push_str("\u{1f66}\u{3b9}"),
            '\u{1faf}' => folded.push_str("\u{1f67}\u{3b9}"),
            '\u{1fb2}' => folded.push_str("\u{1f70}\u{3b9}"),
            '\u{1fb3}' => folded.push_str("\u{3b1}\u{3b9}"),
            '\u{1fb4}' => folded.push_str("\u{3ac}\u{3b9}"),
            '\u{1fb6}' => folded.push_str("\u{3b1}\u{342}"),
            '\u{1fb7}' => folded.push_str("\u{3b1}\u{342}\u{3b9}"),
            '\u{1fbc}' => folded.push_str("\u{3b1}\u{3b9}"),
            '\u{1fbe}' => folded.push('\u{3b9}'),
            '\u{1fc2}' => folded.push_str("\u{1f74}\u{3b9}"),
            '\u{1fc3}' => folded.push_str("\u{3b7}\u{3b9}"),
            '\u{1fc4}' => folded.push_str("\u{3ae}\u{3b9}"),
            '\u{1fc6}' => folded.push_str("\u{3b7}\u{342}"),
            '\u{1fc7}' => folded.push_str("\u{3b7}\u{342}\u{3b9}"),
            '\u{1fcc}' => folded.push_str("\u{3b7}\u{3b9}"),
            '\u{1fd2}' => folded.push_str("\u{3b9}\u{308}\u{300}"),
            '\u{1fd3}' => folded.push_str("\u{3b9}\u{308}\u{301}"),
            '\u{1fd6}' => folded.push_str("\u{3b9}\u{342}"),
            '\u{1fd7}' => folded.push_str("\u{3b9}\u{308}\u{342}"),
            '\u{1fe2}' => folded.push_str("\u{3c5}\u{308}\u{300}"),
            '\u{1fe3}' => folded.push_str("\u{3c5}\u{308}\u{301}"),
            '\u{1fe4}' => folded.push_str("\u{3c1}\u{313}"),
            '\u{1fe6}' => folded.push_str("\u{3c5}\u{342}"),
            '\u{1fe7}' => folded.push_str("\u{3c5}\u{308}\u{342}"),
            '\u{1ff2}' => folded.push_str("\u{1f7c}\u{3b9}"),
            '\u{1ff3}' => folded.push_str("\u{3c9}\u{3b9}"),
            '\u{1ff4}' => folded.push_str("\u{3ce}\u{3b9}"),
            '\u{1ff6}' => folded.push_str("\u{3c9}\u{342}"),
            '\u{1ff7}' => folded.push_str("\u{3c9}\u{342}\u{3b9}"),
            '\u{1ffc}' => folded.push_str("\u{3c9}\u{3b9}"),
            '\u{ab70}' => folded.push('\u{13a0}'),
            '\u{ab71}' => folded.push('\u{13a1}'),
            '\u{ab72}' => folded.push('\u{13a2}'),
            '\u{ab73}' => folded.push('\u{13a3}'),
            '\u{ab74}' => folded.push('\u{13a4}'),
            '\u{ab75}' => folded.push('\u{13a5}'),
            '\u{ab76}' => folded.push('\u{13a6}'),
            '\u{ab77}' => folded.push('\u{13a7}'),
            '\u{ab78}' => folded.push('\u{13a8}'),
            '\u{ab79}' => folded.push('\u{13a9}'),
            '\u{ab7a}' => folded.push('\u{13aa}'),
            '\u{ab7b}' => folded.push('\u{13ab}'),
            '\u{ab7c}' => folded.push('\u{13ac}'),
            '\u{ab7d}' => folded.push('\u{13ad}'),
            '\u{ab7e}' => folded.push('\u{13ae}'),
            '\u{ab7f}' => folded.push('\u{13af}'),
            '\u{ab80}' => folded.push('\u{13b0}'),
            '\u{ab81}' => folded.push('\u{13b1}'),
            '\u{ab82}' => folded.push('\u{13b2}'),
            '\u{ab83}' => folded.push('\u{13b3}'),
            '\u{ab84}' => folded.push('\u{13b4}'),
            '\u{ab85}' => folded.push('\u{13b5}'),
            '\u{ab86}' => folded.push('\u{13b6}'),
            '\u{ab87}' => folded.push('\u{13b7}'),
            '\u{ab88}' => folded.push('\u{13b8}'),
            '\u{ab89}' => folded.push('\u{13b9}'),
            '\u{ab8a}' => folded.push('\u{13ba}'),
            '\u{ab8b}' => folded.push('\u{13bb}'),
            '\u{ab8c}' => folded.push('\u{13bc}'),
            '\u{ab8d}' => folded.push('\u{13bd}'),
            '\u{ab8e}' => folded.push('\u{13be}'),
            '\u{ab8f}' => folded.push('\u{13bf}'),
            '\u{ab90}' => folded.push('\u{13c0}'),
            '\u{ab91}' => folded.push('\u{13c1}'),
            '\u{ab92}' => folded.push('\u{13c2}'),
            '\u{ab93}' => folded.push('\u{13c3}'),
            '\u{ab94}' => folded.push('\u{13c4}'),
            '\u{ab95}' => folded.push('\u{13c5}'),
            '\u{ab96}' => folded.push('\u{13c6}'),
            '\u{ab97}' => folded.push('\u{13c7}'),
            '\u{ab98}' => folded.push('\u{13c8}'),
            '\u{ab99}' => folded.push('\u{13c9}'),
            '\u{ab9a}' => folded.push('\u{13ca}'),
            '\u{ab9b}' => folded.push('\u{13cb}'),
            '\u{ab9c}' => folded.push('\u{13cc}'),
            '\u{ab9d}' => folded.push('\u{13cd}'),
            '\u{ab9e}' => folded.push('\u{13ce}'),
            '\u{ab9f}' => folded.push('\u{13cf}'),
            '\u{aba0}' => folded.push('\u{13d0}'),
            '\u{aba1}' => folded.push('\u{13d1}'),
            '\u{aba2}' => folded.push('\u{13d2}'),
            '\u{aba3}' => folded.push('\u{13d3}'),
            '\u{aba4}' => folded.push('\u{13d4}'),
            '\u{aba5}' => folded.push('\u{13d5}'),
            '\u{aba6}' => folded.push('\u{13d6}'),
            '\u{aba7}' => folded.push('\u{13d7}'),
            '\u{aba8}' => folded.push('\u{13d8}'),
            '\u{aba9}' => folded.push('\u{13d9}'),
            '\u{abaa}' => folded.push('\u{13da}'),
            '\u{abab}' => folded.push('\u{13db}'),
            '\u{abac}' => folded.push('\u{13dc}'),
            '\u{abad}' => folded.push('\u{13dd}'),
            '\u{abae}' => folded.push('\u{13de}'),
            '\u{abaf}' => folded.push('\u{13df}'),
            '\u{abb0}' => folded.push('\u{13e0}'),
            '\u{abb1}' => folded.push('\u{13e1}'),
            '\u{abb2}' => folded.push('\u{13e2}'),
            '\u{abb3}' => folded.push('\u{13e3}'),
            '\u{abb4}' => folded.push('\u{13e4}'),
            '\u{abb5}' => folded.push('\u{13e5}'),
            '\u{abb6}' => folded.push('\u{13e6}'),
            '\u{abb7}' => folded.push('\u{13e7}'),
            '\u{abb8}' => folded.push('\u{13e8}'),
            '\u{abb9}' => folded.push('\u{13e9}'),
            '\u{abba}' => folded.push('\u{13ea}'),
            '\u{abbb}' => folded.push('\u{13eb}'),
            '\u{abbc}' => folded.push('\u{13ec}'),
            '\u{abbd}' => folded.push('\u{13ed}'),
            '\u{abbe}' => folded.push('\u{13ee}'),
            '\u{abbf}' => folded.push('\u{13ef}'),
            '\u{fb00}' => folded.push_str("\u{66}\u{66}"),
            '\u{fb01}' => folded.push_str("\u{66}\u{69}"),
            '\u{fb02}' => folded.push_str("\u{66}\u{6c}"),
            '\u{fb03}' => folded.push_str("\u{66}\u{66}\u{69}"),
            '\u{fb04}' => folded.push_str("\u{66}\u{66}\u{6c}"),
            '\u{fb05}' => folded.push_str("\u{73}\u{74}"),
            '\u{fb06}' => folded.push_str("\u{73}\u{74}"),
            '\u{fb13}' => folded.push_str("\u{574}\u{576}"),
            '\u{fb14}' => folded.push_str("\u{574}\u{565}"),
            '\u{fb15}' => folded.push_str("\u{574}\u{56b}"),
            '\u{fb16}' => folded.push_str("\u{57e}\u{576}"),
            '\u{fb17}' => folded.push_str("\u{574}\u{56d}"),
            _ => folded.extend(c.to_lowercase()),
        }
    }
    folded
}

#[cfg(test)]
mod case_fold_tests {
    use super::case_fold;
    #[test]
    fn full_folding_is_locale_independent_and_preserves_distinct_letters() {
        for (input, expected) in [
            ("Σςσ", "σσσ"),
            ("Straße", "strasse"),
            ("ﬃ", "ffi"),
            ("µΜμ", "μμμ"),
            ("ſS", "ss"),
            ("Ꭰꭰ", "ᎠᎠ"),
            ("İ", "i̇"),
            ("ıI", "ıi"),
            ("ΟΣ", "οσ"),
            ("loadUserById", "loaduserbyid"),
        ] {
            assert_eq!(case_fold(input), expected, "{input}");
            assert_eq!(case_fold(expected), expected, "folding must be idempotent");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(line: u32, character: u32) -> Position {
        Position::new(line, character)
    }

    #[test]
    fn counts_lines_for_every_line_break_style() {
        let index = LineIndex::new("a\nb\r\nc\rd");
        assert_eq!(index.line_count(), 4);
        assert_eq!(index.position(0), pos(0, 0));
        assert_eq!(index.position(2), pos(1, 0)); // b
        assert_eq!(index.position(5), pos(2, 0)); // c
        assert_eq!(index.position(7), pos(3, 0)); // d
        assert_eq!(index.position(8), pos(3, 1)); // end of text
        assert_eq!(LineIndex::new("").line_count(), 1);
        assert_eq!(LineIndex::new("x\n").line_count(), 2);
    }

    #[test]
    fn crlf_offsets_stay_on_their_line() {
        let index = LineIndex::new("ab\r\ncd");
        assert_eq!(index.position(2), pos(0, 2)); // the \r
        assert_eq!(index.position(3), pos(0, 2)); // the \n of \r\n
        assert_eq!(index.position(4), pos(1, 0));
    }

    #[test]
    fn characters_are_utf16_code_units() {
        // é is 2 bytes and 1 unit; 世 is 3 bytes and 1 unit; 😀 is 4 bytes and 2 units.
        let text = "é世😀x";
        let index = LineIndex::new(text);
        assert_eq!(index.position(text.find('x').unwrap()), pos(0, 4));
        assert_eq!(index.position(3), pos(0, 1)); // inside 世: back to its start
        assert_eq!(index.position(100), pos(0, 5));
    }

    #[test]
    fn unicode_separators_are_not_line_breaks() {
        let text = "a\u{2028}b";
        assert_eq!(LineIndex::new(text).position(text.len()), pos(0, 3));
    }

    /// The definition, without checkpoints: count UTF-16 units from the start of the line.
    fn naive_position(text: &str, offset: usize) -> Position {
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let before = &text[..offset];
        let (mut line, mut line_start, mut i) = (0, 0, 0);
        let bytes = before.as_bytes();
        while i < bytes.len() {
            if bytes[i] == b'\n' || bytes[i] == b'\r' {
                if bytes[i] == b'\r' && text.as_bytes().get(i + 1) == Some(&b'\n') {
                    if i + 1 == bytes.len() {
                        break; // `offset` is the `\n` of this `\r\n`: still on this line
                    }
                    i += 1;
                }
                line += 1;
                line_start = i + 1;
            }
            i += 1;
        }
        let rest = before[line_start..].trim_end_matches('\r');
        let character = rest.chars().map(char::len_utf16).sum::<usize>();
        Position::new(line, character as u32)
    }

    #[test]
    fn checkpoints_give_the_same_positions_as_counting_from_the_line_start() {
        // Long lines with every character width and every line break, so checkpoints land
        // next to multi-byte characters, `\r\n` pairs and line starts.
        let pieces = ["a", "é", "世", "😀", "\n", "\r\n", "\r", "bc", "\u{2028}"];
        let mut seed: u32 = 7;
        let mut text = String::new();
        while text.len() < 12_000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let piece = pieces[(seed >> 16) as usize % pieces.len()];
            // Mostly characters, so lines grow far past one checkpoint interval.
            if piece.contains(['\n', '\r']) && !(seed >> 8).is_multiple_of(64) {
                text.push('x');
            } else {
                text.push_str(piece);
            }
        }
        let index = LineIndex::new(&text);
        assert!(
            index.checkpoints.len() > 8,
            "the test must cross checkpoints"
        );
        for offset in 0..=text.len() + 1 {
            assert_eq!(
                index.position(offset),
                naive_position(&text, offset),
                "offset {offset}"
            );
        }
    }

    #[test]
    fn a_minified_line_costs_little_per_lookup() {
        let text = "const a=1;".repeat(200_000); // 2 MB on one line
        let index = LineIndex::new(&text);
        let started = std::time::Instant::now();
        for offset in (0..text.len()).step_by(100) {
            assert_eq!(index.position(offset).character as usize, offset);
        }
        // 20,000 lookups; counting from the line start would scan 20 GB.
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn ranges_are_ordered_and_display_one_based() {
        let index = LineIndex::new("one\ntwo");
        let range = index.range(6, 4);
        assert_eq!((range.start(), range.end()), (pos(1, 0), pos(1, 2)));
        assert!(Range::new(pos(1, 0), pos(0, 5)).is_err());
        assert!(Range::empty(pos(2, 3)).is_empty());
        assert_eq!(pos(0, 0).to_string(), "1:1");
    }
}
