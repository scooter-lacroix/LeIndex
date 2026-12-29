//! Read-only public text-index benchmark and correctness witness. The same
//! example is built against the base and candidate trees by the proof job.

use leindex::search::textsearch::{
    CaseMode, FileFilter, Query, RootSpec, SearchOptions, SymbolSpan, TextIndex, build_index,
    search, search_symbols,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn spans(root: &Path) -> HashMap<String, Vec<SymbolSpan>> {
    fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            let bytes = fs::read(entry.path()).ok()?;
            let text = std::str::from_utf8(&bytes).ok()?;
            let candidates = text
                .match_indices("fixture_fn_")
                .map(|(start, _)| {
                    let name: String = text[start..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    SymbolSpan {
                        start: start.try_into().unwrap(),
                        end: (start + name.len()).try_into().unwrap(),
                        kind: 0,
                        name,
                    }
                })
                .collect();
            Some((name, candidates))
        })
        .collect()
}

fn query(pattern: &str) -> leindex::search::textsearch::Compiled {
    Query {
        pattern: pattern.into(),
        regex: false,
        case: CaseMode::Sensitive,
        word: false,
    }
    .compile()
    .unwrap()
}

fn one_text(spec: &[RootSpec], needle: &str) -> Value {
    let started = Instant::now();
    let result = search(
        spec,
        &query(needle),
        &SearchOptions {
            offset: 0,
            limit: Some(15),
            context: 1,
            ..SearchOptions::default()
        },
    );
    let nanos = started.elapsed().as_nanos();
    let matches: Vec<_> = result
        .roots
        .iter()
        .flat_map(|r| &r.files)
        .map(|file| {
            let hits: Vec<_> = file
                .hits
                .iter()
                .map(|h| json!([h.line, h.col, h.text, h.before, h.after, h.symbol]))
                .collect();
            json!([
                file.rel,
                file.match_lines,
                file.shown,
                file.symbols_stale,
                hits
            ])
        })
        .collect();
    let stats = result.stats;
    json!({"ns": nanos, "name": needle, "matches": matches,
           "shape": [result.complete, result.has_more],
           "stats": [stats.candidates, stats.scanned, stats.dirty,
                     stats.files_matched, stats.match_lines, stats.glob_excluded]})
}

fn one_symbol(spec: &[RootSpec], needle: &str, offset: usize) -> Value {
    let compiled = query(needle);
    let started = Instant::now();
    let (hits, total) = search_symbols(spec, &compiled, needle, &[], offset, Some(8));
    let nanos = started.elapsed().as_nanos();
    let matches: Vec<_> = hits
        .iter()
        .map(|h| {
            json!([
                h.root, h.rel, h.name, h.kind, h.line, h.end_line, h.stale, h.rank
            ])
        })
        .collect();
    json!({"ns": nanos, "name": needle, "offset": offset, "total": total, "matches": matches})
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(
        args.len(),
        5,
        "usage: blood_hybrid_probe build|query ROOT INDEX ROUNDS"
    );
    let root = Path::new(&args[2]);
    let output = Path::new(&args[3]);
    let rounds: usize = args[4].to_str().unwrap().parse().unwrap();
    assert!((1..=101).contains(&rounds));
    let rows: Vec<_> = if args[1] == "build" {
        let definitions = spans(root);
        (0..rounds)
            .map(|_| {
                let symbols = definitions.clone();
                let start = Instant::now();
                let stats = build_index(root, output, symbols).unwrap();
                json!({"ns": start.elapsed().as_nanos(), "files": stats.files,
                   "indexed": stats.indexed, "binary": stats.binary, "large": stats.large,
                   "trigrams": stats.trigrams, "bytes": stats.bytes})
            })
            .collect()
    } else {
        assert_eq!(args[1], "query");
        let spec = [RootSpec {
            root: root.into(),
            index: Some(Arc::new(TextIndex::open(output).unwrap())),
            filter: FileFilter::default(),
            bypass_ignore: false,
        }];
        (0..rounds).map(|_| {
            json!({"text": [one_text(&spec, "UniqueOldΩ"), one_text(&spec, "UniqueNewΩ"),
                            one_text(&spec, "common_payload"), one_text(&spec, "DefinitelyAbsent次")],
                   "symbols": [one_symbol(&spec, "fixture_fn_000_000", 0),
                               one_symbol(&spec, "fixture_fn_not_here", 0),
                               one_symbol(&spec, "fixture_fn_", 200),
                               one_symbol(&spec, "fixture_fn_deleted", 0)]})
        }).collect()
    };
    println!("{}", serde_json::to_string(&rows).unwrap());
}
