//! Step 6 D2: restore the search artifacts of a leased generation from its CAS
//! layers instead of from a per-generation file mirror.
//!
//! The legacy decoders (`load_snapshot_engine` and the `try_load_*` family)
//! read fixed file names from a directory. Rather than fork them, the layers
//! are materialized under those names into the snapshot's own temp directory,
//! so the generation read path runs the *same* decode and freshness checks as
//! the mutable-root path:
//!
//! - `Search` / `Embedder` layers are the verbatim `search_snapshot.bin` /
//!   `tfidf_embedder.bin` bytes.
//! - `Tfidf` is sparse `(doc, term, value)` keyed by the Pdg layer's node
//!   order; it is densified back into the `LIEE` matrix, zero-filling the
//!   all-zero documents the encoder omitted (lossless: only `0.0` is dropped).
//! - `Neural` carries a per-row node-id table; rows are re-keyed by node id.
//! - `Fragments` is the `LIDX-FRG1` bundle of the four fragment artifacts.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result, bail};
use tracing::info;

use crate::search::search::{DEFAULT_EMBEDDING_DIMENSION, SearchSnapshot};
use crate::search::vector::{MmapError, write_mmap_embedding_rows};
use crate::storage::generation::migrate::{FRAGMENT_BUNDLE_FILES, decode_fragment_bundle};
use crate::storage::generation::{GenerationSnapshot, LayerKind, PdgReader, TfidfReader};

/// Written last: its presence means the materialization completed.
const COMPLETION_MARKER: &str = "search_snapshot.bin";

/// Materialize the search layers of `snapshot` into
/// [`GenerationSnapshot::artifact_dir`]. Idempotent. A generation that lacks
/// the `Search` or `Embedder` layer (docs-only or pre-layer store) writes
/// nothing, which leaves hydration on its rebuild-from-graph path.
pub(super) fn materialize_search_artifacts(snapshot: &GenerationSnapshot) -> Result<()> {
    let dir = snapshot.artifact_dir();
    if dir.join(COMPLETION_MARKER).is_file() {
        return Ok(());
    }
    let (Some(search), Some(embedder)) = (
        snapshot.layer_bytes(LayerKind::Search)?,
        snapshot.layer_bytes(LayerKind::Embedder)?,
    ) else {
        return Ok(());
    };
    let parsed: SearchSnapshot =
        bincode::deserialize(&search).context("decode Search layer snapshot")?;
    let pdg = snapshot
        .pdg()
        .context("generation has no Pdg layer to key the vector layers by")?;
    let node_ids = pdg_node_ids(pdg)?;

    write_tfidf_matrix(snapshot, &parsed, &node_ids, dir)?;
    #[cfg(any(feature = "onnx", feature = "remote-embeddings"))]
    write_neural_matrix(snapshot, &node_ids, dir)?;
    write_fragment_files(snapshot, dir)?;
    std::fs::write(dir.join("tfidf_embedder.bin"), embedder).context("write Embedder layer")?;
    std::fs::write(dir.join(COMPLETION_MARKER), search).context("write Search layer")?;
    info!(
        generation = snapshot.generation(),
        nodes = parsed.indexed_nodes,
        "Materialized search artifacts from generation layers"
    );
    Ok(())
}

/// Node id strings in layer order: the vector layers address documents by the
/// position of the node in the (id-sorted) Pdg layer.
fn pdg_node_ids(pdg: &PdgReader) -> Result<Vec<String>> {
    (0..pdg.num_nodes())
        .map(|index| {
            let node = pdg.node_full(index)?;
            pdg.resolve_string(node.node_id)
                .map(str::to_owned)
                .with_context(|| format!("Pdg layer node {index} has no interned id"))
        })
        .collect()
}

/// Rebuild `embeddings.bin` (one dense row per snapshot node, in snapshot
/// order) from the sparse Tfidf layer.
fn write_tfidf_matrix(
    snapshot: &GenerationSnapshot,
    parsed: &SearchSnapshot,
    node_ids: &[String],
    dir: &Path,
) -> Result<()> {
    let tfidf = snapshot.tfidf().context("generation has no Tfidf layer")?;
    let ids = parsed.nodes.iter().map(|node| node.node_id.as_str());
    write_sparse_tfidf_matrix(tfidf, ids, node_ids, &dir.join("embeddings.bin"))
}

fn write_sparse_tfidf_matrix<'a>(
    tfidf: &TfidfReader,
    ids: impl ExactSizeIterator<Item = &'a str> + Clone,
    node_ids: &[String],
    path: &Path,
) -> Result<()> {
    let dimension = tfidf.num_terms();
    if dimension != DEFAULT_EMBEDDING_DIMENSION {
        bail!("Tfidf layer has dimension {dimension}, expected {DEFAULT_EMBEDDING_DIMENSION}");
    }
    let doc_of: HashMap<&str, usize> = node_ids
        .iter()
        .enumerate()
        .map(|(doc, id)| (id.as_str(), doc))
        .collect();
    let ranges = tfidf_doc_ranges(tfidf, node_ids.len())?;
    let mut row_ids = ids.clone();
    let matrix_dimension = if ids.len() == 0 { 0 } else { dimension };
    write_mmap_embedding_rows(path, ids, matrix_dimension, None, |_, row| {
        let id = row_ids
            .next()
            .expect("row count comes from the ID iterator");
        let doc = doc_of.get(id).ok_or_else(|| {
            MmapError::Corrupt(format!("snapshot node {id} is not in the Pdg layer"))
        })?;
        let range = ranges[*doc].clone();
        row.fill(0.0);
        for entry in tfidf.entries().skip(range.start).take(range.len()) {
            row[entry.term_id as usize] = entry.value;
        }
        Ok(())
    })
    .context("write Tfidf matrix")
}

/// Index the sorted sparse rows without copying their values. Empty documents
/// get an empty range, including PDG nodes beyond the last sparse document.
fn tfidf_doc_ranges(tfidf: &TfidfReader, nodes: usize) -> Result<Vec<Range<usize>>> {
    if tfidf.num_docs() > nodes {
        bail!("Tfidf layer references more documents than the Pdg layer");
    }
    let mut ranges = vec![0..0; nodes];
    let mut previous = None;
    for (index, entry) in tfidf.entries().enumerate() {
        let doc = entry.doc_id as usize;
        let term = entry.term_id as usize;
        if doc >= tfidf.num_docs() || term >= tfidf.num_terms() {
            bail!("Tfidf entry ({doc}, {term}) is outside the declared matrix");
        }
        if previous.is_some_and(|prev| prev >= (doc, term)) {
            bail!("Tfidf entries must be strictly ordered by document and term");
        }
        let range = &mut ranges[doc];
        if range.start == range.end {
            range.start = index;
        }
        range.end = index + 1;
        previous = Some((doc, term));
    }
    Ok(ranges)
}

/// Rebuild `neural_embeddings.bin` from the Neural layer. A layer with no
/// vectors (no neural model ran) writes nothing; an INT8 or id-less (v1)
/// layer is skipped too — the engine then serves TF-IDF only, as it does when
/// the neural file is absent.
#[cfg(any(feature = "onnx", feature = "remote-embeddings"))]
fn write_neural_matrix(
    snapshot: &GenerationSnapshot,
    node_ids: &[String],
    dir: &Path,
) -> Result<()> {
    use crate::storage::generation::{NeuralDtype, manifest_has_neural_vectors};

    if !manifest_has_neural_vectors(snapshot.manifest()) {
        return Ok(());
    }
    let Some(neural) = snapshot.neural() else {
        return Ok(());
    };
    if neural.dtype() != NeuralDtype::F32 {
        tracing::warn!("Neural layer is not F32; semantic retrieval disabled for this hydration");
        return Ok(());
    }
    let mut ids = Vec::with_capacity(neural.count());
    for row in 0..neural.count() {
        let Some(node) = neural.node_id(row) else {
            tracing::warn!("Neural layer has no node-id table; semantic retrieval disabled");
            return Ok(());
        };
        let id = node_ids
            .get(node as usize)
            .with_context(|| format!("Neural row {row} references unknown node {node}"))?;
        ids.push(id.as_str());
    }
    write_mmap_embedding_rows(
        &dir.join("neural_embeddings.bin"),
        ids.into_iter(),
        if neural.count() == 0 { 0 } else { neural.dim() },
        neural.identity(),
        |index, row| {
            row.copy_from_slice(neural.vector(index).as_f32_slice());
            Ok(())
        },
    )
    .context("write Neural matrix")
}

/// Unpack the Fragments bundle. Entry names are checked against the closed
/// set the encoder writes, so a corrupt bundle cannot write outside `dir`.
fn write_fragment_files(snapshot: &GenerationSnapshot, dir: &Path) -> Result<()> {
    let Some(bundle) = snapshot.layer_bytes(LayerKind::Fragments)? else {
        return Ok(());
    };
    for (name, bytes) in decode_fragment_bundle(&bundle)? {
        if !FRAGMENT_BUNDLE_FILES.contains(&name.as_str()) {
            bail!("unexpected fragment bundle entry {name:?}");
        }
        std::fs::write(dir.join(&name), bytes)
            .with_context(|| format!("write fragment artifact {name}"))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "layer_artifacts_test.rs"]
mod tests;
