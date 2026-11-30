use super::*;
use crate::graph::pdg::EdgeMetadata;

#[test]
fn test_serial_and_parallel_fingerprints_are_identical() {
    let mut graph = ProgramDependenceGraph::new();
    let mut previous = None;
    for i in 0..2500 {
        let current = graph.add_node(Node {
            id: format!("node_{i}"),
            name: format!("symbol_{i}"),
            file_path: "src/project.rs".into(),
            language: "rust".into(),
            node_type: NodeType::Function,
            byte_range: (i * 10, i * 10 + 5),
            complexity: (i % 11) as u32,
        });
        if let Some(previous) = previous {
            graph.add_edge(
                previous,
                current,
                Edge {
                    edge_type: EdgeType::Call,
                    metadata: EdgeMetadata {
                        call_count: Some(i),
                        ..EdgeMetadata::empty()
                    },
                },
            );
        }
        previous = Some(current);
    }

    let serial = resident_search_fingerprint(&graph, usize::MAX);
    let parallel = pdg_search_fingerprint(&graph);
    assert_eq!(serial, parallel);
    let (nodes, edges, persisted) = persisted_search_identity_from_graph(&graph);
    assert_eq!((nodes, edges), (2500, 2499));
    assert_eq!(persisted, serial);
}
