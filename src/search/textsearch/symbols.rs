//! Symbol-definition search over the trigram index.
//!
//! Split from `engine` (the 2000-line gate): symbols come straight from the
//! index's symbol table — no PDG, no parsing — while the byte-to-line
//! conversion reads the live file under the same containment rules the
//! scanner enforces for index-seeded paths.

use super::engine::{Compiled, MAX_SCAN_FILE_BYTES, RootSpec, identity_changed, path_stays_inside};

/// A symbol whose *name* matched.
#[derive(Debug, Clone)]
pub struct SymbolHit {
    /// Root index in the `roots` slice.
    pub root: usize,
    /// Root-relative file.
    pub rel: String,
    /// Symbol name.
    pub name: String,
    /// Kind (`function`, `class`, ...).
    pub kind: &'static str,
    /// First line (1-based); `0` when the file could not be read.
    pub line: u32,
    /// Last line (1-based).
    pub end_line: u32,
    /// The file changed after indexing, so the line numbers may be off.
    pub stale: bool,
    /// 0 exact name, 1 prefix, 2 other.
    pub rank: u8,
}

// Only returned hits need owned names and paths. Keep the mapped names
// borrowed over verification and sorting, including large paginated matches.
struct Candidate<'a> {
    root: usize,
    rel: &'a str,
    name: std::borrow::Cow<'a, str>,
    kind: &'static str,
    line: u32,
    end_line: u32,
    rank: u8,
    ordinal: usize,
}

impl<'a> Candidate<'a> {
    fn key(&self) -> (u8, usize, &'a str, u32, usize) {
        (self.rank, self.root, self.rel, self.line, self.ordinal)
    }
}

impl From<Candidate<'_>> for SymbolHit {
    fn from(hit: Candidate<'_>) -> Self {
        Self {
            root: hit.root,
            rel: hit.rel.to_owned(),
            name: hit.name.into_owned(),
            kind: hit.kind,
            line: hit.line,
            end_line: hit.end_line,
            rank: hit.rank,
            stale: false,
        }
    }
}

/// Find symbol definitions by name across indexed roots. Symbols come from the
/// index, so this needs no PDG and no parsing; exact matches sort first.
/// Returns `(window, total)`.
pub fn search_symbols(
    roots: &[RootSpec],
    compiled: &Compiled,
    pattern_lower: &str,
    kinds: &[String],
    offset: usize,
    limit: Option<usize>,
) -> (Vec<SymbolHit>, usize) {
    let mut hits = Vec::new();
    for (root_id, spec) in roots.iter().enumerate() {
        let Some(index) = &spec.index else { continue };
        for id in index.file_ids() {
            let Some(meta) = index.file(id) else { continue };
            if !spec.filter.allows(meta.path) {
                continue;
            }
            for (name, kind, start, end) in index.symbols_in(meta) {
                if !kinds.is_empty() && !kinds.iter().any(|k| k.eq_ignore_ascii_case(kind)) {
                    continue;
                }
                if !compiled.is_match(name.as_bytes()) {
                    continue;
                }
                let rank = rank_name(&name, pattern_lower);
                hits.push(Candidate {
                    root: root_id,
                    rel: meta.path,
                    name,
                    kind,
                    line: start,
                    end_line: end,
                    rank,
                    ordinal: hits.len(),
                });
            }
        }
    }
    let total = hits.len();
    let mut window = select_window(hits, offset, limit);
    if !window.is_empty() {
        convert_window_lines(roots, &mut window);
    }
    (window, total)
}

fn select_window(
    mut hits: Vec<Candidate<'_>>,
    offset: usize,
    limit: Option<usize>,
) -> Vec<SymbolHit> {
    if offset >= hits.len() || limit == Some(0) {
        return Vec::new();
    }
    let end = offset.saturating_add(limit.unwrap_or(usize::MAX));
    if end < hits.len() {
        hits.select_nth_unstable_by_key(end, Candidate::key);
        hits.truncate(end);
    }
    // The ordinal preserves the prior stable order even across ties at the
    // window boundary (such as two different symbols at the same offset).
    hits.sort_unstable_by_key(Candidate::key);
    hits.into_iter().skip(offset).map(SymbolHit::from).collect()
}

// Preserve the ASCII-only ranking (including a caller-provided pattern that
// isn't actually lowercase). Regex matching itself keeps its original Unicode
// and word-boundary behavior. Comparing raw bytes is intentional: this prefix
// is a ranking key, not a string later returned to a caller.
fn rank_name(name: &str, pattern_lower: &str) -> u8 {
    let matches = name
        .as_bytes()
        .get(..pattern_lower.len())
        .is_some_and(|prefix| {
            prefix
                .iter()
                .zip(pattern_lower.bytes())
                .all(|(&a, b)| a.to_ascii_lowercase() == b)
        });
    if !matches {
        2
    } else if name.len() == pattern_lower.len() {
        0
    } else {
        1
    }
}

/// Convert the window's byte offsets to line numbers, reading the live files.
///
/// The read is seeded from the index (`meta.path`), so it gets the same
/// revalidation as `scan_file`: a path re-pointed at a symlink outside the
/// root is not read, a non-regular entry (e.g. a FIFO substituted since
/// indexing) is never opened — `fs::read` would block on it with no deadline
/// — and oversized files are refused exactly where the scan refuses them.
/// Hits sort by (rank, root, rel, line), so a one-entry memo serves every
/// hit in the same file without re-reading it.
fn convert_window_lines(roots: &[RootSpec], window: &mut [SymbolHit]) {
    let roots_canonical: Vec<Option<std::path::PathBuf>> = roots
        .iter()
        .map(|s| std::fs::canonicalize(&s.root).ok())
        .collect();
    let mut memo = None::<(usize, String, Option<Vec<u8>>, bool)>;
    for hit in window.iter_mut() {
        let memo_hit = memo
            .as_ref()
            .is_some_and(|(root, rel, _, _)| *root == hit.root && rel == &hit.rel);
        if !memo_hit {
            let spec = &roots[hit.root];
            let path = spec.root.join(&hit.rel);
            let metadata = path_stays_inside(&path, roots_canonical[hit.root].as_deref())
                .then(|| std::fs::metadata(&path).ok())
                .flatten()
                .filter(std::fs::Metadata::is_file);
            let stale = metadata.as_ref().is_some_and(|meta| {
                spec.index
                    .as_ref()
                    .is_some_and(|index| identity_changed(index, &hit.rel, &path, meta))
            });
            let data = metadata
                .filter(|meta| meta.len() <= MAX_SCAN_FILE_BYTES)
                .and_then(|_| std::fs::read(&path).ok());
            memo = Some((hit.root, hit.rel.clone(), data, stale));
        }
        let Some((_, _, data, stale)) = &memo else {
            continue;
        };
        hit.stale = *stale;
        if let Some(data) = data {
            let (start, end) = (hit.line as usize, hit.end_line as usize);
            let line_of = |at: usize| {
                1 + memchr::memchr_iter(b'\n', &data[..at.min(data.len())]).count() as u32
            };
            hit.line = line_of(start);
            hit.end_line = line_of(end.saturating_sub(1).max(start));
        } else {
            hit.line = 0;
            hit.end_line = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::textsearch::{SymbolSpan, TextIndex};
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Arc;

    fn spec(root: &Path, index: Option<Arc<TextIndex>>) -> RootSpec {
        RootSpec {
            root: root.to_path_buf(),
            index,
            filter: crate::search::textsearch::FileFilter::new(&[], &[], None),
            bypass_ignore: false,
        }
    }

    #[test]
    fn test_partial_window_matches_stable_sort_for_every_page_and_tie() {
        let candidates = || {
            (0..63)
                .map(|ordinal| Candidate {
                    root: ordinal % 2,
                    rel: ["c.rs", "a.rs", "b.rs"][ordinal % 3],
                    name: ordinal.to_string().into(),
                    kind: "function",
                    line: (ordinal % 3) as u32,
                    end_line: 90,
                    rank: (ordinal % 2) as u8,
                    ordinal,
                })
                .collect::<Vec<_>>()
        };
        let mut sorted = candidates();
        sorted.sort_by_key(|c| (c.rank, c.root, c.rel, c.line));
        for offset in 0..=65 {
            for limit in [None, Some(0), Some(1), Some(8), Some(63), Some(usize::MAX)] {
                let actual: Vec<_> = select_window(candidates(), offset, limit)
                    .into_iter()
                    .map(|h| h.name)
                    .collect();
                let expected: Vec<_> = sorted
                    .iter()
                    .skip(offset)
                    .take(limit.unwrap_or(usize::MAX))
                    .map(|c| c.name.as_ref())
                    .collect();
                assert_eq!(actual, expected, "offset {offset}, limit {limit:?}");
            }
        }
    }

    #[test]
    fn test_rank_is_output_compatible_for_unicode_and_raw_patterns() {
        for name in [
            "", "PARSE", "ParseAll", "parseπ", "πParse", "naïve", "Kelvin",
        ] {
            for pattern in ["", "parse", "Parse", "naï", "π", "Kelvin", "kelvin", "zz"] {
                let lowered = name.to_ascii_lowercase();
                let baseline = if lowered == pattern {
                    0
                } else if lowered.starts_with(pattern) {
                    1
                } else {
                    2
                };
                assert_eq!(rank_name(name, pattern), baseline, "{name:?} {pattern:?}");
            }
        }
    }

    /// The symbol route reads index-seeded paths to convert byte offsets to
    /// lines. A file swapped for a symlink pointing outside the root since
    /// indexing must not be followed: the hit survives (symbols come from
    /// the index) with line 0, never the outside file's line numbers.
    #[test]
    #[cfg(unix)]
    fn test_symbol_lines_refuse_out_of_root_symlink_swap() {
        let dir = tempfile::tempdir().unwrap();
        let text = "line one\nfn parse() {}\n";
        std::fs::create_dir_all(dir.path().join(".leindex")).unwrap();
        std::fs::write(dir.path().join("a.rs"), text).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("secret.txt"),
            "\n\n\n\n\n\n\n\n\n\nfn parse() {}\n",
        )
        .unwrap();

        let start = text.find("fn parse()").unwrap() as u32;
        let mut symbols = HashMap::new();
        symbols.insert(
            "a.rs".to_string(),
            vec![SymbolSpan {
                start,
                end: start + 11,
                kind: 0,
                name: "parse".into(),
            }],
        );
        let out = dir.path().join(".leindex/textindex/index.bin");
        crate::search::textsearch::build_index(dir.path(), &out, symbols).unwrap();
        let specs = [spec(
            dir.path(),
            Some(Arc::new(TextIndex::open(&out).unwrap())),
        )];
        let compiled = crate::search::textsearch::Query {
            pattern: "parse".into(),
            regex: false,
            case: Default::default(),
            word: false,
        }
        .compile()
        .unwrap();
        let (hits, _) = search_symbols(&specs, &compiled, "parse", &[], 0, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 2, "sanity: real file resolves the line");

        std::fs::remove_file(dir.path().join("a.rs")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), dir.path().join("a.rs"))
            .unwrap();
        let (hits, _) = search_symbols(&specs, &compiled, "parse", &[], 0, None);
        assert_eq!(
            hits.len(),
            1,
            "the symbol itself still comes from the index"
        );
        assert_eq!(
            (hits[0].line, hits[0].end_line),
            (0, 0),
            "the out-of-root read must be refused, not followed"
        );
    }
}
