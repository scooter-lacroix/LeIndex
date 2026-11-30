//! Drive actual initialized clients during the three-client memory sample.

use super::{
    STARTUP_GRACE, WorkloadConfig, copy_fixture_source, kill_child, launch_mcp_process_with_env,
    sample_pids_for_duration,
};
use crate::report::PhaseReport;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Number of concurrent clients in the contention phase (§14 item 6).
const CONTENTION_CLIENTS: usize = 3;

/// Dwell time for the contention phase.
const CONTENTION_DWELL: Duration = Duration::from_secs(4);

// Both the baseline (2.0.x) and current inline MCP implementations use this version.
const MCP_VERSION: &str = "2024-11-05";

/// Run the `contention_3c_2p` phase: spawn 3 MCP clients on 2 fixture copies,
/// drive interleaved search queries, and capture combined RSS.
///
/// §14 item 6 + §13 scenario 1 require an active 3-client/2-project workload.
/// Clients 0-1 point at the primary fixture copy, client 2 points at a second
/// fixture copy (both derived from the canonical fixture).
pub(super) fn run_contention_phase(config: &WorkloadConfig) -> Result<PhaseReport> {
    if config.verbose {
        eprintln!(
            "memcheck: phase 'contention_3c_2p' starting ({} clients, 2 projects)",
            CONTENTION_CLIENTS
        );
    }

    // Create a second fixture copy for project B.
    let fixture_b = copy_fixture_source(&config.fixture)?;
    let fixture_b_path = fixture_b.path().to_path_buf();

    // Each client gets its own LEINDEX_HOME to avoid lock contention.
    let root = tempfile::tempdir().context("contention_3c_2p: create temp home root")?;
    let fixtures = [
        config.fixture.clone(),
        config.fixture.clone(),
        fixture_b_path.clone(),
    ];

    // Index both fixtures first so search queries have results.
    index_fixture(config, &config.fixture)?;
    index_fixture(config, &fixture_b_path)?;
    let mut clients = launch_clients(config, root.path())?;
    std::thread::sleep(STARTUP_GRACE);

    // Verify all 3 clients are alive.
    let pids: Vec<u32> = clients.children.iter().map(|c| c.id()).collect();
    for (i, pid) in pids.iter().enumerate() {
        if std::fs::read_to_string(format!("/proc/{}/stat", pid)).is_err() {
            anyhow::bail!(
                "contention_3c_2p: client {} (pid {}) died during startup",
                i,
                pid
            );
        }
    }

    clients.start_drives(&fixtures)?;
    let measured = sample_pids_for_duration(
        &pids,
        "contention_3c_2p",
        CONTENTION_DWELL,
        config.sample_interval,
    );
    // Prefer a concrete protocol error over a sampling error if a rejected
    // client dropped its stdin and exited during the dwell.
    let completed = clients.finish_drives()?;
    let report = measured?;
    drop(clients);

    if config.verbose {
        eprintln!(
            "memcheck: phase 'contention_3c_2p' complete — combined rss_max: {} KiB ({} clients, searches per client: {:?}), samples: {}",
            report.rss_max_kib, CONTENTION_CLIENTS, completed, report.sample_count
        );
    }
    Ok(report)
}

fn index_fixture(config: &WorkloadConfig, fixture: &Path) -> Result<()> {
    // Capture the command output, so a failed index is diagnosable.
    let output = Command::new(&config.binary)
        .arg("index")
        .arg(fixture)
        .current_dir(fixture)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| {
            format!(
                "contention_3c_2p: failed to index fixture {}",
                fixture.display()
            )
        })?;
    ensure!(
        output.status.success(),
        "contention_3c_2p: index command failed for {} (status {:?})\n\
         --- stdout ---\n{}\n\
         --- stderr ---\n{}",
        fixture.display(),
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    Ok(())
}

fn launch_clients(config: &WorkloadConfig, root: &Path) -> Result<Clients> {
    let mut clients = Clients::default();
    for i in 0..CONTENTION_CLIENTS {
        let home = root.join(format!("home-{i}"));
        std::fs::create_dir_all(&home)
            .with_context(|| format!("contention_3c_2p: create {}", home.display()))?;
        let home_str = home
            .to_str()
            .context("contention_3c_2p: non-UTF8 temp home path")?;
        let child = launch_mcp_process_with_env(config, &[("LEINDEX_HOME", home_str)])
            .with_context(|| format!("contention_3c_2p: failed to spawn client {i}"))?;
        clients.children.push(child);
    }
    Ok(clients)
}

/// Own every spawned process, including failures partway through startup or
/// while a request thread is waiting for a reply.
#[derive(Default)]
struct Clients {
    children: Vec<Child>,
    drives: Vec<JoinHandle<Result<usize>>>,
    stop: Arc<AtomicBool>,
}

impl Clients {
    fn start_drives(&mut self, fixtures: &[PathBuf]) -> Result<()> {
        for (idx, (child, fixture)) in self.children.iter_mut().zip(fixtures).enumerate() {
            let fixture = fixture
                .to_str()
                .context("contention_3c_2p: non-UTF8 fixture path")?
                .to_owned();
            let mut stdin = child.stdin.take().context("missing MCP stdin pipe")?;
            let mut stdout =
                BufReader::new(child.stdout.take().context("missing MCP stdout pipe")?);
            let stop = self.stop.clone();
            let drive = std::thread::Builder::new()
                .name(format!("memcheck-mcp-{idx}"))
                .spawn(move || drive_client(&mut stdin, &mut stdout, &fixture, &stop))
                .with_context(|| format!("start contention MCP client {idx} driver"))?;
            self.drives.push(drive);
        }
        Ok(())
    }

    fn finish_drives(&mut self) -> Result<Vec<usize>> {
        self.stop.store(true, Ordering::Release);
        // The measured dwell remains four seconds. Bound only the observer's
        // subsequent wait for a pending reply: a broken child must not block
        // cleanup forever after sampling. A late reply cannot qualify a client
        // that completed no searches during the dwell.
        let deadline = Instant::now() + Duration::from_secs(30);
        self.drives
            .drain(..)
            .enumerate()
            .map(|(idx, drive)| {
                while !drive.is_finished() {
                    ensure!(
                        Instant::now() < deadline,
                        "contention MCP client {idx}: timed out waiting for request driver"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                let completed = drive
                    .join()
                    .map_err(|_| anyhow::anyhow!("contention MCP client {idx}: driver panicked"))?
                    .with_context(|| format!("contention MCP client {idx}"))?;
                ensure!(
                    completed > 0,
                    "contention MCP client {idx}: no successful searches before sampling ended"
                );
                Ok(completed)
            })
            .collect()
    }
}

impl Drop for Clients {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for child in self.children.drain(..) {
            kill_child(child);
        }
    }
}

fn write_message(writer: &mut impl Write, message: &Value) -> Result<()> {
    serde_json::to_writer(&mut *writer, message).context("serialize MCP message")?;
    writer.write_all(b"\n").context("write MCP newline")?;
    writer.flush().context("flush MCP request")
}

fn read_response(reader: &mut impl BufRead, expected_id: u64) -> Result<Value> {
    let mut line = String::new();
    ensure!(
        reader.read_line(&mut line).context("read MCP response")? != 0,
        "MCP response {expected_id}: stdout closed"
    );
    let message: Value = serde_json::from_str(&line).context("decode MCP response")?;
    ensure!(
        message.get("jsonrpc").and_then(Value::as_str) == Some("2.0"),
        "MCP response {expected_id}: missing or invalid JSON-RPC version"
    );
    ensure!(
        message.get("id").and_then(Value::as_u64) == Some(expected_id),
        "MCP response {expected_id}: missing or mismatched id (got {})",
        message.get("id").unwrap_or(&Value::Null)
    );
    ensure!(
        message.get("error").is_none(),
        "MCP response {expected_id}: RPC error: {}",
        message["error"]
    );
    let result = message
        .get("result")
        .context("MCP response missing result")?;
    ensure!(
        result.is_object(),
        "MCP response {expected_id}: result must be an object"
    );
    ensure!(
        !result
            .get("isError")
            .is_some_and(|failure| failure.as_bool() != Some(false)),
        "MCP response {expected_id}: tool error: {result}"
    );
    Ok(message)
}

fn initialize(writer: &mut impl Write, reader: &mut impl BufRead) -> Result<()> {
    write_message(
        writer,
        &json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
            "protocolVersion": MCP_VERSION, "capabilities": {},
            "clientInfo": {"name": "leindex-memcheck", "version": env!("CARGO_PKG_VERSION")}
        }}),
    )?;
    let response = read_response(reader, 1)?;
    ensure!(
        response["result"]["protocolVersion"].as_str() == Some(MCP_VERSION),
        "MCP initialize response did not negotiate {MCP_VERSION}"
    );
    write_message(
        writer,
        &json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
    )
}

fn drive_client(
    writer: &mut impl Write,
    reader: &mut impl BufRead,
    fixture: &str,
    stop: &AtomicBool,
) -> Result<usize> {
    initialize(writer, reader).context("MCP initialize handshake")?;
    let mut completed = 0;
    let mut id = 2;
    while !stop.load(Ordering::Acquire) {
        write_message(
            writer,
            &json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{
                "name":"leindex_search", "arguments":{
                    "query":"how does this project work", "project_path":fixture
                }
            }}),
        )?;
        let response = read_response(reader, id)?;
        ensure!(
            contains_fixture_hit(&response["result"]["content"], fixture),
            "MCP search response {id} did not return an indexed result from the requested fixture"
        );
        if stop.load(Ordering::Acquire) {
            break;
        }
        completed += 1;
        id += 1;
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(completed)
}

/// Stdio returns rendered text, not raw search rows. Require a numbered
/// result whose absolute path is inside the requested seeded fixture. This
/// accepts legitimate lexical results without a model, but not an empty
/// result, generic notice, or hits from a different project.
fn contains_fixture_hit(content: &Value, fixture: &str) -> bool {
    let Some(content) = content.as_array() else {
        return false;
    };
    content
        .iter()
        .filter_map(|item| item["text"].as_str())
        .any(|text| {
            text.lines().any(|line| {
                line.trim_start()
                    .split_once(". ")
                    .is_some_and(|(rank, hit)| {
                        rank.parse::<usize>().is_ok()
                            && hit
                                .strip_prefix(fixture)
                                .is_some_and(|suffix| suffix.starts_with('/'))
                    })
            })
        })
}

#[cfg(test)]
#[path = "contention_test.rs"]
mod tests;
