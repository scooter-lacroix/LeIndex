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
