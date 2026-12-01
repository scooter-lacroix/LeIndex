//! Construct and match usage sites (brief §6.3).
//!
//! "Who constructs `Foo { .. }`?" and "who matches on `Shade::Dark`?" must be
//! answered from the syntax tree, not from text: a text probe hits comments,
//! strings, and every type-position mention (`fn f(foo: Foo)`). This module
//! walks tree-sitter ASTs — the same grammars the structural search uses —
//! and only reports nodes whose *kind* is a construction or pattern position:
//!
//! | language | construct | match |
//! |---|---|---|
//! | Rust | `struct_expression` | `match_pattern` (match arms), `let_condition` (`if let`), `let_declaration` patterns, `matches!` bodies |
//! | TypeScript/JavaScript | `new_expression` | `switch_case` |
//! | Python | — (no typed struct literals) | pattern nodes inside `match_statement` |
//!
//! `Foo::new(..)` is deliberately NOT a construct site: it is a call, and the
//! call graph already reports it (it reaches this tool as a caller). A site
//! inside a macro token tree (`matches!`) is matched at token level, which is
//! the deepest structure the grammar has there; string/char/comment tokens
//! are excluded so `"Shade::Dark"` cannot masquerade as a pattern.
//!
//! A bare type query (`Shade`) is the whole-enum form: it matches variant
//! patterns whose type segment is `Shade` (`Shade::Dark`). A qualified query
//! (`Shade::Dark`) matches that variant only. Or-patterns
//! (`A | B`) count when ANY alternative names the target.
//!
//! The enclosing function is resolved from the syntax ancestors of each retained
//! site, so each site renders as
//! `path:line  code  (in fn name)`.

/// One usage site found in a file (path and budget fill added by the caller).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsageSite {
    /// 1-based line of the site.
    pub line: usize,
    /// The trimmed source line at the site.
    pub site_line: String,
    /// Enclosing function name, when the site sits inside one.
    pub enclosing: Option<String>,
    /// Syntax shape: `struct literal`, `match arm`, `if let`, `let pattern`,
    /// `matches!`, `new`, `switch case`, `match case`.
    pub form: &'static str,
}

/// What to look for, resolved from the symbol name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsageQuery {
    /// `construct` or `match` (§6.3).
    pub kind: UsageKind,
    /// The symbol's last path segment (`Foo`, `Dark`).
    pub last: String,
    /// The full given path when it carried one (`core::Shade::Dark`).
    pub full: Option<String>,
}

/// The §6.3 usage kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsageKind {
    /// Struct-literal / `new` construction sites.
    Construct,
    /// Enum-variant pattern sites.
    Match,
}

impl UsageQuery {
    /// Build a query from the looked-up symbol name.
    pub(crate) fn from_symbol(kind: UsageKind, symbol: &str) -> Self {
        let trimmed = symbol.trim();
        let last = trimmed
            .rsplit("::")
            .next()
            .unwrap_or(trimmed)
            .rsplit('.')
            .next()
            .unwrap_or(trimmed)
            .to_string();
        let full = if trimmed.contains("::") || trimmed.contains('.') {
            Some(trimmed.to_string())
        } else {
            None
        };
        Self { kind, last, full }
    }

    /// True when this is the whole-enum form (a bare type name).
    fn is_whole_type(&self) -> bool {
        self.full.is_none()
    }
}

/// Split a candidate into `|` alternatives and normalize `::` to `.`.
fn alternatives(candidate: &str) -> impl Iterator<Item = &str> {
    candidate
        .split('|')
        .map(str::trim)
        .filter(|alt| !alt.is_empty())
}

/// Names the target: exact, full-path, or last-segment match on a pattern
/// text, all anchored to complete path segments.
fn names_target(candidate: &str, query: &UsageQuery) -> bool {
    // Iterate from the terminal through the qualifiers without allocating a
    // normalized copy of each candidate (which may be a multiline pattern).
    fn suffix_segments(path: &str) -> impl Iterator<Item = &str> {
        path.rsplit('.')
            .flat_map(|part| part.rsplit("::"))
            .filter(|part| !part.is_empty())
    }

    alternatives(candidate).any(|alt| {
        // Crate-root candidates are not approximated as relative names.
        if alt.starts_with("::") {
            return false;
        }
        let mut segments = suffix_segments(alt);
        let Some(terminal) = segments.next() else {
            return false;
        };
        let enclosing = segments.next();
        if terminal != query.last
            && !(query.is_whole_type() && enclosing == Some(query.last.as_str()))
        {
            return false;
        }
        if query.kind == UsageKind::Match && query.is_whole_type() && enclosing.is_none() {
            return false;
        }
        // The less-qualified path must agree with the complete suffix of the
        // more-qualified path. Both iterators start at their terminal segment.
        query.full.as_ref().is_none_or(|full| {
            suffix_segments(full.trim())
                .zip(suffix_segments(alt))
                .all(|(q, actual)| q == actual)
        })
    })
}

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::ops::ControlFlow;

type ScanFlow = ControlFlow<ScanReason>;

/// Source-order traversal without allocating a stack of siblings. A visitor
/// can skip a subtree (e.g., literal tokens) or return a budget stop immediately.
fn walk_nodes<'tree>(
    root: tree_sitter::Node<'tree>,
    mut visit: impl FnMut(tree_sitter::Node<'tree>) -> ControlFlow<ScanReason, bool>,
) -> ScanFlow {
    let mut cursor = root.walk();
    loop {
        if visit(cursor.node())? && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.node() == root {
                return ControlFlow::Continue(());
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return ControlFlow::Continue(());
            }
        }
    }
}

fn node_text<'a>(text: &'a str, node: tree_sitter::Node<'_>) -> Option<&'a str> {
    text.get(node.byte_range())
}

fn enclosing_fn(
    mut node: tree_sitter::Node<'_>,
    text: &str,
    language: &str,
    expired: &impl Fn() -> bool,
) -> ControlFlow<ScanReason, Option<String>> {
    let kind = match language {
        "rust" | "rs" => "function_item",
        "python" | "py" => "function_definition",
        "typescript" | "ts" | "javascript" | "js" => "function_declaration",
        _ => return ControlFlow::Continue(None),
    };
    while let Some(parent) = node.parent() {
        if expired() {
            return ControlFlow::Break(ScanReason::Deadline);
        }
        if parent.kind() == kind
            && let Some(name) = parent.child_by_field_name("name")
            && let Some(name) = node_text(text, name)
        {
            // Keep a generated identifier from dominating every retained row.
            let mut chars = name.char_indices();
            let display = chars
                .nth(160)
                .map_or_else(|| name.to_string(), |(end, _)| format!("{}…", &name[..end]));
            return ControlFlow::Continue(Some(display));
        }
        node = parent;
    }
    ControlFlow::Continue(None)
}

/// True for tokens that must never count as pattern evidence inside a macro
/// token tree: literals and comments, not identifiers.
fn token_tree_noise(kind: &str) -> bool {
    matches!(
        kind,
        "string_literal" | "char_literal" | "line_comment" | "block_comment"
    )
}

/// A lightweight source position. Retaining a tree-sitter node lets us
/// resolve its enclosing function only if the candidate survives the cap.
#[derive(Clone, Copy)]
struct Hit<'tree> {
    node: tree_sitter::Node<'tree>,
    byte: usize,
    line: usize,
    form: &'static str,
}

impl<'tree> Hit<'tree> {
    fn at_node(node: tree_sitter::Node<'tree>, form: &'static str) -> Self {
        Self {
            node,
            byte: node.start_byte(),
            line: node.start_position().row + 1,
            form,
        }
    }
}

struct FileScan<'a, 'tree, F> {
    text: &'a str,
    language: &'a str,
    query: &'a UsageQuery,
    expired: &'a F,
    limit: usize,
    // At most `limit - sites.len()` pending entries and one source-order
    // representative of each (line, form). Helpers may look ahead inside the
    // current subtree, so a later discovered candidate can replace our last.
    pending: BTreeMap<(usize, usize, &'static str), Hit<'tree>>,
    sites: Vec<UsageSite>,
    overflow: bool,
}

impl<'tree, F: Fn() -> bool> FileScan<'_, 'tree, F> {
    fn checkpoint(&self) -> ScanFlow {
        if (self.expired)() {
            ControlFlow::Break(ScanReason::Deadline)
        } else {
            ControlFlow::Continue(())
        }
    }

    fn offer(&mut self, hit: Hit<'tree>, candidate: &str) {
        if !names_target(candidate, self.query) {
            return;
        }
        let key = (hit.line, hit.byte, hit.form);
        let duplicate = self
            .pending
            .range((hit.line, 0, "")..)
            .take_while(|entry| entry.0.0 == hit.line)
            .find_map(|(&key, current)| (current.form == hit.form).then_some(key));
        if let Some(existing) = duplicate {
            if key < existing {
                self.pending.remove(&existing);
                self.pending.insert(key, hit);
            }
            return;
        }
        let remaining = self.limit - self.sites.len();
        if self.pending.len() == remaining {
            self.overflow = true;
            if !self
                .pending
                .last_key_value()
                .is_some_and(|(last, _)| key < *last)
            {
                return;
            }
            self.pending.pop_last();
        }
        self.pending.insert(key, hit);
    }

    /// A nested helper can stop offering candidates once it is past every
    /// retained row. The outer traversal still confirms the source-order
    /// boundary before declaring the project scan truncated.
    fn past_pending_window(&self, line: usize) -> bool {
        self.overflow
            && self
                .pending
                .last_key_value()
                .is_none_or(|(&(last, _, _), _)| line > last)
    }

    fn complete_before(&mut self, line: usize) -> ScanFlow {
        while let Some((&(row, _, _), _)) = self.pending.first_key_value() {
            if row >= line {
                break;
            }
            self.checkpoint()?;
            // Every language reports only finitely many distinct forms on a
            // line. Hydrate a line's code once, and emit its forms by offset.
            let mut row_hits = Vec::new();
            while self
                .pending
                .first_key_value()
                .is_some_and(|(&(next_row, _, _), _)| next_row == row)
            {
                if let Some((_, hit)) = self.pending.pop_first() {
                    row_hits.push(hit);
                }
            }
            let snippet = crate::cli::mcp::call_sites::line_at(self.text, row_hits[0].byte);
            for hit in row_hits {
                let enclosing = enclosing_fn(hit.node, self.text, self.language, self.expired)?;
                self.sites.push(UsageSite {
                    line: row,
                    site_line: snippet.clone(),
                    enclosing,
                    form: hit.form,
                });
            }
        }
        if self.overflow && self.sites.len() == self.limit {
            return ControlFlow::Break(ScanReason::SiteCap);
        }
        ControlFlow::Continue(())
    }

    fn construct(&mut self, node: tree_sitter::Node<'tree>) {
        let (name, form) = match (self.language, node.kind()) {
            ("rust" | "rs", "struct_expression") => {
                (node.child_by_field_name("name"), "struct literal")
            }
            ("typescript" | "ts" | "javascript" | "js", "new_expression") => (
                node.child_by_field_name("constructor").or_else(|| {
                    node.children(&mut node.walk())
                        .find(|child| child.is_named())
                }),
                "new",
            ),
            _ => return,
        };
        if let Some(name) = name.and_then(|node| node_text(self.text, node)) {
            self.offer(Hit::at_node(node, form), name);
        }
    }

    fn pattern(&mut self, node: tree_sitter::Node<'tree>, form: &'static str) -> ScanFlow {
        if let Some(candidate) = node_text(self.text, node) {
            self.offer(Hit::at_node(node, form), candidate);
        }
        // Visit payload-bearing variants individually. The type field's own
        // position, not the outer pattern, identifies nested multiline hits.
        match walk_nodes(node, |variant| {
            self.checkpoint()?;
            if self.past_pending_window(variant.start_position().row + 1) {
                return ControlFlow::Break(ScanReason::SiteCap);
            }
            if matches!(variant.kind(), "tuple_struct_pattern" | "struct_pattern")
                && let Some(path) = variant.child_by_field_name("type")
                && let Some(candidate) = node_text(self.text, path)
                && candidate.trim() != "_"
            {
                self.offer(Hit::at_node(path, form), candidate);
            }
            ControlFlow::Continue(true)
        }) {
            ControlFlow::Break(ScanReason::SiteCap) => ControlFlow::Continue(()),
            other => other,
        }
    }

    fn rust_match(&mut self, node: tree_sitter::Node<'tree>) -> ScanFlow {
        match node.kind() {
            "match_pattern" => return self.pattern(node, "match arm"),
            "let_condition" | "let_declaration" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let form = if node.kind() == "let_condition" {
                        "if let"
                    } else {
                        "let pattern"
                    };
                    return self.pattern(pattern, form);
                }
            }
            "macro_invocation" => return self.matches_macro(node),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn matches_macro(&mut self, node: tree_sitter::Node<'tree>) -> ScanFlow {
        let is_matches = node
            .child_by_field_name("macro")
            .and_then(|macro_node| node_text(self.text, macro_node))
            .is_some_and(|name| name.trim_end_matches('!') == "matches");
        if !is_matches {
            return ControlFlow::Continue(());
        }
        let Some(tree) = node
            .children(&mut node.walk())
            .find(|child| child.kind() == "token_tree")
        else {
            return ControlFlow::Continue(());
        };

        // Walk tokens directly: do not flatten and sort the token tree or
        // allocate a list of candidate paths before filtering.
        let mut start = None;
        let mut path = String::new();
        let mut segments = 0;
        let mut after_sep = false;
        let flush =
            |scan: &mut Self, start: &mut Option<_>, path: &mut String, segments: &mut usize| {
                if let Some(node) = start.take()
                    && *segments >= 2
                {
                    scan.offer(Hit::at_node(node, "matches!"), path);
                }
                path.clear();
                *segments = 0;
            };
        let walked = walk_nodes(tree, |token| {
            self.checkpoint()?;
            let earliest = start.unwrap_or(token).start_position().row + 1;
            if self.past_pending_window(earliest) {
                return ControlFlow::Break(ScanReason::SiteCap);
            }
            if token_tree_noise(token.kind()) {
                return ControlFlow::Continue(false);
            }
            if token.child_count() != 0 {
                return ControlFlow::Continue(true);
            }
            let token_text = node_text(self.text, token).unwrap_or("");
            if matches!(token.kind(), "identifier" | "type_identifier") {
                if !after_sep && segments != 0 {
                    flush(self, &mut start, &mut path, &mut segments);
                }
                if start.is_none() {
                    start = Some(token);
                } else {
                    path.push_str("::");
                }
                path.push_str(token_text);
                segments += 1;
                after_sep = false;
            } else if token_text == "::" && segments != 0 {
                after_sep = true;
            } else {
                flush(self, &mut start, &mut path, &mut segments);
                after_sep = false;
            }
            ControlFlow::Continue(false)
        });
        match walked {
            ControlFlow::Break(ScanReason::SiteCap) => return ControlFlow::Continue(()),
            other => other?,
        }
        flush(self, &mut start, &mut path, &mut segments);
        ControlFlow::Continue(())
    }

    fn other_match(&mut self, node: tree_sitter::Node<'tree>) {
        match self.language {
            "python" | "py"
                if matches!(
                    node.kind(),
                    "pattern"
                        | "pattern_list"
                        | "as_pattern"
                        | "union_pattern"
                        | "case_pattern"
                        | "class_pattern"
                        | "dict_pattern"
                        | "list_pattern"
                        | "tuple_pattern"
                ) =>
            {
                if let Some(candidate) = node_text(self.text, node) {
                    self.offer(Hit::at_node(node, "match case"), candidate);
                }
            }
            "typescript" | "ts" | "javascript" | "js" if node.kind() == "switch_case" => {
                let Some(candidate) = node_text(self.text, node) else {
                    return;
                };
                let Some(case) = candidate.find("case") else {
                    return;
                };
                let after = &candidate[case + "case".len()..];
                let expr = after.trim_start();
                let prefix = &candidate[..candidate.len() - expr.len()];
                let hit = Hit {
                    byte: node.start_byte() + prefix.len(),
                    line: node.start_position().row
                        + 1
                        + prefix.bytes().filter(|b| *b == b'\n').count(),
                    ..Hit::at_node(node, "switch case")
                };
                self.offer(hit, expr.split(':').next().unwrap_or("").trim());
            }
            _ => {}
        }
    }
}

fn collect_sites_bounded(
    root: tree_sitter::Node<'_>,
    text: &str,
    language: &str,
    query: &UsageQuery,
    limit: usize,
    expired: &impl Fn() -> bool,
) -> (Vec<UsageSite>, Option<ScanReason>) {
    let mut scan = FileScan {
        text,
        language,
        query,
        expired,
        limit,
        pending: BTreeMap::new(),
        sites: Vec::new(),
        overflow: false,
    };
    let result = walk_nodes(root, |node| {
        scan.checkpoint()?;
        scan.complete_before(node.start_position().row + 1)?;
        match query.kind {
            UsageKind::Construct => scan.construct(node),
            UsageKind::Match if matches!(language, "rust" | "rs") => scan.rust_match(node)?,
            UsageKind::Match => scan.other_match(node),
        }
        ControlFlow::Continue(true)
    });
    let result = match result {
        ControlFlow::Continue(()) => scan.complete_before(usize::MAX),
        stopped => stopped,
    };
    (scan.sites, result.break_value())
}

#[cfg(test)]
fn collect_sites(
    root: tree_sitter::Node<'_>,
    text: &str,
    language: &str,
    query: &UsageQuery,
) -> Vec<UsageSite> {
    collect_sites_bounded(root, text, language, query, usize::MAX, &|| false).0
}

/// Directories whose sources are vendored or generated, never first-party
/// usage sites worth reporting. Hidden directories (`.git`, `.leindex`, …)
/// are skipped by name prefix in [`source_files`].
const SKIP_DIRS: [&str; 6] = [
    "target",
    "node_modules",
    "dist",
    "build",
    "vendor",
    "__pycache__",
];

/// Hard cap on files walked for one usage query (fail-safe against
/// pathological trees); overflow is disclosed via `more`, not silent.
const MAX_USAGE_FILES: usize = 4000;

/// Hard cap on reported sites per query.
const MAX_USAGE_SITES: usize = 500;

/// One usage site with its project-relative file and language, ready for the
/// §6.3 response body.
pub(crate) struct ProjectSite {
    /// Path relative to the project root (absolute when the file sits above it).
    pub file: String,
    /// Language name (`rust`, `python`, `typescript`, `javascript`).
    pub language: &'static str,
    /// The site itself.
    pub site: UsageSite,
}

/// Language name for a source file extension. `tsx`/`jsx` are deliberately
/// absent: no grammar is wired for them, and guessing would misreport sites.
fn language_for_path(path: &std::path::Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "rs" => Some("rust"),
        "py" => Some("python"),
        "ts" => Some("typescript"),
        "js" => Some("javascript"),
        _ => None,
    }
}

/// Limit both file allocation and a single parser/AST operation. Tree-sitter
/// also checks the cooperative request deadline while parsing. Filesystem reads
/// themselves cannot be preempted and are never represented as a hard timeout.
const MAX_USAGE_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScanReason {
    Deadline,
    FileCap,
    SiteCap,
    FileTooLarge,
    WalkError,
    ReadError,
    ParseError,
}

fn read_usage_file(path: &std::path::Path) -> Result<String, ScanReason> {
    let file = std::fs::File::open(path).map_err(|_| ScanReason::ReadError)?;
    let metadata = file.metadata().map_err(|_| ScanReason::ReadError)?;
    if !metadata.is_file() {
        return Err(ScanReason::ReadError);
    }
    if metadata.len() > MAX_USAGE_FILE_BYTES {
        return Err(ScanReason::FileTooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAX_USAGE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ScanReason::ReadError)?;
    if bytes.len() as u64 > MAX_USAGE_FILE_BYTES {
        return Err(ScanReason::FileTooLarge);
    }
    String::from_utf8(bytes).map_err(|_| ScanReason::ReadError)
}

fn parse_usage_file(
    path: &std::path::Path,
    text: &str,
    time_exhausted: &impl Fn() -> bool,
) -> Result<tree_sitter::Tree, ScanReason> {
    if time_exhausted() {
        return Err(ScanReason::Deadline);
    }
    let grammar = path
        .extension()
        .and_then(|ext| ext.to_str())
        .and_then(crate::parse::grammar::LanguageId::from_extension)
        .and_then(|id| id.from_cache().ok())
        .ok_or(ScanReason::ParseError)?;
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&grammar)
        .map_err(|_| ScanReason::ParseError)?;
    let mut cancelled = false;
    let mut progress = |_: &tree_sitter::ParseState| {
        if time_exhausted() {
            cancelled = true;
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let tree = parser.parse_with_options(
        &mut |offset, _| text.as_bytes().get(offset..).unwrap_or_default(),
        None,
        Some(tree_sitter::ParseOptions::new().progress_callback(&mut progress)),
    );
    if cancelled || time_exhausted() {
        return Err(ScanReason::Deadline);
    }
    tree.ok_or(ScanReason::ParseError)
}

/// Scan parseable first-party source in deterministic (path, line) order.
/// The set records what prevented a complete scan, separately from response
/// truncation when the caller runs out of space to render the retained hits.
pub(crate) fn sites_in_project(
    project_root: &std::path::Path,
    query: &UsageQuery,
    time_exhausted: impl Fn() -> bool,
) -> (Vec<ProjectSite>, usize, BTreeSet<ScanReason>) {
    let files = walkdir::WalkDir::new(project_root)
        .follow_links(false)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !entry.file_type().is_dir()
                || (!name.starts_with('.') && !SKIP_DIRS.contains(&name.as_ref()))
        });
    let mut sites = Vec::new();
    let mut candidates = 0;
    let mut scanned = 0;
    let mut reasons = BTreeSet::new();
    for entry in files {
        if time_exhausted() {
            reasons.insert(ScanReason::Deadline);
            break;
        }
        let Ok(entry) = entry else {
            reasons.insert(ScanReason::WalkError);
            continue;
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let Some(language) = language_for_path(path) else {
            continue;
        };
        if candidates == MAX_USAGE_FILES {
            reasons.insert(ScanReason::FileCap);
            break;
        }
        candidates += 1;
        let source = read_usage_file(path).and_then(|text| {
            parse_usage_file(path, &text, &time_exhausted).map(|tree| (text, tree))
        });
        let (text, tree) = match source {
            Ok(source) => source,
            Err(reason) => {
                reasons.insert(reason);
                if reason == ScanReason::Deadline {
                    break;
                }
                continue;
            }
        };
        scanned += 1;
        let rel = path
            .strip_prefix(project_root)
            .unwrap_or(path)
            .display()
            .to_string();
        let (found, stopped) = collect_sites_bounded(
            tree.root_node(),
            &text,
            language,
            query,
            MAX_USAGE_SITES - sites.len(),
            &time_exhausted,
        );
        sites.extend(found.into_iter().map(|site| ProjectSite {
            file: rel.clone(),
            language,
            site,
        }));
        if let Some(reason) = stopped {
            reasons.insert(reason);
            break;
        }
    }
    (sites, scanned, reasons)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str, ext: &str) -> tree_sitter::Tree {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(
                &crate::parse::grammar::LanguageId::from_extension(ext)
                    .expect("grammar")
                    .from_cache()
                    .expect("cached grammar"),
            )
            .expect("set language");
        parser.parse(src, None).expect("parse")
    }

    #[test]
    fn test_project_usage_scan_stops_and_discloses_partial_results() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b.rs", "a.rs"] {
            std::fs::write(dir.path().join(name), "fn make() -> Foo { Foo { x: 1 } }").unwrap();
        }
        let (hits, scanned, reasons) =
            sites_in_project(dir.path(), &query(UsageKind::Construct, "Foo"), || false);
        assert!(reasons.is_empty());
        assert_eq!(scanned, 2);
        assert_eq!(
            hits.iter().map(|hit| hit.file.as_str()).collect::<Vec<_>>(),
            ["a.rs", "b.rs"]
        );
        let (hits, scanned, reasons) =
            sites_in_project(dir.path(), &query(UsageKind::Construct, "Foo"), || true);
        assert_eq!(reasons, BTreeSet::from([ScanReason::Deadline]));
        assert_eq!(scanned, 0);
        assert!(hits.is_empty());
    }

    #[test]
    fn usage_traversal_stops_inside_a_file_and_keeps_the_completed_prefix() {
        let src = (0..250)
            .map(|n| format!("fn make_{n}() -> Foo {{ Foo {{ x: {n} }} }}\n"))
            .collect::<String>();
        let tree = parse(&src, "rs");
        let q = query(UsageKind::Construct, "Foo");
        let checks = std::cell::Cell::new(0);
        let (hits, reason) =
            collect_sites_bounded(tree.root_node(), &src, "rust", &q, 500, &|| {
                checks.set(checks.get() + 1);
                checks.get() >= 100
            });
        assert_eq!(reason, Some(ScanReason::Deadline));
        assert!(!hits.is_empty() && hits.len() < 250);
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            (1..=hits.len()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn usage_site_limit_is_applied_before_hydration_in_source_order() {
        let src = (0..250)
            .map(|n| format!("fn make_{n}() -> Foo {{ Foo {{ x: {n} }} }}\n"))
            .collect::<String>();
        let tree = parse(&src, "rs");
        let checks = std::cell::Cell::new(0);
        let (hits, reason) = collect_sites_bounded(
            tree.root_node(),
            &src,
            "rust",
            &query(UsageKind::Construct, "Foo"),
            3,
            &|| {
                checks.set(checks.get() + 1);
                false
            },
        );
        assert_eq!(reason, Some(ScanReason::SiteCap));
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(hits.iter().all(|hit| hit.enclosing.is_some()));
        assert!(
            checks.get() < 150,
            "should stop without walking the rest of the file"
        );
    }

    #[test]
    fn usage_match_limit_stops_inside_a_multiline_macro_and_keeps_first_rows() {
        let src = format!(
            "fn use_it() {{ matches!(a,\n{}); }}",
            "Shade::Dark |\n".repeat(150) + "Shade::Dark"
        );
        let tree = parse(&src, "rs");
        let checks = std::cell::Cell::new(0);
        let (hits, reason) = collect_sites_bounded(
            tree.root_node(),
            &src,
            "rust",
            &query(UsageKind::Match, "Shade::Dark"),
            3,
            &|| {
                checks.set(checks.get() + 1);
                false
            },
        );
        assert_eq!(reason, Some(ScanReason::SiteCap));
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            [2, 3, 4]
        );
        assert!(checks.get() < 100);
    }

    #[test]
    fn usage_parser_can_stop_before_completing_a_regular_source() {
        let source = "fn make() -> Foo { Foo { x: 1 } }\n".repeat(200);
        let checks = std::cell::Cell::new(0);
        let result = parse_usage_file(std::path::Path::new("src.rs"), &source, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 4
        });
        assert!(matches!(result, Err(ScanReason::Deadline)));
        assert_eq!(
            checks.get(),
            4,
            "the parser should honor the callback, not just a precheck"
        );
    }

    #[test]
    fn usage_scan_discloses_an_oversized_source_and_continues() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("a.rs"),
            vec![b' '; MAX_USAGE_FILE_BYTES as usize + 1],
        )
        .unwrap();
        std::fs::write(
            root.path().join("b.rs"),
            "fn make() -> Foo { Foo { x: 1 } }",
        )
        .unwrap();
        let (sites, scanned, reasons) =
            sites_in_project(root.path(), &query(UsageKind::Construct, "Foo"), || false);
        assert_eq!(reasons, BTreeSet::from([ScanReason::FileTooLarge]));
        assert_eq!(scanned, 1);
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].file, "b.rs");
    }

    #[cfg(unix)]
    #[test]
    fn usage_scan_never_descends_through_symlink_entries() {
        let root = tempfile::tempdir().unwrap();
        let another = tempfile::tempdir().unwrap();
        let content = "fn make() -> Foo { Foo { x: 1 } }";
        std::fs::write(root.path().join("local.rs"), content).unwrap();
        let alias_target = another.path().join("outside.rs");
        std::fs::write(&alias_target, content).unwrap();
        std::os::unix::fs::symlink(&alias_target, root.path().join("alias.rs")).unwrap();
        std::os::unix::fs::symlink(another.path(), root.path().join("outside")).unwrap();
        let (sites, scanned, reasons) =
            sites_in_project(root.path(), &query(UsageKind::Construct, "Foo"), || false);
        assert!(reasons.is_empty());
        assert_eq!(scanned, 1);
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].file, "local.rs");
    }

    const RUST_SRC: &str = r#"//! Doc comment mentioning Foo { name: 1 } must never be a site.
pub struct Foo {
    pub name: String,
}

pub enum Shade {
    Light,
    Dark,
}

pub fn make_foo() -> Foo {
    let _comment = 0; // Foo { name: 0 } in a comment
    let _text = "Foo { name: 1 }";
    Foo {
        name: String::new(),
    }
}

pub fn ctor_call() -> Foo {
    Foo::new()
}

pub fn use_shade(s: Shade) -> &'static str {
    match s {
        Shade::Light => "bright",
        Shade::Dark => "dim",
    }
}

pub fn dark_check(s: &Shade) -> bool {
    if let Shade::Dark = s {
        return true;
    }
    matches!(s, Shade::Light)
}
"#;

    fn query(kind: UsageKind, symbol: &str) -> UsageQuery {
        UsageQuery::from_symbol(kind, symbol)
    }

    #[test]
    fn test_construct_sites_exclude_comments_strings_and_ctor_calls() {
        let tree = parse(RUST_SRC, "rs");
        let sites = collect_sites(
            tree.root_node(),
            RUST_SRC,
            "rust",
            &query(UsageKind::Construct, "Foo"),
        );
        // Exactly one site: the literal inside make_foo (line 14). Foo::new()
        // in ctor_call is a call, not a construction; the doc comment, the
        // line comment and the string literal are not struct_expressions.
        assert_eq!(sites.len(), 1, "sites: {sites:?}");
        assert_eq!(sites[0].line, 14);
        assert_eq!(sites[0].form, "struct literal");
        assert_eq!(sites[0].enclosing.as_deref(), Some("make_foo"));
        assert!(sites[0].site_line.contains("Foo {"));
    }

    #[test]
    fn test_construct_type_positions_are_not_sites() {
        let tree = parse(RUST_SRC, "rs");
        let sites = collect_sites(
            tree.root_node(),
            RUST_SRC,
            "rust",
            &query(UsageKind::Construct, "Foo"),
        );
        assert!(sites.iter().all(
            |site| !site.site_line.contains("-> Foo") && !site.site_line.contains("pub struct")
        ));
    }

    #[test]
    fn test_match_sites_find_match_arm_if_let_and_matches() {
        let tree = parse(RUST_SRC, "rs");
        let sites = collect_sites(
            tree.root_node(),
            RUST_SRC,
            "rust",
            &query(UsageKind::Match, "Shade::Dark"),
        );
        let forms: Vec<&str> = sites.iter().map(|site| site.form).collect();
        // Dark appears as a match arm (use_shade) and an if let (dark_check).
        assert!(forms.contains(&"match arm"), "forms: {forms:?}");
        assert!(forms.contains(&"if let"), "forms: {forms:?}");
        assert_eq!(sites.len(), 2, "sites: {sites:?}");
        assert!(sites.iter().all(|site| site.site_line.contains("Dark")));
    }

    #[test]
    fn test_matches_macro_body_surfaces_token_level_sites() {
        let tree = parse(RUST_SRC, "rs");
        let sites = collect_sites(
            tree.root_node(),
            RUST_SRC,
            "rust",
            &query(UsageKind::Match, "Shade::Light"),
        );
        let forms: Vec<&str> = sites.iter().map(|site| site.form).collect();
        assert!(forms.contains(&"match arm"), "forms: {forms:?}");
        assert!(forms.contains(&"matches!"), "forms: {forms:?}");
        let matches_site = sites
            .iter()
            .find(|site| site.form == "matches!")
            .expect("matches! site");
        assert_eq!(matches_site.enclosing.as_deref(), Some("dark_check"));
        // No reported site may START with a string literal (the "bright"
        // literal must not become a pseudo-site); the Dark sites' lines are
        // expression lines that legitimately contain quotes.
        assert!(
            sites
                .iter()
                .all(|site| !site.site_line.trim_start().starts_with('"'))
        );
    }

    #[test]
    fn test_whole_enum_query_matches_variant_type_segment() {
        let tree = parse(RUST_SRC, "rs");
        let sites = collect_sites(
            tree.root_node(),
            RUST_SRC,
            "rust",
            &query(UsageKind::Match, "Shade"),
        );
        // Whole-enum form: every `Shade::Variant` pattern qualifies. Fixture
        // lines (1-based): match arms 25/26, if let 31, matches! 34. The
        // `Foo::new()` lines never appear: a call is not a pattern site.
        let lines: Vec<usize> = sites.iter().map(|site| site.line).collect();
        assert!(lines.contains(&25), "match arm lines: {sites:?}");
        assert!(lines.contains(&26), "match arm lines: {sites:?}");
        assert!(lines.contains(&31), "if let lines: {sites:?}");
        assert!(lines.contains(&34), "matches! lines: {sites:?}");
    }

    #[test]
    fn test_data_carrying_variants_are_matched_by_their_variant_path() {
        // `Dark(x)` / `Dark { value }` end with the payload, so a naive
        // terminal-segment compare sees `Dark(x)` and never `Dark`. Every
        // payload form must still be reported for a qualified variant query.
        let src = "pub enum Shade { Light, Dark(u8), Grey { value: u8 } }\n\
fn use_shade(s: Shade) -> u8 {\n\
    match s {\n\
        Shade::Light => 0,\n\
        Shade::Dark(x) => x,\n\
        Shade::Grey { value } => value,\n\
    }\n\
}\n\
fn dark_check(s: &Shade) -> bool {\n\
    if let Shade::Dark(_) = s { return true; }\n\
    false\n\
}\n\
fn bind(s: Shade) {\n\
    let Shade::Grey { value } = s else { return };\n\
    let _ = value;\n\
}\n";
        let tree = parse(src, "rs");
        let dark = collect_sites(
            tree.root_node(),
            src,
            "rust",
            &query(UsageKind::Match, "Shade::Dark"),
        );
        let lines: Vec<usize> = dark.iter().map(|site| site.line).collect();
        assert!(lines.contains(&5), "tuple variant in a match arm: {dark:?}");
        assert!(lines.contains(&10), "tuple variant in `if let`: {dark:?}");
        assert!(
            !lines.contains(&6),
            "a different variant must not match: {dark:?}"
        );

        let grey = collect_sites(
            tree.root_node(),
            src,
            "rust",
            &query(UsageKind::Match, "Shade::Grey"),
        );
        let lines: Vec<usize> = grey.iter().map(|site| site.line).collect();
        assert!(
            lines.contains(&6),
            "struct variant in a match arm: {grey:?}"
        );
        assert!(lines.contains(&14), "struct variant in `let`: {grey:?}");
    }

    /// A NESTED variant in a MULTILINE outer pattern must report the line the
    /// variant is written on.
    ///
    /// `push_pattern` stamped every derived path with the OUTER pattern's
    /// `node.start_byte()`, so `Shade::Dark` nested inside a multiline
    /// `Outer::Wrap(..)` was reported on the `Outer::Wrap` line — a site at
    /// the wrong location. Same-line nesting was right by accident.
    #[test]
    fn test_multiline_nested_variant_reports_its_own_line() {
        // Line 5 is the OUTER pattern; the nested variant is on line 6.
        let src = "pub enum Shade { Light, Dark(u8) }\n\
pub enum Outer { Wrap(Shade), Other }\n\
fn use_outer(o: Outer) -> u8 {\n\
    match o {\n\
        Outer::Wrap(\n\
            Shade::Dark(x),\n\
        ) => x,\n\
        Outer::Other => 0,\n\
    }\n\
}\n";
        let tree = parse(src, "rs");
        let sites = collect_sites(
            tree.root_node(),
            src,
            "rust",
            &query(UsageKind::Match, "Shade::Dark"),
        );
        let dark = sites;
        assert!(!dark.is_empty(), "the nested variant must be reported");

        let lines: Vec<usize> = dark.iter().map(|site| site.line).collect();
        assert!(
            lines.iter().all(|line| *line == 6),
            "the nested variant lives on line 6, not on the Outer::Wrap line 5: {dark:?}"
        );
        assert!(
            !lines.contains(&5),
            "Outer::Wrap's own line must not answer a Shade::Dark query: {dark:?}"
        );
    }

    #[test]
    fn test_or_patterns_match_any_alternative() {
        // No or-pattern in the fixture; assert the matcher directly.
        let q = query(UsageKind::Match, "Shade::Dark");
        assert!(names_target("Shade::Dark | Shade::Light", &q));
        assert!(names_target("Shade::Light | Shade::Dark", &q));
        assert!(!names_target("Shade::Light", &q));
    }

    #[test]
    fn test_let_pattern_sites() {
        let src = "pub enum E { A }\nfn check(e: &E) -> bool {\n    if let E::A = e { true } else { false }\n}\nfn bind(e: E) {\n    let E::A = e else { return };\n}\n";
        let tree = parse(src, "rs");
        let sites = collect_sites(
            tree.root_node(),
            src,
            "rust",
            &query(UsageKind::Match, "E::A"),
        );
        let forms: Vec<&str> = sites.iter().map(|site| site.form).collect();
        assert!(forms.contains(&"if let"), "forms: {forms:?}");
        assert!(forms.contains(&"let pattern"), "forms: {forms:?}");
    }

    #[test]
    fn test_python_match_case_sites() {
        let src = "def use_shade(s):\n    match s:\n        case Shade.Dark:\n            return \"dim\"\n";
        let tree = parse(src, "py");
        let sites = collect_sites(
            tree.root_node(),
            src,
            "python",
            &query(UsageKind::Match, "Shade::Dark"),
        );
        assert_eq!(sites.len(), 1, "sites: {sites:?}");
        assert_eq!(sites[0].line, 3);
        assert_eq!(sites[0].form, "match case");
        assert_eq!(sites[0].enclosing.as_deref(), Some("use_shade"));
    }

    #[test]
    fn test_typescript_new_and_switch_sites() {
        let src = "class Foo {}\nfunction build(): Foo {\n    return new Foo();\n}\nfunction pick(shape: Shape): string {\n    switch (shape) {\n        case Shape.Circle:\n            return \"circle\";\n    }\n}\n";
        let tree = parse(src, "ts");
        let construct = collect_sites(
            tree.root_node(),
            src,
            "typescript",
            &query(UsageKind::Construct, "Foo"),
        );
        assert_eq!(construct.len(), 1, "construct: {construct:?}");
        assert_eq!(construct[0].form, "new");
        let match_sites = collect_sites(
            tree.root_node(),
            src,
            "typescript",
            &query(UsageKind::Match, "Shape::Circle"),
        );
        assert_eq!(match_sites.len(), 1, "match: {match_sites:?}");
        assert_eq!(match_sites[0].form, "switch case");
        assert_eq!(match_sites[0].line, 7);
        assert_eq!(match_sites[0].enclosing.as_deref(), Some("pick"));
    }

    #[test]
    fn test_python_construct_is_honestly_unsupported() {
        let src = "def build():\n    return Foo(name=\"x\")\n";
        let tree = parse(src, "py");
        let sites = collect_sites(
            tree.root_node(),
            src,
            "python",
            &query(UsageKind::Construct, "Foo"),
        );
        // A Python constructor call is a call edge, not a literal site; the
        // empty answer is the honest one for `kind=construct`.
        assert!(sites.is_empty());
    }

    #[test]
    fn test_names_target_is_segment_anchored() {
        let q = query(UsageKind::Match, "Shade::Dark");
        assert!(names_target("Shade::Dark", &q));
        assert!(!names_target("DarkMatter", &q));
        assert!(!names_target("::Dark", &q));
        let q2 = query(UsageKind::Match, "Shade");
        // Whole-enum: qualified variants qualify, foreign types do not.
        assert!(names_target("Shade::Dark", &q2));
        assert!(!names_target("Tint::Dark", &q2));
    }
}
