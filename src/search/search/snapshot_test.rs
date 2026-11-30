use super::*;
use crate::search::vector::write_mmap_embeddings;

#[test]
fn test_invalid_snapshot_keeps_previously_installed_nodes_and_vectors() {
    let mut incoming_nodes = super::super::tests::create_test_nodes();
    for node in &mut incoming_nodes {
        node.tfidf_embedding
            .resize(DEFAULT_EMBEDDING_DIMENSION, 0.0);
    }
    let mut old_node = incoming_nodes[0].clone();
    old_node.node_id = "retained-node".to_string();
    old_node.symbol_name = "retained_symbol".to_string();

    let mut incoming = SearchEngine::new();
    incoming.index_nodes(incoming_nodes);
    let snapshot = incoming.search_snapshot(2, 0, "incoming".to_string());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("embeddings.bin");
    write_mmap_embeddings(&path, &incoming.collect_embeddings()).unwrap();
    let mmap: Arc<dyn PersistedVectorRows> = Arc::new(MmapEmbeddingIndex::open(&path).unwrap());

    let mut installed = SearchEngine::new();
    installed.index_nodes(vec![old_node]);
    let expected = bincode::serialize(&installed.search_snapshot(1, 0, "original".into())).unwrap();
    let vectors = installed.collect_embeddings();

    let mut missing_row = snapshot.clone();
    missing_row.nodes[1].node_id = "missing".to_string();
    let mut bad_dictionary = snapshot;
    bad_dictionary.nodes[1].token_ids = vec![u32::MAX];
    for (invalid, expected_error) in [
        (missing_row, "snapshot missing 1 TF-IDF embedding record"),
        (bad_dictionary, "corrupt token dictionary"),
    ] {
        let err = installed
            .restore_from_search_snapshot(
                invalid,
                Arc::clone(&mmap),
                None,
                Vec::new(),
                None,
                None,
                None,
            )
            .unwrap_err();
        assert!(err.contains(expected_error), "{err}");
        let after =
            bincode::serialize(&installed.search_snapshot(1, 0, "original".into())).unwrap();
        assert_eq!(after, expected);
        assert_eq!(installed.collect_embeddings(), vectors);
        assert!(installed.validate_coherence().is_ok());
    }
}
