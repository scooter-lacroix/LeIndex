use super::*;
use crate::search::vector::{MmapEmbeddingIndex, write_mmap_embeddings};
use crate::storage::cas::blob::encode_blob;
use crate::storage::generation::migrate::encode_tfidf_payload;

fn open_tfidf(dir: &Path, entries: &[(u32, u32, f32)]) -> TfidfReader {
    let payload = encode_tfidf_payload(3, DEFAULT_EMBEDDING_DIMENSION as u32, entries);
    let path = dir.join("tfidf");
    std::fs::write(&path, encode_blob(&payload)).unwrap();
    TfidfReader::open(&path).unwrap()
}

#[test]
fn test_sparse_materialization_matches_dense_embedding_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let reader = open_tfidf(dir.path(), &[(0, 1, -0.25), (0, 767, 0.5), (2, 0, 0.75)]);
    let pdg_ids = ["first", "zero_between", "last", "zero_after"].map(str::to_owned);
    let order = ["last", "zero_between", "first", "zero_after"];
    let restored = dir.path().join("restored.bin");
    let expected = dir.path().join("expected.bin");

    write_sparse_tfidf_matrix(&reader, order.into_iter(), &pdg_ids, &restored).unwrap();
    let zeros = vec![0.0; DEFAULT_EMBEDDING_DIMENSION];
    let mut rows = vec![zeros; order.len()];
    rows[0][0] = 0.75;
    rows[2][1] = -0.25;
    rows[2][767] = 0.5;
    let dense: Vec<_> = order.into_iter().map(str::to_owned).zip(rows).collect();
    write_mmap_embeddings(&expected, &dense).unwrap();

    assert_eq!(
        std::fs::read(&restored).unwrap(),
        std::fs::read(expected).unwrap()
    );
    let index = MmapEmbeddingIndex::open(&restored).unwrap();
    assert_eq!(
        index.get_embedding("last").as_deref(),
        Some(dense[0].1.as_slice())
    );
    assert_eq!(
        index.get_embedding("zero_after").as_deref(),
        Some(dense[3].1.as_slice())
    );
}

#[test]
fn test_invalid_sparse_entry_cannot_publish_matrix() {
    let dir = tempfile::tempdir().unwrap();
    let pdg_ids = ["first", "second", "third"].map(str::to_owned);
    let invalid_entries: [&[(u32, u32, f32)]; 4] = [
        &[(3, 1, 0.25)],
        &[(0, DEFAULT_EMBEDDING_DIMENSION as u32, 0.25)],
        &[(1, 1, 0.25), (0, 1, 0.5)],
        &[(0, 1, 0.25), (0, 1, 0.5)],
    ];
    for entries in invalid_entries {
        let reader = open_tfidf(dir.path(), entries);
        let path = dir.path().join("restored.bin");
        assert!(
            write_sparse_tfidf_matrix(&reader, ["first"].into_iter(), &pdg_ids, &path).is_err()
        );
        assert!(!path.exists(), "unexpected publish for {entries:?}");
    }
}

#[test]
fn test_native_tfidf_scores_and_ties_match_dense_mmap() {
    use crate::search::search::PersistedVectorRows;
    use crate::storage::cas::CasStore;
    use crate::storage::generation::{
        GenerationWriter, lease::GenerationLease, manifest::ALL_LAYER_KINDS,
        read_generation_manifest,
    };
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let storage = dir.path().join("storage");
    let cas_dir = storage.join("cas");
    let cas = Arc::new(Mutex::new(CasStore::open(&cas_dir).unwrap()));
    let mut writer = GenerationWriter::new(&storage, Arc::clone(&cas));
    let payload = encode_tfidf_payload(
        4,
        DEFAULT_EMBEDDING_DIMENSION as u32,
        &[
            (0, 1, -0.25),
            (0, 767, 0.5),
            (2, 0, 0.75),
            (3, 1, -0.25),
            (3, 767, 0.5),
        ],
    );
    for layer in ALL_LAYER_KINDS {
        // Other layers are not opened by this vector-scoring unit test.
        let bytes = if layer == LayerKind::Tfidf {
            &payload[..]
        } else {
            b"unused"
        };
        writer.stage(layer, bytes).unwrap();
    }
    writer.publish(1).unwrap();
    let manifest = read_generation_manifest(&storage, 1).unwrap();
    let hash = manifest.layers[&LayerKind::Tfidf];
    let tfidf_path = cas.lock().unwrap().blob_path(&hash);
    let lease = Arc::new(GenerationLease::acquire(cas, &manifest).unwrap());
    let graph_ids = ["first", "zero", "last", "tie"].map(str::to_owned);
    let order = ["tie", "last", "zero", "first"];
    let dense_path = dir.path().join("dense.bin");
    write_sparse_tfidf_matrix(
        &TfidfReader::open(&tfidf_path).unwrap(),
        order.into_iter(),
        &graph_ids,
        &dense_path,
    )
    .unwrap();
    let dense = MmapEmbeddingIndex::open(&dense_path).unwrap();
    let native = SparseTfidfRows::new(
        TfidfReader::open(&tfidf_path).unwrap(),
        lease,
        &graph_ids,
        order.into_iter(),
    )
    .unwrap();

    let score_bits = |rows: Vec<(String, f32)>| {
        rows.into_iter()
            .map(|(id, score)| (id, score.to_bits()))
            .collect::<Vec<_>>()
    };
    let empty = [0.0; DEFAULT_EMBEDDING_DIMENSION];
    assert!(native.search(&empty, 10).is_empty());
    let mut query = empty;
    query[0] = 0.1;
    query[1] = -2.0;
    query[767] = 1.25;
    for top_k in [1, 2, 10] {
        assert_eq!(
            score_bits(native.search(&query, top_k)),
            score_bits(dense.search(&query, top_k))
        );
    }
    for id in order {
        let i = native.find_node_row(id).unwrap();
        assert_eq!(native.embedding(i), dense.get_embedding(id));
    }
    assert_eq!(CasStore::open(&cas_dir).unwrap().refcount(&hash), 1);
    drop(native);
    assert_eq!(CasStore::open(&cas_dir).unwrap().refcount(&hash), 0);
}
