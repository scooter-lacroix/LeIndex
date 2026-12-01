//! Request-local index validation. A live observation never outlives its query.

use super::{
    FileFilter, FileIdentity, InventoryTruncation, MAX_INDEX_FILES, TextIndex, identity,
    inventory::{git_listing, git_relative_paths, list_files_matching},
    pool,
};
use rayon::prelude::*;
use std::fs::{self, Metadata};
use std::path::Path;
use std::time::Instant;

pub(crate) fn identity_changed(
    index: &TextIndex,
    rel: &str,
    path: &Path,
    metadata: &Metadata,
) -> bool {
    index
        .id_of(rel)
        .and_then(|id| index.file(id))
        .is_none_or(|known| {
            identity(path, metadata)
                != FileIdentity {
                    size: known.size,
                    mtime_ns: known.mtime_ns,
                    ctime_ns: known.ctime_ns,
                    ino: known.ino,
                }
        })
}

fn parent_and_name(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn file_metadata(path: &Path, root: &Path) -> Option<Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.is_file() {
        return Some(meta);
    }
    // Preserve git inventory's in-root leaf-symlink behavior. A regular
    // file with a canonical parent only needs the single metadata probe.
    if meta.is_symlink() {
        let resolved = fs::canonicalize(path).ok()?;
        if resolved.starts_with(root) {
            return fs::metadata(resolved).ok().filter(Metadata::is_file);
        }
    }
    None
}

/// Return changed paths, including unindexed files, from a fresh inventory.
/// The Git branch admits lexical scope first, then validates each directory's
/// containment once and checks each file's identity using the same stat.
pub(super) fn dirty_inventory(
    root: &Path,
    index: &TextIndex,
    filter: &FileFilter,
    deadline: Option<Instant>,
) -> (Vec<String>, InventoryTruncation) {
    let expired = || deadline.is_some_and(|d| Instant::now() >= d);
    let limit = MAX_INDEX_FILES * 2;
    let Some((raw, root_canonical)) =
        git_listing(root, deadline, filter.scope()).zip(fs::canonicalize(root).ok())
    else {
        let (paths, mut cut) = list_files_matching(root, limit, deadline, |rel| filter.allows(rel));
        let dirty = pool().install(|| {
            paths
                .into_par_iter()
                .filter(|rel| {
                    if expired() {
                        return false;
                    }
                    let path = root.join(rel);
                    fs::metadata(&path).is_ok_and(|meta| identity_changed(index, rel, &path, &meta))
                })
                .collect()
        });
        cut.deadline |= expired();
        return (dirty, cut);
    };
    let mut paths = Vec::new();
    let mut cut = InventoryTruncation::default();
    for (position, rel) in git_relative_paths(&raw).enumerate() {
        if position % 64 == 0 && expired() {
            cut.deadline = true;
            break;
        }
        if filter.allows(rel) {
            paths.push(rel);
        }
    }
    paths.sort_unstable();
    paths.dedup();
    cut.limit = paths.len() > limit;
    paths.truncate(limit);

    let dirty = pool().install(|| {
        paths
            .par_iter()
            .map_init(
                || (None::<&str>, None),
                |(last_parent, canonical), &rel| {
                    if expired() {
                        return None;
                    }
                    let (parent, name) = parent_and_name(rel);
                    if *last_parent != Some(parent) {
                        *last_parent = Some(parent);
                        *canonical = if parent.is_empty() {
                            Some(root_canonical.clone())
                        } else {
                            fs::canonicalize(root.join(parent))
                                .ok()
                                .filter(|dir| dir.starts_with(&root_canonical))
                        };
                    }
                    let path = canonical.as_ref()?.join(name);
                    let metadata = file_metadata(&path, &root_canonical)?;
                    identity_changed(index, rel, &path, &metadata).then(|| rel.to_owned())
                },
            )
            .flatten()
            .collect()
    });
    cut.deadline |= expired();
    (dirty, cut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::textsearch::build_index;
    use std::collections::HashMap;
    use std::process::Command;

    #[test]
    fn test_git_scope_keeps_fresh_untracked_and_edited_files() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        git(&["init", "-q"]);
        fs::create_dir(root.join("src[1]")).unwrap();
        fs::create_dir(root.join("src1")).unwrap();
        fs::write(root.join(".gitignore"), "*.gen.rs\n").unwrap();
        let write = |rel: &str, contents: &str| fs::write(root.join(rel), contents).unwrap();
        write("src[1]/tracked.rs", "fn before() {}");
        write("src1/neighbor.rs", "fn adjacent() {}");
        git(&["add", "."]);
        let bin = root.join(".leindex/textindex/index.bin");
        build_index(root, &bin, HashMap::new()).unwrap();
        let index = TextIndex::open(&bin).unwrap();
        let scope = FileFilter::new(&[], &[], Some("src[1]"));
        assert!(dirty_inventory(root, &index, &scope, None).0.is_empty());

        // The mutation is external to the search and arrives between requests.
        write("src[1]/tracked.rs", "fn after_edit() {}");
        write("src[1]/added.rs", "fn new_file() {}");
        write("src[1]/ignored.gen.rs", "fn ignored() {}");
        write("src1/neighbor.rs", "fn changed_outside_scope() {}");
        let (mut dirty, cut) = dirty_inventory(root, &index, &scope, None);
        assert!(!cut.truncated());
        dirty.sort_unstable();
        assert_eq!(dirty, ["src[1]/added.rs", "src[1]/tracked.rs"]);

        let file_scope = FileFilter::new(&[], &[], Some("src[1]/added.rs"));
        let (dirty, cut) = dirty_inventory(root, &index, &file_scope, None);
        assert!(!cut.truncated());
        assert_eq!(dirty, ["src[1]/added.rs"]);
        let (dirty, cut) = dirty_inventory(root, &index, &scope, Some(Instant::now()));
        assert!(dirty.is_empty());
        assert!(cut.deadline);
    }
}
