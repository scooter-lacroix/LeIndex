//! Stable continuation tokens for the list-returning tools (brief §6.8).
//!
//! A `next` token lets a caller page on without re-sending the query: the
//! token identifies one immutable snapshot of the query, next offset and
//! any per-file resume cursors in a process-local store. The token is opaque:
//! callers pass it back verbatim. An evicted snapshot is stale rather than
//! silently replayed as a different page.
//!
//! Deliberate limits, both documented in the schemas:
//! * the store lives in the serving process, so tokens survive across MCP
//!   calls to the daemon but not across separate one-shot CLI invocations;
//! * `offset` keeps working unchanged — a caller who prefers explicit
//!   offsets never needs a token.

use lru::LruCache;
use serde_json::{Map, Value, json};
use std::hash::{BuildHasher, RandomState};
use std::num::NonZeroUsize;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Maximum number of live snapshots, even for one repeatedly paged query.
/// At capacity the oldest issuance is evicted; replay does not extend its
/// lifetime or refresh its insertion order.
const STORE_CAP: usize = 256;
/// How long a stored continuation stays resumable.
const STORE_TTL: Duration = Duration::from_secs(3600);

const MALFORMED_TOKEN: &str = "malformed next token; re-send the query";
const STALE_TOKEN: &str =
    "next token is stale or from another process; re-send the query with offset";

struct Store {
    token_hasher: RandomState,
    issued: u64,
    entries: LruCache<u128, Entry>,
}

impl Store {
    fn new() -> Self {
        Self {
            token_hasher: RandomState::new(),
            issued: 0,
            entries: LruCache::new(NonZeroUsize::new(STORE_CAP).unwrap()),
        }
    }

    fn next_id(&mut self) -> Option<u128> {
        self.issued = self.issued.checked_add(1)?;
        // The sequence never repeats within this store, and the keyed high
        // bits separate equal sequences issued by other serving processes.
        let namespace = self.token_hasher.hash_one(self.issued);
        Some((u128::from(namespace) << 64) | u128::from(self.issued))
    }
}

struct Entry {
    tool: &'static str,
    snapshot: Continuation,
    at: Instant,
}

fn store() -> &'static Mutex<Store> {
    static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| Mutex::new(Store::new()));
    &STORE
}

/// The original query minus the paging keys owned by the snapshot.
const PAGING_KEYS: &[&str] = &["offset", "next_offset", "next", "resume_cursors"];

fn continuation_args(args: &Value) -> Option<Value> {
    let object = args.as_object()?;
    Some(Value::Object(
        object
            .iter()
            .filter(|(key, _)| !PAGING_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    ))
}

/// Issue a continuation token for `tool` at `next_offset`. The stored
/// arguments are the caller's arguments minus every paging key, so a
/// resumed call replays the query exactly and takes its position only from
/// the token.
pub fn issue(tool: &'static str, args: &Value, next_offset: usize) -> String {
    issue_with_cursors(tool, args, next_offset, &Value::Null)
}

/// `issue` for hit pages whose stream carries per-file resume cursors
/// (`SearchOutput::resume`): the token replays them so the next page skips
/// exactly what earlier pages already delivered, per file.
pub fn issue_with_cursors(
    tool: &'static str,
    args: &Value,
    next_offset: usize,
    cursors: &Value,
) -> String {
    issue_in(store(), tool, args, next_offset, cursors)
}

/// [`issue_with_cursors`] against an explicit store. Production uses the
/// process-wide one ([`store`]); the eviction tests use an instance of their
/// own so churning past the cap cannot evict another test's live token.
fn issue_in(
    store: &Mutex<Store>,
    tool: &'static str,
    args: &Value,
    next_offset: usize,
    cursors: &Value,
) -> String {
    let Some(args) = continuation_args(args) else {
        return String::new();
    };
    let snapshot = Continuation {
        args,
        offset: next_offset,
        cursors: cursors.clone(),
    };
    let Ok(mut guard) = store.lock() else {
        return String::new();
    };
    let Some(id) = guard.next_id() else {
        return String::new();
    };
    guard.entries.put(
        id,
        Entry {
            tool,
            snapshot,
            at: Instant::now(),
        },
    );
    format!("{id:032x}.{next_offset}")
}

/// A continuation recovered from a token.
#[derive(Debug, Clone)]
pub struct Continuation {
    /// The stored arguments (no paging keys); merge the caller's
    /// `project_path` (and any other explicit overrides) over this.
    pub args: Value,
    /// The position the token encodes.
    pub offset: usize,
    /// Per-file resume cursors the token replays (empty/Null for pages
    /// whose stream needs none).
    pub cursors: Value,
}

/// Resolve a token issued by `tool`. Return an error with a reason when it is
/// stale, truncated, or was issued by a different tool — the caller gets an
/// actionable message instead of a silently different query.
pub fn resume(tool: &'static str, token: &str) -> Result<Continuation, String> {
    resume_in(store(), tool, token)
}

/// [`resume`] against an explicit store (the eviction tests' own instance).
fn resume_in(
    store: &Mutex<Store>,
    tool: &'static str,
    token: &str,
) -> Result<Continuation, String> {
    let (id, offset) = parse_token(token)?;
    let Ok(mut guard) = store.lock() else {
        return Err("continuation store unavailable; re-send the query".to_string());
    };
    let Some(entry) = guard.entries.peek(&id) else {
        return Err(STALE_TOKEN.to_string());
    };
    if entry.tool != tool {
        return Err(format!(
            "next token was issued by {} not {}; re-send the query",
            entry.tool, tool
        ));
    }
    if entry.at.elapsed() > STORE_TTL {
        guard.entries.pop(&id);
        return Err("next token expired; re-send the query".to_string());
    }
    if entry.snapshot.offset != offset {
        return Err("next token offset does not match; re-send the query".to_string());
    }
    Ok(entry.snapshot.clone())
}

fn parse_token(token: &str) -> Result<(u128, usize), String> {
    let (id_part, offset_part) = token
        .split_once('.')
        .ok_or_else(|| MALFORMED_TOKEN.to_string())?;
    if !id_part.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !offset_part.bytes().all(|byte| byte.is_ascii_digit())
        || (offset_part.len() > 1 && offset_part.starts_with('0'))
    {
        return Err(MALFORMED_TOKEN.to_string());
    }
    let offset = offset_part
        .parse()
        .map_err(|_| MALFORMED_TOKEN.to_string())?;
    match id_part.len() {
        // Tokens from the hash-based store predate snapshot identities.
        16 => Err(STALE_TOKEN.to_string()),
        32 => {
            let id = u128::from_str_radix(id_part, 16).map_err(|_| MALFORMED_TOKEN.to_string())?;
            Ok((id, offset))
        }
        _ => Err(MALFORMED_TOKEN.to_string()),
    }
}

/// Merge a resumed continuation with the caller's arguments: the stored
/// query wins exactly as issued — only `project_path` (and the token-owned
/// position/cursors) may overlay it, so a caller cannot silently change the
/// result stream a token was issued for. Any other key the caller re-sends
/// is ignored: the token is the authority on the query.
pub fn merge(stored: &Value, caller: &Value, offset: usize, cursors: &Value) -> Value {
    let mut merged = stored.clone();
    if let (Some(base), Some(over)) = (merged.as_object_mut(), caller.as_object())
        && let Some(path) = over.get("project_path")
    {
        base.insert("project_path".to_string(), path.clone());
    }
    if let Some(base) = merged.as_object_mut() {
        base.insert("offset".to_string(), json!(offset));
        if cursors.is_object() && !cursors.as_object().is_none_or(Map::is_empty) {
            base.insert("resume_cursors".to_string(), cursors.clone());
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_next_token_round_trips_query_and_offset() {
        let args = json!({"pattern": "needle", "project_path": "/tmp/p", "offset": 0});
        let token = issue("leindex_find", &args, 50);
        let resumed = resume("leindex_find", &token).expect("fresh token resumes");
        assert_eq!(resumed.offset, 50);
        assert_eq!(resumed.args["pattern"], "needle");
        assert!(
            resumed.args.get("offset").is_none(),
            "paging keys must not be stored: the token owns the position"
        );
    }

    #[test]
    fn test_resume_rejects_foreign_and_stale_tokens() {
        let args = json!({"pattern": "needle"});
        let token = issue("leindex_find", &args, 10);
        let error = resume("leindex_structural", &token).unwrap_err();
        assert!(error.contains("issued by leindex_find"), "{error}");
        assert!(resume("leindex_find", "nonsense").is_err());
        assert!(resume("leindex_find", "deadbeef.5").is_err());
    }

    #[test]
    fn test_merge_overlay_keeps_query_and_takes_token_offset() {
        let stored = json!({"pattern": "needle", "case": "smart"});
        let caller = json!({"project_path": "/elsewhere", "offset": 999, "next": "x"});
        let merged = merge(&stored, &caller, 25, &Value::Null);
        assert_eq!(merged["pattern"], "needle");
        assert_eq!(merged["project_path"], "/elsewhere");
        assert_eq!(merged["offset"], 25);
        assert!(merged.get("next").is_none());
    }

    #[test]
    fn test_cursors_round_trip_through_issue_and_merge() {
        let args = json!({"pattern": "needle", "per_file_cap": 20});
        let cursors = json!({"0:src/a.rs": 20, "0:src/b.rs": 20});
        let token = issue_with_cursors("leindex_find", &args, 20, &cursors);
        let resumed = resume("leindex_find", &token).expect("fresh token resumes");
        assert_eq!(resumed.cursors, cursors, "the token replays the cursors");
        let merged = merge(
            &resumed.args,
            &json!({"project_path": "/p"}),
            20,
            &resumed.cursors,
        );
        assert_eq!(
            merged["resume_cursors"], cursors,
            "merge injects the token's cursors for the next page"
        );
        // Bare `issue` stays cursor-free: pages whose stream needs none
        // must not grow a stale resume state.
        let plain = issue("leindex_find", &args, 50);
        let resumed_plain = resume("leindex_find", &plain).unwrap();
        let merged_plain = merge(&resumed_plain.args, &json!({}), 50, &resumed_plain.cursors);
        assert!(merged_plain.get("resume_cursors").is_none());
    }

    /// #003: the same query arguments issued by two different tools must not
    /// share a store entry — each tool's token resolves only into its own
    /// continuation, and issuing one tool's token never corrupts the other's.
    #[test]
    fn test_same_query_arguments_stay_separate_across_tools() {
        let args = json!({ "pattern": "needle", "per_file_cap": 20 });
        let find_token = issue("leindex_find", &args, 10);
        let search_token = issue("leindex_search", &args, 10);
        assert_ne!(
            find_token, search_token,
            "different tools must get distinct tokens for the same query"
        );
        let resumed = resume("leindex_find", &find_token).expect("find token resumes");
        assert_eq!(resumed.args["pattern"], "needle");
        assert!(resume("leindex_search", &find_token).is_err());
        assert!(resume("leindex_search", &search_token).is_ok());
        assert!(resume("leindex_find", &find_token).is_ok());
    }

    /// #002: cursor state is bound to the token that was issued, not to the
    /// query entry. A later page for the same query must not change what an
    /// earlier token replays.
    #[test]
    fn test_cursor_state_is_bound_to_the_issued_token() {
        let args = json!({ "pattern": "needle" });
        let cursors_a = json!({ "0:src/a.rs": 20 });
        let token_a = issue_with_cursors("leindex_find", &args, 10, &cursors_a);
        let cursors_b = json!({ "0:src/a.rs": 40, "0:src/b.rs": 5 });
        let _token_b = issue_with_cursors("leindex_find", &args, 20, &cursors_b);
        let resumed = resume("leindex_find", &token_a).expect("first token still resumes");
        assert_eq!(
            resumed.cursors, cursors_a,
            "the first token replays the cursor state it was issued with"
        );
    }

    #[test]
    fn test_reissued_query_at_same_offset_keeps_both_cursor_snapshots() {
        let store = Mutex::new(Store::new());
        let args = json!({"pattern": "needle"});
        let a = json!({"0:src/a.rs": 20});
        let b = json!({"0:src/a.rs": 40, "0:src/b.rs": 5});
        let first = issue_in(&store, "leindex_find", &args, 20, &a);
        let second = issue_in(&store, "leindex_find", &args, 20, &b);

        assert_ne!(first, second);
        assert_eq!(
            resume_in(&store, "leindex_find", &first).unwrap().cursors,
            a
        );
        assert_eq!(
            resume_in(&store, "leindex_find", &second).unwrap().cursors,
            b
        );
    }

    #[test]
    fn test_many_pages_of_one_query_evict_old_snapshots_at_the_store_cap() {
        let store = Mutex::new(Store::new());
        let args = json!({"pattern": "needle"});
        let first = issue_in(&store, "leindex_find", &args, 0, &Value::Null);
        let mut newest = String::new();
        for offset in 1..=STORE_CAP {
            newest = issue_in(
                &store,
                "leindex_find",
                &args,
                offset,
                &json!({"0:a.rs": offset}),
            );
        }

        assert_eq!(store.lock().unwrap().entries.len(), STORE_CAP);
        let stale = resume_in(&store, "leindex_find", &first).unwrap_err();
        assert!(stale.contains("stale"), "{stale}");
        let resumed = resume_in(&store, "leindex_find", &newest).unwrap();
        assert_eq!(resumed.offset, STORE_CAP);
        assert_eq!(resumed.cursors, json!({"0:a.rs": STORE_CAP}));
    }

    #[test]
    fn test_resume_rejects_offset_not_issued_with_the_snapshot() {
        let store = Mutex::new(Store::new());
        let args = json!({"pattern": "needle"});
        let token = issue_in(&store, "leindex_find", &args, 20, &Value::Null);
        let (id, _) = token.split_once('.').unwrap();

        assert!(resume_in(&store, "leindex_find", &format!("{id}.30")).is_err());
        assert!(resume_in(&store, "leindex_find", &format!("{id}.020")).is_err());
        assert!(resume_in(&store, "leindex_find", &token).is_ok());
    }

    /// #001: a caller cannot override the stored query when resuming — only
    /// `project_path` may change; anything else would silently alter the
    /// result stream the token was issued for.
    #[test]
    fn test_resume_rejects_overrides_that_change_the_query_stream() {
        let stored = json!({ "pattern": "needle", "case": "smart" });
        let caller = json!({
            "project_path": "/elsewhere",
            "pattern": "OTHER",
            "case": "sensitive",
        });
        let merged = merge(&stored, &caller, 25, &Value::Null);
        assert_eq!(
            merged["pattern"], "needle",
            "a resume must not change the query"
        );
        assert_eq!(merged["case"], "smart");
        assert_eq!(merged["project_path"], "/elsewhere");
        assert_eq!(merged["offset"], 25);
    }

    #[test]
    fn test_legacy_and_foreign_store_tokens_are_stale() {
        let store = Mutex::new(Store::new());
        let other = Mutex::new(Store::new());
        let args = json!({"pattern": "needle"});
        let token = issue_in(&store, "leindex_find", &args, 10, &Value::Null);
        issue_in(&other, "leindex_find", &args, 10, &Value::Null);

        let old = resume_in(&store, "leindex_find", "0123456789abcdef.10").unwrap_err();
        assert!(old.contains("stale"), "{old}");
        let foreign = resume_in(&other, "leindex_find", &token).unwrap_err();
        assert!(foreign.contains("stale"), "{foreign}");
    }

    #[test]
    fn test_issuing_a_new_snapshot_does_not_refresh_the_old_snapshots_ttl() {
        let args = json!({"pattern": "needle"});
        let store = Mutex::new(Store::new());
        let old = issue_in(&store, "leindex_find", &args, 10, &Value::Null);
        let (id, _) = parse_token(&old).unwrap();
        store.lock().unwrap().entries.peek_mut(&id).unwrap().at =
            Instant::now() - STORE_TTL - Duration::from_secs(1);
        let fresh = issue_in(&store, "leindex_find", &args, 10, &Value::Null);

        let expired = resume_in(&store, "leindex_find", &old).unwrap_err();
        assert!(expired.contains("expired"), "{expired}");
        assert_eq!(store.lock().unwrap().entries.len(), 1);
        let stale = resume_in(&store, "leindex_find", &old).unwrap_err();
        assert!(stale.contains("stale"), "{stale}");
        assert!(resume_in(&store, "leindex_find", &fresh).is_ok());
    }
}
