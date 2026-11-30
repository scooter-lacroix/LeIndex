//! Stable fingerprints of the resident and published search graph.

use std::collections::HashMap;
use std::fmt::Write as _;

use rayon::prelude::*;

use crate::graph::pdg::{
    EXTERNAL_NODE_FILE_PATH, Edge, EdgeType, Node, NodeType, ProgramDependenceGraph,
};

use super::merge::needs_external_normalization;

/// Small graphs finish their digests before it pays to start a Rayon worker
/// pool. In particular, a one-shot read must not start background workers to
/// hash a few hundred records. Large graphs keep the parallel path.
const PARALLEL_FINGERPRINT_MIN_RECORDS: usize = 2048;

struct Blake3FormatWriter<'a>(&'a mut blake3::Hasher);

impl std::fmt::Write for Blake3FormatWriter<'_> {
    fn write_str(&mut self, value: &str) -> std::fmt::Result {
        self.0.update(value.as_bytes());
        Ok(())
    }
}

fn node_digest(node: &Node, through_layer: bool) -> [u8; 32] {
    let (kind, file) = if through_layer && needs_external_normalization(node) {
        (&NodeType::External, EXTERNAL_NODE_FILE_PATH)
    } else {
        (&node.node_type, node.file_path.as_ref())
    };
    let mut record = blake3::Hasher::new();
    write!(
        Blake3FormatWriter(&mut record),
        "{}\0{:?}\0{}\0{}\0{}\0{}\0{}\0{}",
        node.id,
        kind,
        node.name,
        file,
        node.byte_range.0,
        node.byte_range.1,
        node.complexity,
        node.language
    )
    .expect("hash writer is infallible");
    *record.finalize().as_bytes()
}

fn edge_digest(source: &str, target: &str, edge: &Edge, through_layer: bool) -> [u8; 32] {
    // The lossless codec represents missing confidence using NaN; a source
    // NaN decodes to None as well.
    let confidence = edge
        .metadata
        .confidence
        .filter(|value| !through_layer || !value.is_nan())
        .map(f32::to_bits);
    let mut record = blake3::Hasher::new();
    write!(
        Blake3FormatWriter(&mut record),
        "{}\0{}\0{:?}\0{:?}\0{:?}\0{:?}",
        source,
        target,
        edge.edge_type,
        edge.metadata.call_count,
        edge.metadata.variable_name,
        confidence
    )
    .expect("hash writer is infallible");
    *record.finalize().as_bytes()
}

type EdgeRecord<'a> = (&'a str, &'a str, &'a Edge);
type EdgeKey<'a> = (&'a str, &'a str, &'a EdgeType);

fn edge_record(
    pdg: &ProgramDependenceGraph,
    index: crate::graph::pdg::EdgeId,
) -> Option<EdgeRecord<'_>> {
    let edge = pdg.get_edge(index)?;
    let (source, target) = pdg.edge_endpoints(index)?;
    let source = &pdg.get_node(source)?.id;
    let target = &pdg.get_node(target)?.id;
    Some((source, target, edge))
}

fn update_sorted(hasher: &mut blake3::Hasher, mut records: Vec<[u8; 32]>, parallel_at: usize) {
    if records.len() >= parallel_at {
        records.par_sort_unstable();
    } else {
        records.sort_unstable();
    }
    for record in records {
        hasher.update(&record);
    }
}

/// Stable resident PDG fingerprint. Changes to the graph must not reuse an
/// unrelated search snapshot, even when its node/edge counts happen to agree.
pub(crate) fn pdg_search_fingerprint(pdg: &ProgramDependenceGraph) -> String {
    resident_search_fingerprint(pdg, PARALLEL_FINGERPRINT_MIN_RECORDS)
}

fn resident_search_fingerprint(pdg: &ProgramDependenceGraph, parallel_at: usize) -> String {
    let node_digest_at = |index| pdg.get_node(index).map(|node| node_digest(node, false));
    let edge_digest_at = |index| {
        let (source, target, edge) = edge_record(pdg, index)?;
        Some(edge_digest(source, target, edge, false))
    };
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"leindex-pdg-search-v2");
    let nodes = if pdg.node_count() >= parallel_at {
        let indices: Vec<_> = pdg.node_indices().collect();
        indices.into_par_iter().filter_map(node_digest_at).collect()
    } else {
        pdg.node_indices().filter_map(node_digest_at).collect()
    };
    update_sorted(&mut hasher, nodes, parallel_at);
    let edges = if pdg.edge_count() >= parallel_at {
        let indices: Vec<_> = pdg.edge_indices().collect();
        indices.into_par_iter().filter_map(edge_digest_at).collect()
    } else {
        pdg.edge_indices().filter_map(edge_digest_at).collect()
    };
    update_sorted(&mut hasher, edges, parallel_at);
    hasher.finalize().to_hex().to_string()
}

/// Identity as reconstructed after a layer round-trip and read-side graph
/// normalization. Each duplicate id or parallel same-kind edge keeps its last
/// record, matching the v2 codec and SQL upserts. Project only the borrowed
/// fields the fingerprint uses: a second graph, with its search indexes,
/// is unnecessary while the writer retains the original graph.
pub(crate) fn persisted_search_identity_from_graph(
    pdg: &ProgramDependenceGraph,
) -> (usize, usize, String) {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"leindex-pdg-search-v2");

    let mut by_id: HashMap<&str, &Node> = HashMap::with_capacity(pdg.node_count());
    for index in pdg.node_indices() {
        if let Some(node) = pdg.get_node(index) {
            by_id.insert(node.id.as_str(), node);
        }
    }
    let node_count = by_id.len();
    let nodes = if node_count >= PARALLEL_FINGERPRINT_MIN_RECORDS {
        let nodes: Vec<_> = by_id.into_values().collect();
        nodes
            .into_par_iter()
            .map(|node| node_digest(node, true))
            .collect()
    } else {
        by_id
            .into_values()
            .map(|node| node_digest(node, true))
            .collect()
    };
    update_sorted(&mut hasher, nodes, PARALLEL_FINGERPRINT_MIN_RECORDS);

    let mut by_key: HashMap<EdgeKey<'_>, &Edge> = HashMap::with_capacity(pdg.edge_count());
    for index in pdg.edge_indices() {
        if let Some((source, target, edge)) = edge_record(pdg, index) {
            by_key.insert((source, target, &edge.edge_type), edge);
        }
    }
    let edge_count = by_key.len();
    let digest_edge =
        |((source, target, _), edge): (EdgeKey<'_>, &Edge)| edge_digest(source, target, edge, true);
    let edges = if edge_count >= PARALLEL_FINGERPRINT_MIN_RECORDS {
        let edges: Vec<_> = by_key.into_iter().collect();
        edges.into_par_iter().map(digest_edge).collect()
    } else {
        by_key.into_iter().map(digest_edge).collect()
    };
    update_sorted(&mut hasher, edges, PARALLEL_FINGERPRINT_MIN_RECORDS);
    (
        node_count,
        edge_count,
        hasher.finalize().to_hex().to_string(),
    )
}

#[cfg(test)]
#[path = "fingerprint_test.rs"]
mod tests;
