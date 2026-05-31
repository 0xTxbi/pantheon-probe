use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_pantheon-probe")
}

fn temp_home(name: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after unix epoch")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "pantheon-probe-{name}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(path.join(".pantheon-probe").join("runs"))
        .expect("test storage should be created");
    path
}

fn run_command(home: &Path, args: &[&str]) -> Output {
    Command::new(binary())
        .env("PANTHEON_PROBE_HOME", home)
        .args(args)
        .output()
        .expect("command should run")
}

fn assert_success(output: Output) -> String {
    if !output.status.success() {
        panic!(
            "command failed\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    String::from_utf8(output.stdout).expect("stdout should be utf8")
}

fn write_fixture_run(
    home: &Path,
    created_at_unix_ms: u128,
    ping_avg_ms: f64,
    packet_loss_pct: f64,
    dns_ms: f64,
    download_mbps: f64,
    upload_mbps: f64,
) -> String {
    let id = format!("{created_at_unix_ms}-example-com");
    let report = format!(
        r#"{{
  "id": "{id}",
  "target": "example.com",
  "report": {{
    "target": "example.com",
    "profile": "standard",
    "bandwidth_provider": "cloudflare",
    "samples": 5,
    "created_at_unix_ms": {created_at_unix_ms},
    "ping": {{
      "value": {{
        "sent": 5,
        "received": 5,
        "packet_loss_pct": {packet_loss_pct},
        "min_ms": 10.0,
        "avg_ms": {ping_avg_ms},
        "median_ms": {ping_avg_ms},
        "p95_ms": 18.0,
        "max_ms": 20.0,
        "stddev_ms": 2.0,
        "jitter_ms": 1.0,
        "samples_ms": [10.0, 11.0, 12.0, 13.0, 14.0]
      }},
      "error": null
    }},
    "dns": {{
      "value": {{
        "resolution_time_ms": {dns_ms},
        "addresses": ["93.184.216.34"]
      }},
      "error": null
    }},
    "bandwidth": {{
      "value": {{
        "provider": "cloudflare",
        "endpoint": "global",
        "endpoint_latency_ms": 30.0,
        "endpoint_candidates": [],
        "download_mbps": {download_mbps},
        "upload_mbps": {upload_mbps},
        "download": {{
          "min": {download_mbps},
          "mean": {download_mbps},
          "median": {download_mbps},
          "p95": {download_mbps},
          "max": {download_mbps},
          "stddev": 0.0
        }},
        "upload": {{
          "min": {upload_mbps},
          "mean": {upload_mbps},
          "median": {upload_mbps},
          "p95": {upload_mbps},
          "max": {upload_mbps},
          "stddev": 0.0
        }},
        "download_runs": [],
        "upload_runs": [],
        "warmup_download_runs": [],
        "warmup_upload_runs": [],
        "download_bytes": 4000000,
        "upload_bytes": 1000000,
        "download_size_bytes": 4000000,
        "upload_size_bytes": 1000000,
        "calibrated_download_size_bytes": 4000000,
        "calibrated_upload_size_bytes": 1000000,
        "target_transfer_duration_ms": 2500,
        "bandwidth_elapsed_ms": 3000.0,
        "runs": 1,
        "warmup_runs": 0,
        "transfer_attempts": 1,
        "transfer_timeout_seconds": 30,
        "download_streams": 2,
        "upload_streams": 2,
        "download_url": "https://speed.cloudflare.com/__down?bytes=4000000",
        "upload_url": "https://speed.cloudflare.com/__up"
      }},
      "error": null
    }}
  }}
}}"#
    );
    let path = home
        .join(".pantheon-probe")
        .join("runs")
        .join(format!("{id}.json"));
    fs::write(path, report).expect("fixture run should be written");
    id
}

#[test]
fn providers_and_tui_smoke_work() {
    let home = temp_home("providers");

    let providers = assert_success(run_command(&home, &["providers"]));
    assert!(providers.contains("cloudflare | endpoints: global"));

    let tui = assert_success(run_command(&home, &["tui", "-t", "1.1.1.1", "--smoke"]));
    assert!(tui.contains("Starting PantheonProbe TUI"));
    assert!(tui.contains("Views: 1 overview | 2 details | 3 history | 4 controls"));
    assert!(tui.contains("Controls: space pause/resume | ? help | +/- interval"));
    assert!(tui.contains("c cancel"));
}

#[test]
fn history_export_and_compare_use_saved_runs() {
    let home = temp_home("history");
    let previous_id = write_fixture_run(&home, 1000, 12.0, 0.0, 1.0, 50.0, 20.0);
    let current_id = write_fixture_run(&home, 2000, 18.0, 1.0, 2.0, 40.0, 18.0);

    let history = assert_success(run_command(
        &home,
        &["history", "--target", "example.com", "--limit", "2"],
    ));
    assert!(history.contains(&current_id));
    assert!(history.contains("download: 40.00 Mbps"));

    let csv = assert_success(run_command(
        &home,
        &["export", "--target", "example.com", "--format", "csv"],
    ));
    assert!(csv.contains("created_at_unix_ms,target"));
    assert!(csv.contains("2000,example.com"));

    let compare = assert_success(run_command(
        &home,
        &[
            "compare",
            "--previous-id",
            &previous_id,
            "--current-id",
            &current_id,
        ],
    ));
    assert!(compare.contains("download delta: -10.00 Mbps"));
}

#[test]
fn baseline_and_trend_commands_use_saved_runs() {
    let home = temp_home("baseline");
    write_fixture_run(&home, 1000, 12.0, 0.0, 1.0, 50.0, 20.0);
    write_fixture_run(&home, 2000, 18.0, 1.0, 2.0, 40.0, 18.0);

    let saved = assert_success(run_command(
        &home,
        &[
            "baseline",
            "set",
            "--name",
            "home",
            "--target",
            "example.com",
        ],
    ));
    assert!(saved.contains("Saved baseline: home"));

    let baselines = assert_success(run_command(&home, &["baseline", "list"]));
    assert!(baselines.contains("home | target: example.com"));

    let check = assert_success(run_command(&home, &["baseline", "check", "--name", "home"]));
    assert!(check.contains("Baseline check: pass"));

    let trend = assert_success(run_command(
        &home,
        &["trend", "--target", "example.com", "--limit", "2"],
    ));
    assert!(trend.contains("Trend:"));
    assert!(trend.contains("download delta: -20.00 pct"));
}
