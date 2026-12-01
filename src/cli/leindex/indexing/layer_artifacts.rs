//! Step 6 D2: restore the search artifacts of a leased generation from its CAS
//! layers instead of from a per-generation file mirror.
//!
//! The legacy decoders (`load_snapshot_engine` and the `try_load_*` family)
//! read fixed file names from a directory. Compatibility artifacts are
//! materialized under those names in a private temp directory. Search
//! metadata is decoded once here, then passed to the same restore and
//! freshness checks as the mutable-root path:
//!
//! - `Search` / `Embedder` layers hold the verbatim legacy file payloads;
//!   lexical-only restore decodes both directly without writing those files.
//! - `Tfidf` is sparse `(doc, term, value)` keyed by the Pdg layer's node
//!   order. A lexical-only generation keeps those rows mapped directly;
//!   compatibility restore densifies them into the `LIEE` matrix.
//! - `Neural` carries a per-row node-id table; rows are re-keyed by node id.
//! - `Fragments` is the `LIDX-FRG1` bundle of the four fragment artifacts.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use tracing::info;

use crate::cli::index_builder::{TfIdfEmbedder, decode_search_snapshot};
use crate::search::search::{
    DEFAULT_EMBEDDING_DIMENSION, SearchSnapshot, SparseTfidfRows, tfidf_doc_ranges,
};
use crate::search::vector::{MmapError, write_mmap_embedding_rows};
use crate::storage::generation::migrate::{FRAGMENT_BUNDLE_FILES, decode_fragment_bundle};
use crate::storage::generation::{GenerationSnapshot, LayerKind, TfidfReader};

/// Written last: its presence means the materialization completed.
const COMPLETION_MARKER: &str = "search_snapshot.bin";

/// Search metadata from the verified CAS payload and any directly leased
/// vector rows; dense/neural/fragment compatibility files remain on disk.
pub(super) struct MaterializedSearch {
    pub(super) snapshot: SearchSnapshot,
    pub(super) native_tfidf: Option<NativeTfidf>,
}

pub(super) struct NativeTfidf {
    pub(super) rows: SparseTfidfRows,
    pub(super) embedder: Option<TfIdfEmbedder>,
}

/// Materialize compatibility files in [`GenerationSnapshot::artifact_dir`]
/// and return the decoded search metadata. A generation missing Search or
/// Embedder layers writes nothing, leaving the rebuild-from-graph path intact.
pub(super) fn materialize_search_artifacts(
    snapshot: &mut GenerationSnapshot,
) -> Result<Option<MaterializedSearch>> {
    if use_native_tfidf(snapshot) {
        return decode_native_search(snapshot);
    }
    let dir = snapshot.artifact_dir();
    let (Some(search), Some(embedder)) = (
        snapshot.layer_bytes(LayerKind::Search)?,
        snapshot.layer_bytes(LayerKind::Embedder)?,
    ) else {
        return Ok(None);
    };
    let parsed = decode_search_snapshot(&search).context("decode Search layer snapshot")?;
    let node_ids = pdg_node_ids(snapshot)?;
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
    Ok(Some(MaterializedSearch {
        snapshot: parsed,
        native_tfidf: None,
    }))
}

fn decode_native_search(snapshot: &mut GenerationSnapshot) -> Result<Option<MaterializedSearch>> {
    let (Some(parsed), Some(embedder)) = (
        snapshot.with_layer_payload(LayerKind::Search, decode_search_snapshot)?,
        snapshot.with_layer_payload(LayerKind::Embedder, TfIdfEmbedder::decode_persisted)?,
    ) else {
        return Ok(None);
    };
    let parsed = parsed.context("decode Search layer snapshot")?;
    let (reader, lease) = snapshot
        .take_tfidf_layer()
        .context("generation has no Tfidf layer")?;
    let node_ids = pdg_node_ids(snapshot)?;
    let ids = parsed.nodes.iter().map(|node| node.node_id.as_str());
    let rows = SparseTfidfRows::new(reader, lease, &node_ids, ids).map_err(anyhow::Error::msg)?;
    Ok(Some(MaterializedSearch {
        snapshot: parsed,
        // Like the legacy file loader, an invalid embedder falls through to
        // rebuilding the lexical engine from the graph.
        native_tfidf: Some(NativeTfidf {
            rows,
            embedder: embedder.ok().flatten(),
        }),
    }))
}

fn use_native_tfidf(snapshot: &GenerationSnapshot) -> bool {
    let manifest = snapshot.manifest();
    !crate::storage::generation::manifest_has_neural_vectors(manifest)
        && !manifest.layers.contains_key(&LayerKind::Fragments)
}

/// Node id strings in layer order: the vector layers address documents by the
/// position of the node in the (id-sorted) Pdg layer.
fn pdg_node_ids(snapshot: &GenerationSnapshot) -> Result<Vec<String>> {
    let pdg = snapshot
        .pdg()
        .context("generation has no Pdg layer to key the vector layers by")?;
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
    let ranges = tfidf_doc_ranges(tfidf, node_ids.len()).map_err(anyhow::Error::msg)?;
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
        for entry in tfidf.entries_in_range(range) {
            row[entry.term_id as usize] = entry.value;
        }
        Ok(())
    })
    .context("write Tfidf matrix")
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
