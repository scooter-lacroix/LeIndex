//! Native sparse rows for a leased TF-IDF generation. Legacy dense mmaps
//! and all neural/fragment backends keep their existing representations.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use super::DEFAULT_EMBEDDING_DIMENSION;
use crate::search::vector::cosine_similarity;
use crate::storage::generation::{TfidfReader, lease::GenerationLease};

pub(crate) struct SparseTfidfRows {
    reader: TfidfReader,
    rows: Vec<(String, Range<usize>)>,
    by_id: HashMap<String, u32>,
    _lease: Arc<GenerationLease>,
}

impl std::fmt::Debug for SparseTfidfRows {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("SparseTfidfRows")
            .field("rows", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl SparseTfidfRows {
    /// The sparse matrix is keyed by PDG node ordinal. Snapshot row order is
    /// authoritative for tied scores; match that order, including zero rows.
    pub(crate) fn new<'a>(
        reader: TfidfReader,
        lease: Arc<GenerationLease>,
        graph_ids: &[String],
        snapshot_ids: impl ExactSizeIterator<Item = &'a str>,
    ) -> Result<Self, String> {
        if reader.num_terms() != DEFAULT_EMBEDDING_DIMENSION || snapshot_ids.len() == 0 {
            return Err("unsupported TF-IDF embedding dimensions or empty snapshot".into());
        }
        let ranges = tfidf_doc_ranges(&reader, graph_ids.len())?;
        let graph_by_id: HashMap<&str, usize> = graph_ids
            .iter()
            .enumerate()
            .map(|(ordinal, id)| (id.as_str(), ordinal))
            .collect();

        let mut rows = Vec::with_capacity(snapshot_ids.len());
        let mut by_id = HashMap::with_capacity(snapshot_ids.len());
        for (row, id) in snapshot_ids.enumerate() {
            let ordinal = graph_by_id
                .get(id)
                .ok_or_else(|| format!("snapshot node {id} is not in the Pdg layer"))?;
            let row = u32::try_from(row).map_err(|_| "TF-IDF snapshot row count overflows u32")?;
            if by_id.insert(id.to_owned(), row).is_some() {
                return Err(format!("duplicate TF-IDF snapshot node {id}"));
            }
            rows.push((id.to_owned(), ranges[*ordinal].clone()));
        }
        Ok(Self {
            reader,
            rows,
            by_id,
            _lease: lease,
        })
    }

    fn fill_row(&self, range: Range<usize>, row: &mut [f32]) {
        row.fill(0.0);
        for entry in self.reader.entries_in_range(range) {
            row[entry.term_id as usize] = entry.value;
        }
    }
}

impl super::PersistedVectorRows for SparseTfidfRows {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn dimension(&self) -> u32 {
        DEFAULT_EMBEDDING_DIMENSION as u32
    }

    fn find_node_row(&self, id: &str) -> Option<u32> {
        self.by_id.get(id).copied()
    }

    fn search(&self, query: &[f32], top_k: usize) -> Vec<(String, f32)> {
        if query.len() != DEFAULT_EMBEDDING_DIMENSION {
            return Vec::new();
        }
        let query_norm: f32 = query.iter().map(|value| value * value).sum::<f32>().sqrt();
        if query_norm < 1e-9 {
            return Vec::new();
        }

        // Reuse a single dense row for arithmetic, never a dense matrix. This
        // preserves the exact legacy sum order (including signed zeros and
        // non-finite inputs) and ranking for tied scores.
        let mut row = [0.0; DEFAULT_EMBEDDING_DIMENSION];
        let mut results: Vec<_> = self
            .rows
            .iter()
            .filter_map(|(id, range)| {
                self.fill_row(range.clone(), &mut row);
                let score =
                    crate::search::vector::cosine_against_nonzero_row(query, query_norm, &row)?;
                Some((id.as_str(), score))
            })
            .collect();
        results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(top_k);
        results
            .into_iter()
            .map(|(id, score)| (id.to_owned(), score))
            .collect()
    }

    fn similarity(&self, row: u32, query: &[f32]) -> Option<f32> {
        if query.len() != DEFAULT_EMBEDDING_DIMENSION {
            return None;
        }
        let (_, range) = self.rows.get(row as usize)?;
        let mut values = [0.0; DEFAULT_EMBEDDING_DIMENSION];
        self.fill_row(range.clone(), &mut values);
        Some(cosine_similarity(query, &values))
    }

    fn embedding(&self, row: u32) -> Option<Vec<f32>> {
        let (_, range) = self.rows.get(row as usize)?;
        let mut values = vec![0.0; DEFAULT_EMBEDDING_DIMENSION];
        self.fill_row(range.clone(), &mut values);
        Some(values)
    }
}

/// Index sorted sparse rows without copying values. Empty documents get an
/// empty range, including PDG nodes beyond the last stored document.
pub(crate) fn tfidf_doc_ranges(
    tfidf: &TfidfReader,
    nodes: usize,
) -> Result<Vec<Range<usize>>, String> {
    if tfidf.num_docs() > nodes {
        return Err("Tfidf layer references more documents than the Pdg layer".into());
    }
    let mut ranges = vec![0..0; nodes];
    let mut previous = None;
    for (index, entry) in tfidf.entries().enumerate() {
        let doc = entry.doc_id as usize;
        let term = entry.term_id as usize;
        if doc >= tfidf.num_docs() || term >= tfidf.num_terms() {
            return Err(format!(
                "Tfidf entry ({doc}, {term}) is outside the declared matrix"
            ));
        }
        if previous.is_some_and(|prev| prev >= (doc, term)) {
            return Err("Tfidf entries must be strictly ordered by document and term".into());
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
