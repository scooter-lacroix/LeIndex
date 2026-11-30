//! Search snapshot serialization + hydration.
//!
//! Extracted from `mod.rs` (CCN-19 + file-split item from the Codex review) to
//! keep the core search module under 2000 lines and to lower the cyclomatic
//! complexity of `restore_from_search_snapshot` below the lizard threshold
//! (15) via helper extraction. Behavior is byte-identical to the pre-split
//! implementation — validation, node hydration, and the neural/fragment mmap
//! index installation are each factored into a single-purpose helper.
//!
//! Storage-gated: the snapshot persistence + hydration APIs are consumed by
//! `src/cli/` (`persist_search_snapshot` / `try_hydrate_from_snapshot`) and the
//! structs are gated behind the `storage` feature (cli implies storage, so the
//! strict feature-DAG rule — no `cli` symbols in `search` — is preserved).
//! Under `--features onnx` without `storage` the module is not compiled.

use std::sync::Arc;

use super::*;
use crate::search::vector::MmapEmbeddingIndex;

/// Cli-only snapshot format version (persistence lives in `src/cli/`).
const SEARCH_SNAPSHOT_VERSION: u32 = 2;

/// Output dimension of the bundled Qwen3 embedding model (neural + fragment
/// mmap hydration validation).
///
/// Remote-embeddings interplay (B1, spec 2026-10-09): remote providers may
/// emit a different dimension (measured at runtime). Neural-node rows and
/// query embeddings stay mutually consistent in that case (both sides use the
/// remote dimension), so scoring is correct; this constant only gates the
/// FRAGMENT mmap hydration and Qwen3-dimension assumptions below, which
/// warn-once and skip for mismatched dimensions — degraded, never panicked.
pub(super) const NEURAL_EMBEDDING_DIMENSION: usize = 1024;

impl SearchEngine {
    /// Create a compact persisted metadata snapshot for fast cold-start load.
    ///
    /// Storage-gated: consumed by `index_builder::persist_search_snapshot`
    /// (cli implies storage; gating on `storage` keeps cli symbols out of
    /// `search` per the strict feature-DAG rule).
    pub(crate) fn search_snapshot(
        &self,
        pdg_nodes: usize,
        pdg_edges: usize,
        pdg_fingerprint: String,
    ) -> SearchSnapshot {
        // Canonical order: nodes sorted by id. The resident list is built in
        // parse-completion order, which is not stable across runs; sorting
        // makes the snapshot bytes a pure function of content so the staged
        // Search layer dedups across identical generations.
        let mut order: Vec<&super::NodeInfo> = self.nodes.iter().collect();
        order.sort_unstable_by(|a, b| a.node_id.cmp(&b.node_id));
        let node_ids: Vec<&str> = order.iter().map(|node| node.node_id.as_str()).collect();
        let (dictionary, mut token_ids) = self.tokens.to_dictionary(node_ids.into_iter());
        let nodes = order
            .into_iter()
            .zip(token_ids.iter_mut())
            .map(|(node, ids)| SearchSnapshotNode {
                node_id: node.node_id.clone(),
                file_path: node.file_path.clone(),
                symbol_name: node.symbol_name.clone(),
                language: node.language.clone(),
                byte_range: node.byte_range,
                complexity: node.complexity,
                signature: node.signature.clone(),
                token_ids: std::mem::take(ids),
            })
            .collect();

        SearchSnapshot {
            version: SEARCH_SNAPSHOT_VERSION,
            pdg_nodes,
            pdg_edges,
            pdg_fingerprint,
            indexed_nodes: self.nodes.len(),
            nodes,
            dictionary,
            // Fragment layer (Task 5): rows come from the hydrated fragment
            // index; the root hash is filled by the cli-side
            // `persist_search_snapshot` (the search crate cannot read the
            // fragment_root.bin artifact — dependency direction is cli -> search).
            fragment_root_hash: None,
            fragment_rows: self
                .fragment_vector_index
                .as_ref()
                .map(|idx| idx.len() as u32)
                .unwrap_or(0),
        }
    }

    /// Hydrate the search engine from persisted metadata plus mmap embeddings.
    ///
    /// This preserves the same resident structures built by `append_nodes`
    /// without rereading source files or recomputing TF-IDF/neural embeddings.
    ///
    /// Storage-gated: consumed by `LeIndex::try_hydrate_from_snapshot` (cli
    /// implies storage; gating on `storage` keeps cli symbols out of `search`).
    pub(crate) fn restore_from_search_snapshot(
        &mut self,
        mut snapshot: SearchSnapshot,
        tfidf_mmap: Arc<dyn PersistedVectorRows>,
        neural_mmap: Option<Arc<MmapEmbeddingIndex>>,
        neural_tier_mmaps: Vec<Arc<MmapEmbeddingIndex>>,
        fragment_mmap: Option<Arc<MmapEmbeddingIndex>>,
        fragment_ids: Option<&[String]>,
        expected_neural_dim: Option<usize>,
    ) -> Result<usize, String> {
        validate_snapshot_shape(
            &snapshot,
            tfidf_mmap.as_ref(),
            neural_mmap.as_ref(),
            expected_neural_dim,
        )?;
        let nodes = hydrate_snapshot_nodes(&snapshot, tfidf_mmap.as_ref())?;
        let per_node: Vec<Vec<u32>> = snapshot
            .nodes
            .iter_mut()
            .map(|node| std::mem::take(&mut node.token_ids))
            .collect();

        let preserved_neural_weight = self.neural_weight;
        let preserved_fragment_enabled = self.fragment_index_enabled;
        let preserved_fragment_weight = self.fragment_weight;
        let preserved_fragment_refs = self.fragment_refs.clone();
        let mut staged = SearchEngine::new();
        staged.install_restored_nodes(nodes, &snapshot.dictionary, per_node)?;
        let node_ids = staged
            .nodes
            .iter()
            .map(|node| node.node_id.clone())
            .collect::<Vec<_>>();
        staged.vector_index = VectorIndexImpl::Mmap(
            MmapVectorIndex::from_rows(tfidf_mmap, &node_ids)
                .map_err(|error| format!("failed to build mmap vector index: {error}"))?,
        );
        if let Some(mmap) = neural_mmap.as_ref() {
            Self::install_neural_vector_index(&mut staged, mmap, &node_ids);
        }
        // MRL sidecar tiers: subset stores, so pre-filter ids instead of
        // from_snapshot's strict all-ids contract. Only true tier dimensions
        // participate; anything else is skipped with a warning.
        //
        // Deliberately NOT nested under `neural_mmap`: tiers are independent
        // stores, and a fixed sub-native Matryoshka policy writes no canonical
        // file at all, so requiring one here silently discarded every tier at
        // restart and the index lost all neural retrieval until a full re-embed
        // (Codex P1 / CodeRabbit Major). The per-dimension sanity bound is the
        // native width when a canonical store is present, otherwise the widest
        // known MRL tier — a 768-dim "tier" is the canonical file, never a tier.
        let tier_upper_bound = neural_mmap
            .as_ref()
            .map(|mmap| mmap.dimension() as usize)
            .unwrap_or(crate::search::mrl::MRL_TIERS[3]);
        for tier_mmap in neural_tier_mmaps.iter().filter(|m| {
            let dim = m.dimension() as usize;
            dim < tier_upper_bound && crate::search::mrl::MRL_TIERS.contains(&dim)
        }) {
            let tier_ids: Vec<String> = node_ids
                .iter()
                .filter(|id| tier_mmap.find_node_row(id).is_some())
                .cloned()
                .collect();
            match MmapVectorIndex::from_snapshot(std::sync::Arc::clone(tier_mmap), &tier_ids) {
                Ok(idx) => staged.neural_tier_indices.push(VectorIndexImpl::Mmap(idx)),
                Err(error) => tracing::warn!(
                    error = %error,
                    dim = tier_mmap.dimension(),
                    "failed to build MRL tier vector index; tier disabled"
                ),
            }
        }
        Self::install_fragment_vector_index(
            &mut staged,
            fragment_mmap.as_ref(),
            fragment_ids,
            snapshot.fragment_rows,
        );

        if staged.nodes.len() != snapshot.indexed_nodes {
            return Err(format!(
                "hydrated node count {} != snapshot indexed_nodes {}",
                staged.nodes.len(),
                snapshot.indexed_nodes
            ));
        }
        if staged.vector_index.len() != snapshot.indexed_nodes {
            return Err(format!(
                "hydrated vector count {} != snapshot indexed_nodes {}",
                staged.vector_index.len(),
                snapshot.indexed_nodes
            ));
        }

        staged.neural_weight = preserved_neural_weight;
        staged.fragment_index_enabled = preserved_fragment_enabled;
        staged.fragment_weight = preserved_fragment_weight;
        staged.fragment_refs = preserved_fragment_refs;
        *self = staged;
        Ok(self.nodes.len())
    }

    /// Install nodes restored from a snapshot together with their token index.
    ///
    /// Unlike `append_nodes` this never tokenizes or hashes per (token, node)
    /// pair: the persisted dictionary is already the index.
    fn install_restored_nodes(
        &mut self,
        nodes: Vec<NodeInfo>,
        dictionary: &[String],
        per_node: Vec<Vec<u32>>,
    ) -> Result<(), String> {
        let tokens = TokenIndex::from_dictionary(
            dictionary,
            nodes.iter().map(|node| node.node_id.as_str()),
            per_node,
        )
        .ok_or_else(|| "corrupt token dictionary in search snapshot".to_string())?;
        if tokens.node_count() != nodes.len() {
            return Err(format!(
                "snapshot has duplicate node ids ({} unique of {})",
                tokens.node_count(),
                nodes.len()
            ));
        }
        self.node_id_to_idx.reserve(nodes.len());
        self.complexity_cache.reserve(nodes.len());
        for (idx, node) in nodes.iter().enumerate() {
            self.node_id_to_idx.insert(node.node_id.clone(), idx);
            self.complexity_cache
                .insert(node.node_id.clone(), node.complexity);
        }
        self.nodes = nodes;
        self.tokens = tokens;
        Ok(())
    }

    /// Build the lazy-paged neural ANN — reuses MmapVectorIndex, the SAME
    /// pattern as the tfidf index above. This is the semantic RETRIEVAL
    /// signal: its top-K hits are unioned into the candidate pool at query
    /// time (replaces the brute-force neural scan, which duplicated this
    /// `.search()` logic). Failure is non-fatal: semantic retrieval just won't
    /// contribute.
    fn install_neural_vector_index(
        staged: &mut SearchEngine,
        mmap: &Arc<MmapEmbeddingIndex>,
        node_ids: &[String],
    ) {
        // Not every snapshot node necessarily has a neural row: the provider
        // rejects some inputs individually (the batch path skips them rather
        // than failing), and a node can be added after the neural publish.
        // `from_snapshot` takes a strict all-ids contract, so pre-filter to the
        // rows that exist — the same shape the MRL tier path uses below —
        // instead of letting one orphan discard every other node's vector.
        let present: Vec<String> = node_ids
            .iter()
            .filter(|id| mmap.find_node_row(id).is_some())
            .cloned()
            .collect();
        if present.len() != node_ids.len() {
            tracing::warn!(
                missing = node_ids.len() - present.len(),
                total = node_ids.len(),
                "snapshot nodes without a neural row; they cannot contribute to semantic retrieval"
            );
        }
        match MmapVectorIndex::from_snapshot(std::sync::Arc::clone(mmap), &present) {
            Ok(idx) => staged.neural_vector_index = Some(VectorIndexImpl::Mmap(idx)),
            Err(error) => tracing::warn!(
                error = %error,
                "failed to build neural mmap vector index; semantic retrieval disabled"
            ),
        }
    }

    /// Install the fragment vector index (Task 5, invariant 8): row count must
    /// match the snapshot's recorded fragment_rows. Failure is NON-fatal — the
    /// fragment layer must never block the node-level path (invariant 3); a
    /// mismatch simply disables fragment retrieval, leaving the node index
    /// fully hydrated.
    fn install_fragment_vector_index(
        staged: &mut SearchEngine,
        fragment_mmap: Option<&Arc<MmapEmbeddingIndex>>,
        fragment_ids: Option<&[String]>,
        snapshot_rows: u32,
    ) {
        let (Some(mmap), Some(ids)) = (fragment_mmap, fragment_ids) else {
            return;
        };
        if mmap.len() as u32 != snapshot_rows {
            tracing::warn!(
                rows = mmap.len(),
                snapshot_rows,
                "fragment mmap row count != snapshot; fragment retrieval disabled"
            );
            return;
        }
        if ids.len() as u32 != snapshot_rows {
            tracing::warn!(
                ids = ids.len(),
                snapshot_rows,
                "fragment id list count != snapshot; fragment retrieval disabled"
            );
            return;
        }
        // Fragment embeddings are produced by the same bundled Qwen3 embedder as
        // the neural layer (see NEURAL_EMBEDDING_DIMENSION), so the fragment mmap
        // shares this dimension. Revisit if fragments ever gain a dedicated embedder.
        if mmap.dimension() as usize != NEURAL_EMBEDDING_DIMENSION {
            tracing::warn!(
                dim = mmap.dimension(),
                expected = NEURAL_EMBEDDING_DIMENSION,
                "fragment mmap dimension mismatch; fragment retrieval disabled"
            );
            return;
        }
        match MmapVectorIndex::from_snapshot(std::sync::Arc::clone(mmap), ids) {
            Ok(idx) => staged.fragment_vector_index = Some(VectorIndexImpl::Mmap(idx)),
            Err(error) => tracing::warn!(
                error = %error,
                "failed to build fragment mmap vector index; fragment retrieval disabled"
            ),
        }
    }

    /// Restore the fragment vector index into an EXISTING engine without a
    /// full snapshot rebuild (Codex wave-6 item 1).
    ///
    /// The slow TF-IDF-fallback hydration path rebuilds the node index from
    /// the PDG (`index_nodes_tfidf_only`) but never restored the persisted
    /// fragment layer — the fragment mmap/store load block lived only on the
    /// fast snapshot-hydrate path. An otherwise-valid fragment layer was then
    /// disabled for the process lifetime after a cold start whose TF-IDF mmap
    /// was missing/corrupt, and the subsequent snapshot persist would remove
    /// the valid fragment mmap (empty `collect_fragment_embeddings`). This
    /// installs the validated fragment mmap twin on top of the rebuilt node
    /// index; row-count/dimension validation is identical to
    /// `install_fragment_vector_index` and failure is non-fatal (invariant 3).
    pub(crate) fn restore_fragment_index(
        &mut self,
        fragment_mmap: Option<Arc<MmapEmbeddingIndex>>,
        fragment_ids: Option<&[String]>,
        snapshot_rows: u32,
    ) {
        Self::install_fragment_vector_index(
            self,
            fragment_mmap.as_ref(),
            fragment_ids,
            snapshot_rows,
        );
        // A fragment-layer install invalidates any cached results shaped by the
        // pre-restore engine (the slow path may have had none, but be safe).
        self.search_cache.clear();
        self.search_cache_bytes = 0;
    }
}

/// Validate snapshot version, node counts, and mmap shape before hydration.
/// Returns the first inconsistency as an error string.
fn validate_snapshot_shape(
    snapshot: &SearchSnapshot,
    tfidf_mmap: &dyn PersistedVectorRows,
    neural_mmap: Option<&Arc<MmapEmbeddingIndex>>,
    expected_neural_dim: Option<usize>,
) -> Result<(), String> {
    if snapshot.version != SEARCH_SNAPSHOT_VERSION {
        return Err(format!(
            "unsupported search snapshot version {}",
            snapshot.version
        ));
    }
    if snapshot.indexed_nodes != snapshot.nodes.len() {
        return Err(format!(
            "snapshot indexed_nodes {} != node metadata count {}",
            snapshot.indexed_nodes,
            snapshot.nodes.len()
        ));
    }
    if tfidf_mmap.len() != snapshot.indexed_nodes {
        return Err(format!(
            "TF-IDF mmap row count {} != snapshot indexed_nodes {}",
            tfidf_mmap.len(),
            snapshot.indexed_nodes
        ));
    }
    if tfidf_mmap.dimension() as usize != DEFAULT_EMBEDDING_DIMENSION {
        return Err(format!(
            "TF-IDF mmap dimension {} != expected {}",
            tfidf_mmap.dimension(),
            DEFAULT_EMBEDDING_DIMENSION
        ));
    }
    if let Some(mmap) = neural_mmap {
        // B1.6 (spec 2026-10-09): remote providers may legitimately store a
        // different dimension than the bundled Qwen3 model (measured at first
        // embed, per the CustomEmbeddingProvider dimension contract). The
        // caller supplies the active embedder's dimension; None falls back to
        // the local-model constant for pre-remote callers and tests.
        let expected = expected_neural_dim.unwrap_or(NEURAL_EMBEDDING_DIMENSION);
        if mmap.dimension() as usize != expected {
            return Err(format!(
                "neural mmap dimension {} != expected {}",
                mmap.dimension(),
                expected
            ));
        }
    }
    Ok(())
}

/// Build hydrated `NodeInfo` rows from the snapshot, skipping any node that
/// lacks a TF-IDF mmap row. Errors if any node is missing its embedding
/// (a structural inconsistency — the snapshot would be unusable).
fn hydrate_snapshot_nodes(
    snapshot: &SearchSnapshot,
    tfidf_mmap: &dyn PersistedVectorRows,
) -> Result<Vec<NodeInfo>, String> {
    let mut nodes = Vec::with_capacity(snapshot.nodes.len());
    let mut missing_tfidf = 0usize;
    for snap in &snapshot.nodes {
        if tfidf_mmap.find_node_row(&snap.node_id).is_none() {
            missing_tfidf += 1;
            continue;
        }

        nodes.push(NodeInfo {
            node_id: snap.node_id.clone(),
            file_path: snap.file_path.clone(),
            symbol_name: snap.symbol_name.clone(),
            language: snap.language.clone(),
            content: String::new(),
            byte_range: snap.byte_range,
            // Base vectors remain in the mmap-backed vector index below;
            // keeping empty per-node vectors avoids a second heap mirror.
            tfidf_embedding: Vec::new(),
            neural_embedding: None,
            complexity: snap.complexity,
            signature: snap.signature.clone(),
            pre_tokenized: None,
        });
    }
    if missing_tfidf > 0 {
        return Err(format!(
            "snapshot missing {} TF-IDF embedding record(s)",
            missing_tfidf
        ));
    }
    Ok(nodes)
}
