//! Vector index implementations (mmap-backed and in-memory).

use std::sync::Arc;

use super::*;
use crate::search::vector::MmapEmbeddingIndex;

// ============================================================================
// VECTOR INDEX IMPLEMENTATION
// ============================================================================

/// Read-only base rows in a persisted vector space. The mutable delta and
/// tombstone overlay apply identically to dense and native sparse storage.
pub(crate) trait PersistedVectorRows: std::fmt::Debug + Send + Sync {
    #[cfg(feature = "storage")]
    fn len(&self) -> usize;
    fn dimension(&self) -> u32;
    #[cfg(feature = "storage")]
    fn find_node_row(&self, node_id: &str) -> Option<u32>;
    fn search(&self, query: &[f32], top_k: usize) -> Vec<(String, f32)>;
    fn similarity(&self, row: u32, query: &[f32]) -> Option<f32>;
    fn embedding(&self, row: u32) -> Option<Vec<f32>>;
}

impl PersistedVectorRows for MmapEmbeddingIndex {
    #[cfg(feature = "storage")]
    fn len(&self) -> usize {
        self.len()
    }

    fn dimension(&self) -> u32 {
        self.dimension()
    }

    #[cfg(feature = "storage")]
    fn find_node_row(&self, node_id: &str) -> Option<u32> {
        self.find_node_row(node_id)
    }

    fn search(&self, query: &[f32], top_k: usize) -> Vec<(String, f32)> {
        self.search(query, top_k)
    }

    fn similarity(&self, row: u32, query: &[f32]) -> Option<f32> {
        self.embedding_slice_by_index(row)
            .filter(|embedding| embedding.len() == query.len())
            .map(|embedding| crate::search::vector::cosine_similarity(query, embedding))
    }

    fn embedding(&self, row: u32) -> Option<Vec<f32>> {
        self.get_embedding_by_row(row)
    }
}

/// Read-mostly TF-IDF vector index backed by a persisted mmap file.
///
/// The base rows stay outside the Rust heap. Mutations are kept in a small
/// owned delta and base rows are hidden with tombstones until the next index
/// publication compacts a new mmap generation.
#[derive(Debug)]
pub struct MmapVectorIndex {
    base: Option<Arc<dyn PersistedVectorRows>>,
    dimension: usize,
    rows: HashMap<String, u32>,
    delta: HashMap<String, Vec<f32>>,
    tombstones: HashSet<String>,
}

impl MmapVectorIndex {
    /// Rebuild an mmap-backed index from persisted embeddings + node ids.
    ///
    /// Cli-only: consumed by the snapshot hydration path in `src/cli/`, so
    /// gated behind the `cli` feature (dead code under `--features onnx`
    /// without `cli`).
    #[cfg(feature = "storage")]
    pub(super) fn from_snapshot(
        base: Arc<MmapEmbeddingIndex>,
        node_ids: &[String],
    ) -> Result<Self, String> {
        Self::from_rows(base, node_ids)
    }

    #[cfg(feature = "storage")]
    pub(super) fn from_rows(
        base: Arc<dyn PersistedVectorRows>,
        node_ids: &[String],
    ) -> Result<Self, String> {
        let mut rows = HashMap::with_capacity(node_ids.len());
        for node_id in node_ids {
            if let Some(row) = base.find_node_row(node_id) {
                rows.insert(node_id.clone(), row);
            } else {
                return Err(format!("mmap has no row for snapshot node '{}'", node_id));
            }
        }
        Ok(Self {
            dimension: base.dimension() as usize,
            base: Some(base),
            rows,
            delta: HashMap::new(),
            tombstones: HashSet::new(),
        })
    }

    fn len(&self) -> usize {
        if self.base.is_none() {
            return self.delta.len();
        }
        self.rows
            .len()
            .saturating_sub(self.tombstones.len())
            .saturating_add(self.delta.len())
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn dimension(&self) -> usize {
        self.dimension
    }

    fn search(&self, query: &[f32], top_k: usize) -> Vec<(String, f32)> {
        if query.len() != self.dimension() || self.base.is_none() && self.delta.is_empty() {
            return Vec::new();
        }
        let mut results = if let Some(base) = &self.base {
            base.search(
                query,
                top_k
                    .saturating_add(self.tombstones.len())
                    .saturating_add(self.delta.len()),
            )
            .into_iter()
            .filter(|(id, _)| self.rows.contains_key(id) && !self.tombstones.contains(id))
            .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for (node_id, vector) in &self.delta {
            if vector.len() == query.len() {
                results.push((
                    node_id.clone(),
                    crate::search::vector::cosine_similarity(query, vector),
                ));
            }
        }
        results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(top_k);
        results
    }

    fn insert(&mut self, node_id: String, vector: Vec<f32>) -> Result<(), VectorIndexError> {
        if vector.len() != self.dimension() {
            return Err(VectorIndexError::InsertionFailed(format!(
                "dimension mismatch: expected {}, got {}",
                self.dimension(),
                vector.len()
            )));
        }
        if self.rows.contains_key(&node_id) {
            self.tombstones.insert(node_id.clone());
        }
        self.delta.insert(node_id, vector);
        Ok(())
    }

    fn clear(&mut self) {
        self.delta.clear();
        self.tombstones.clear();
        // No future query can reach the old rows after clear. Drop their
        // mapping (and a native reader's generation pin) immediately.
        self.base = None;
        self.rows.clear();
    }

    fn remove(&mut self, node_id: &str) -> bool {
        let removed_delta = self.delta.remove(node_id).is_some();
        let removed_base = self.base.is_some()
            && self.rows.contains_key(node_id)
            && self.tombstones.insert(node_id.into());
        removed_delta || removed_base
    }

    fn estimated_memory_bytes(&self) -> usize {
        self.rows.keys().map(String::len).sum::<usize>()
            + self
                .delta
                .iter()
                .map(|(id, vector)| id.len() + vector.len() * std::mem::size_of::<f32>())
                .sum::<usize>()
            + self.tombstones.iter().map(String::len).sum::<usize>()
            + std::mem::size_of::<Self>()
    }

    fn similarity(&self, node_id: &str, query: &[f32]) -> Option<f32> {
        if let Some(vector) = self.delta.get(node_id) {
            return (vector.len() == query.len())
                .then(|| crate::search::vector::cosine_similarity(query, vector));
        }
        if self.tombstones.contains(node_id) {
            return None;
        }
        let row = self.rows.get(node_id).copied()?;
        self.base.as_ref()?.similarity(row, query)
    }

    fn embedding(&self, node_id: &str) -> Option<Vec<f32>> {
        if let Some(vector) = self.delta.get(node_id) {
            return Some(vector.clone());
        }
        if self.tombstones.contains(node_id) {
            return None;
        }
        let row = self.rows.get(node_id).copied()?;
        self.base.as_ref()?.embedding(row)
    }

    /// Enumerate all `(id, embedding)` rows in base-row order for persistence.
    ///
    /// Used by `SearchEngine::collect_fragment_embeddings` (Task 5): the
    /// fragment index is read-only mmap-backed at hydration, so every live row
    /// maps 1:1 to a base row. If Task 7 wires fragment mutations (delta /
    /// tombstones), this must mirror them the way `search` does.
    pub(crate) fn entries(&self) -> Vec<(String, Vec<f32>)> {
        let Some(base) = &self.base else {
            return self
                .delta
                .iter()
                .map(|(id, vector)| (id.clone(), vector.clone()))
                .collect();
        };
        self.rows
            .iter()
            .filter(|(id, _)| !self.tombstones.contains(*id))
            .filter_map(|(id, row)| {
                base.embedding(*row)
                    .map(|embedding| (id.clone(), embedding))
            })
            .collect()
    }
}

/// Vector index implementation
///
/// Enum that wraps either the brute-force VectorIndex or the HNSW-based HNSWIndex.
/// This allows switching between implementations at runtime.
pub enum VectorIndexImpl {
    /// Brute-force vector index (exact search)
    BruteForce(VectorIndex),

    /// Mmap-backed base rows with a bounded owned delta overlay.
    Mmap(MmapVectorIndex),

    /// HNSW-based approximate nearest neighbor index
    HNSW(Box<HNSWIndex>),
    /// INT8 quantized HNSW-based approximate nearest neighbor index
    HNSWQuantized(Box<Int8HnswIndex>),
}

impl VectorIndexImpl {
    /// Get the number of vectors in the index
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::BruteForce(idx) => idx.len(),
            Self::Mmap(idx) => idx.len(),
            Self::HNSW(idx) => idx.len(),
            Self::HNSWQuantized(idx) => idx.len(),
        }
    }

    /// Check if the index is empty
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::BruteForce(idx) => idx.is_empty(),
            Self::Mmap(idx) => idx.is_empty(),
            Self::HNSW(idx) => idx.is_empty(),
            Self::HNSWQuantized(idx) => idx.is_empty(),
        }
    }

    /// Get the embedding dimension
    #[must_use]
    pub fn dimension(&self) -> usize {
        match self {
            Self::BruteForce(idx) => idx.dimension(),
            Self::Mmap(idx) => idx.dimension(),
            Self::HNSW(idx) => idx.dimension(),
            Self::HNSWQuantized(idx) => idx.dimension(),
        }
    }

    /// Search for similar vectors
    pub fn search(&self, query: &[f32], top_k: usize) -> Vec<(String, f32)> {
        match self {
            Self::BruteForce(idx) => idx.search(query, top_k),
            Self::Mmap(idx) => idx.search(query, top_k),
            Self::HNSW(idx) => idx.search(query, top_k),
            Self::HNSWQuantized(idx) => idx.search(query, top_k),
        }
    }

    /// Insert a vector into the index
    pub fn insert(&mut self, node_id: String, vector: Vec<f32>) -> Result<(), VectorIndexError> {
        match self {
            Self::BruteForce(idx) => idx
                .insert(node_id, vector)
                .map_err(|e| VectorIndexError::InsertionFailed(e.to_string())),
            Self::Mmap(idx) => idx.insert(node_id, vector),
            Self::HNSW(idx) => idx
                .insert(node_id, vector)
                .map_err(|e| VectorIndexError::InsertionFailed(e.to_string())),
            Self::HNSWQuantized(idx) => idx
                .insert(node_id, vector)
                .map_err(|e| VectorIndexError::InsertionFailed(e.to_string())),
        }
    }

    /// Clear all vectors from the index
    pub fn clear(&mut self) {
        match self {
            Self::BruteForce(idx) => idx.clear(),
            Self::Mmap(idx) => idx.clear(),
            Self::HNSW(idx) => idx.clear(),
            Self::HNSWQuantized(idx) => idx.clear(),
        }
    }

    /// Remove a vector from the index by node ID.
    ///
    /// Returns `true` if the node was found and removed, `false` otherwise.
    /// For HNSW indexes, removal is lazy (marks as deleted); use `rebuild()` to reclaim memory.
    pub fn remove(&mut self, node_id: &str) -> bool {
        match self {
            Self::BruteForce(idx) => idx.remove(node_id),
            Self::Mmap(idx) => idx.remove(node_id),
            Self::HNSW(idx) => idx.remove(node_id),
            Self::HNSWQuantized(idx) => idx.remove(node_id),
        }
    }

    /// Return a cosine score without materializing mmap-backed rows.
    pub(super) fn similarity(&self, node_id: &str, query: &[f32]) -> Option<f32> {
        match self {
            Self::Mmap(index) => index.similarity(node_id, query),
            Self::BruteForce(index) => index
                .get(node_id)
                .filter(|embedding| embedding.len() == query.len())
                .map(|embedding| crate::search::vector::cosine_similarity(query, embedding)),
            Self::HNSW(_) | Self::HNSWQuantized(_) => self
                .embedding(node_id)
                .filter(|embedding| embedding.len() == query.len())
                .map(|embedding| crate::search::vector::cosine_similarity(query, &embedding)),
        }
    }

    /// Return an owned vector for persistence or compatibility callers.
    pub fn embedding(&self, node_id: &str) -> Option<Vec<f32>> {
        match self {
            Self::BruteForce(idx) => idx.get(node_id).cloned(),
            Self::Mmap(idx) => idx.embedding(node_id),
            Self::HNSW(idx) => idx.get(node_id).cloned(),
            Self::HNSWQuantized(_) => None,
        }
    }

    /// Check if HNSW is enabled
    #[must_use]
    pub fn is_hnsw_enabled(&self) -> bool {
        matches!(self, Self::HNSW(_) | Self::HNSWQuantized(_))
    }

    /// Get estimated memory usage in bytes
    #[must_use]
    pub fn estimated_memory_bytes(&self) -> usize {
        match self {
            Self::BruteForce(idx) => (*idx).estimated_memory_bytes(),
            Self::Mmap(idx) => idx.estimated_memory_bytes(),
            Self::HNSW(idx) => (*idx).estimated_memory_bytes(),
            Self::HNSWQuantized(idx) => (*idx).estimated_memory_bytes(),
        }
    }
}

/// Vector index errors
#[derive(Debug, thiserror::Error)]
pub enum VectorIndexError {
    /// Failed to insert a vector into the index
    #[error("Insertion failed: {0}")]
    InsertionFailed(String),

    /// General index operation failure
    #[error("Index operation failed: {0}")]
    IndexOperationFailed(String),
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "storage")]
    use super::*;
    #[cfg(feature = "storage")]
    use crate::search::vector::write_mmap_embeddings;

    /// CR-F8 (pr32 plan): after `clear()`, removing a pre-clear ID must not
    /// insert a tombstone and must return `false`.
    #[cfg(feature = "storage")]
    #[test]
    fn test_remove_after_clear_returns_false() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("embeddings.bin");
        write_mmap_embeddings(
            &path,
            &[
                ("a".to_string(), vec![1.0, 0.0]),
                ("b".to_string(), vec![0.0, 1.0]),
            ],
        )
        .unwrap();
        let base = Arc::new(MmapEmbeddingIndex::open(&path).unwrap());
        let mut idx =
            MmapVectorIndex::from_snapshot(base, &["a".to_string(), "b".to_string()]).unwrap();

        idx.clear();
        assert!(!idx.remove("a"), "remove after clear must return false");
        assert!(!idx.remove("b"), "remove after clear must return false");
    }

    #[cfg(feature = "storage")]
    #[test]
    fn clear_releases_persisted_rows_but_preserves_delta_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("embeddings.bin");
        write_mmap_embeddings(&path, &[("old".to_string(), vec![1.0, 0.0])]).unwrap();
        let base = Arc::new(MmapEmbeddingIndex::open(&path).unwrap());
        let weak = Arc::downgrade(&base);
        let mut index = MmapVectorIndex::from_snapshot(base, &["old".to_string()]).unwrap();

        assert!(weak.upgrade().is_some());
        index.clear();
        assert!(weak.upgrade().is_none());
        assert_eq!(index.dimension(), 2);
        assert!(index.embedding("old").is_none());
        assert!(index.insert("wrong".to_string(), vec![1.0]).is_err());
        index.insert("new".to_string(), vec![0.0, 1.0]).unwrap();
        assert_eq!(index.search(&[0.0, 1.0], 1), vec![("new".to_string(), 1.0)]);
    }

    /// CR-F8: tombstone set stays empty after clearing + removing pre-clear IDs.
    #[cfg(feature = "storage")]
    #[test]
    fn test_remove_after_clear_no_tombstone_growth() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("embeddings.bin");
        write_mmap_embeddings(
            &path,
            &[
                ("a".to_string(), vec![1.0, 0.0]),
                ("b".to_string(), vec![0.0, 1.0]),
                ("c".to_string(), vec![0.5, 0.5]),
            ],
        )
        .unwrap();
        let base = Arc::new(MmapEmbeddingIndex::open(&path).unwrap());
        let mut idx = MmapVectorIndex::from_snapshot(
            base,
            &["a".to_string(), "b".to_string(), "c".to_string()],
        )
        .unwrap();

        idx.clear();
        let _ = idx.remove("a");
        let _ = idx.remove("b");
        assert!(
            idx.tombstones.is_empty(),
            "no tombstones may be created for pre-clear IDs after clear"
        );
    }
}
