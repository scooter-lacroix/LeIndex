use super::*;
use std::io::Cursor;

#[test]
fn test_initialize_writes_valid_request_and_notification() {
    let mut written = Vec::new();
    let mut reply = Cursor::new(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2024-11-05\"}}\n",
    );
    initialize(&mut written, &mut reply).unwrap();
    let messages: Vec<Value> = std::str::from_utf8(&written)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        messages,
        [
            json!({"jsonrpc":"2.0", "id":1, "method":"initialize",
                   "params":{"protocolVersion":"2024-11-05", "capabilities":{},
                             "clientInfo":{"name":"leindex-memcheck",
                                           "version":env!("CARGO_PKG_VERSION")}}}),
            json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
        ]
    );
}

#[test]
fn test_initialize_failure_never_writes_initialized_notification() {
    let mut written = Vec::new();
    let mut reply = Cursor::new(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"message\":\"failed\"}}\n",
    );
    let error = initialize(&mut written, &mut reply).unwrap_err();
    assert!(error.to_string().contains("RPC error"));
    assert_eq!(std::str::from_utf8(&written).unwrap().lines().count(), 1);
}

#[test]
fn test_read_response_rejects_malformed_missing_mismatched_and_error_replies() {
    for (line, expected) in [
        ("", "stdout closed"),
        ("{bad-json}\n", "decode MCP response"),
        ("{\"id\":2,\"result\":{}}\n", "JSON-RPC version"),
        (
            "{\"jsonrpc\":\"2.0\",\"result\":{}}\n",
            "missing or mismatched id",
        ),
        (
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{}}\n",
            "missing or mismatched id",
        ),
        ("{\"jsonrpc\":\"2.0\",\"id\":2}\n", "missing result"),
        (
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"message\":\"not initialized\"}}\n",
            "RPC error",
        ),
        (
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"isError\":true}}\n",
            "tool error",
        ),
    ] {
        let failure = read_response(&mut Cursor::new(line), 2).unwrap_err();
        assert!(failure.to_string().contains(expected), "{failure:#}");
    }
}

#[test]
fn test_read_response_accepts_success_with_matching_id() {
    let mut reader = Cursor::new(
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"isError\":false,\"content\":[]}}\n",
    );
    assert!(read_response(&mut reader, 2).is_ok());
}

#[test]
fn test_drive_rejects_tool_error_and_serializes_project_path() {
    let path = r#"/work/fixture "quotes"\example"#;
    let mut replies = Cursor::new(concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2024-11-05\"}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"isError\":true,\"content\":[]}}\n",
    ));
    let mut written = Vec::new();
    let stopped = AtomicBool::new(false);
    let error = drive_client(&mut written, &mut replies, path, &stopped).unwrap_err();
    assert!(error.to_string().contains("tool error"), "{error:#}");
    let request = std::str::from_utf8(&written)
        .unwrap()
        .lines()
        .nth(2)
        .unwrap();
    let request: Value = serde_json::from_str(request).unwrap();
    assert_eq!(request["id"], 2);
    assert_eq!(request["params"]["name"], "leindex_search");
    assert_eq!(request["params"]["arguments"]["project_path"], path);
}

#[test]
fn test_finish_rejects_client_without_successful_searches() {
    let mut clients = Clients::default();
    clients.drives.push(std::thread::spawn(|| Ok(0)));
    let error = clients.finish_drives().unwrap_err();
    assert!(
        error.to_string().contains("no successful searches"),
        "{error:#}"
    );
}

#[test]
fn test_search_validation_requires_numbered_hit_in_requested_fixture() {
    let fixture = "/tmp/seeded-repo";
    for text in [
        "No results for: how does this project work",
        "Project /tmp/seeded-repo not indexed",
        "  1. /tmp/seeded-repo-alternate/src/lib.rs :: foo",
        "See /tmp/seeded-repo/src/lib.rs for details",
    ] {
        assert!(!contains_fixture_hit(
            &json!([{"type":"text", "text":text}]),
            fixture
        ));
    }
    assert!(!contains_fixture_hit(&json!([]), fixture));
    let hits = json!([{"type":"text", "text":"Search: project (1 result)\n  1. /tmp/seeded-repo/src/lib.rs :: foo"}]);
    assert!(contains_fixture_hit(&hits, fixture));
}
