use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::probe::ProbeReport;

const APP_DIR_NAME: &str = ".pantheon-probe";
const RUNS_DIR_NAME: &str = "runs";
const BASELINES_DIR_NAME: &str = "baselines";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredRun {
    pub id: String,
    pub target: String,
    pub report: ProbeReport,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunComparison {
    pub previous_run_id: String,
    pub previous_created_at_unix_ms: u128,
    pub ping_avg_delta_ms: Option<f64>,
    pub ping_median_delta_ms: Option<f64>,
    pub packet_loss_delta_pct: Option<f64>,
    pub dns_delta_ms: Option<f64>,
    pub download_delta_mbps: Option<f64>,
    pub upload_delta_mbps: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComparedRuns {
    pub current: StoredRun,
    pub previous: StoredRun,
    pub comparison: RunComparison,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baseline {
    pub name: String,
    pub target: String,
    pub run_id: String,
    pub created_at_unix_ms: u128,
    pub report: ProbeReport,
}

#[derive(Debug, Clone, Serialize)]
pub struct BaselineThresholds {
    pub max_ping_regression_ms: f64,
    pub max_packet_loss_regression_pct: f64,
    pub max_dns_regression_ms: f64,
    pub max_download_regression_pct: f64,
    pub max_upload_regression_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BaselineEvaluation {
    pub baseline: Baseline,
    pub current: StoredRun,
    pub comparison: RunComparison,
    pub checks: Vec<ThresholdCheck>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThresholdCheck {
    pub metric: String,
    pub status: ThresholdStatus,
    pub delta: Option<f64>,
    pub threshold: f64,
    pub unit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThresholdStatus {
    Pass,
    Fail,
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrendSummary {
    pub target: String,
    pub runs_analyzed: usize,
    pub oldest_run_id: String,
    pub latest_run_id: String,
    pub ping_avg_delta_ms: Option<f64>,
    pub packet_loss_delta_pct: Option<f64>,
    pub dns_delta_ms: Option<f64>,
    pub download_delta_pct: Option<f64>,
    pub upload_delta_pct: Option<f64>,
    pub verdict: TrendVerdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrendVerdict {
    Improving,
    Stable,
    Degrading,
    Mixed,
}

pub fn save_run(report: &ProbeReport) -> Result<StoredRun> {
    let id = build_run_id(report.created_at_unix_ms, &report.target);
    let stored_run = StoredRun {
        id: id.clone(),
        target: report.target.clone(),
        report: report.clone(),
    };
    let path = runs_dir()?.join(format!("{id}.json"));
    let bytes = serde_json::to_vec_pretty(&stored_run).context("failed to serialize stored run")?;

    fs::write(&path, bytes)
        .with_context(|| format!("failed to write run file {}", path.display()))?;

    Ok(stored_run)
}

pub fn list_runs(target: Option<&str>, limit: usize) -> Result<Vec<StoredRun>> {
    let runs_dir = runs_dir()?;
    if !runs_dir.exists() {
        return Ok(Vec::new());
    }

    let mut runs = Vec::new();
    for entry in
        fs::read_dir(&runs_dir).with_context(|| format!("failed to read {}", runs_dir.display()))?
    {
        let entry = entry.context("failed to read run directory entry")?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }

        let stored_run = load_run(&path)?;
        if target.is_none_or(|target| stored_run.target == target) {
            runs.push(stored_run);
        }
    }

    runs.sort_by(|left, right| {
        right
            .report
            .created_at_unix_ms
            .cmp(&left.report.created_at_unix_ms)
            .then_with(|| right.id.cmp(&left.id))
    });

    if limit < runs.len() {
        runs.truncate(limit);
    }

    Ok(runs)
}

pub fn latest_run(target: &str) -> Result<Option<StoredRun>> {
    Ok(list_runs(Some(target), 1)?.into_iter().next())
}

pub fn get_run(id: &str) -> Result<Option<StoredRun>> {
    let path = runs_dir()?.join(format!("{id}.json"));
    if !path.exists() {
        return Ok(None);
    }

    Ok(Some(load_run(&path)?))
}

pub fn compare_latest_runs(target: &str) -> Result<Option<ComparedRuns>> {
    let mut runs = list_runs(Some(target), 2)?;
    if runs.len() < 2 {
        return Ok(None);
    }

    let previous = runs.pop().expect("two runs are available");
    let current = runs.pop().expect("two runs are available");

    Ok(Some(build_compared_runs(previous, current)))
}

pub fn compare_run_ids(previous_id: &str, current_id: &str) -> Result<Option<ComparedRuns>> {
    let previous = match get_run(previous_id)? {
        Some(run) => run,
        None => return Ok(None),
    };
    let current = match get_run(current_id)? {
        Some(run) => run,
        None => return Ok(None),
    };

    Ok(Some(build_compared_runs(previous, current)))
}

pub fn save_baseline(name: &str, run: &StoredRun) -> Result<Baseline> {
    let baseline = Baseline {
        name: normalize_baseline_name(name),
        target: run.target.clone(),
        run_id: run.id.clone(),
        created_at_unix_ms: run.report.created_at_unix_ms,
        report: run.report.clone(),
    };
    let path = baseline_path(&baseline.name)?;
    let bytes = serde_json::to_vec_pretty(&baseline).context("failed to serialize baseline")?;

    fs::write(&path, bytes)
        .with_context(|| format!("failed to write baseline file {}", path.display()))?;

    Ok(baseline)
}

pub fn list_baselines(target: Option<&str>) -> Result<Vec<Baseline>> {
    let baselines_dir = baselines_dir()?;
    if !baselines_dir.exists() {
        return Ok(Vec::new());
    }

    let mut baselines = Vec::new();
    for entry in fs::read_dir(&baselines_dir)
        .with_context(|| format!("failed to read {}", baselines_dir.display()))?
    {
        let entry = entry.context("failed to read baseline directory entry")?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }

        let baseline = load_baseline(&path)?;
        if target.is_none_or(|target| baseline.target == target) {
            baselines.push(baseline);
        }
    }

    baselines.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| right.created_at_unix_ms.cmp(&left.created_at_unix_ms))
    });

    Ok(baselines)
}

pub fn get_baseline(name: &str) -> Result<Option<Baseline>> {
    let path = baseline_path(&normalize_baseline_name(name))?;
    if !path.exists() {
        return Ok(None);
    }

    Ok(Some(load_baseline(&path)?))
}

pub fn evaluate_baseline(
    baseline: Baseline,
    current: StoredRun,
    thresholds: BaselineThresholds,
) -> BaselineEvaluation {
    let comparison = compare_reports(&baseline.report, &current.report);
    let checks = vec![
        build_latency_check(
            "ping avg",
            comparison.ping_avg_delta_ms,
            thresholds.max_ping_regression_ms,
            "ms",
        ),
        build_latency_check(
            "packet loss",
            comparison.packet_loss_delta_pct,
            thresholds.max_packet_loss_regression_pct,
            "pct",
        ),
        build_latency_check(
            "dns",
            comparison.dns_delta_ms,
            thresholds.max_dns_regression_ms,
            "ms",
        ),
        build_throughput_check(
            "download",
            percent_regression(
                baseline
                    .report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.download_mbps),
                current
                    .report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.download_mbps),
            ),
            thresholds.max_download_regression_pct,
        ),
        build_throughput_check(
            "upload",
            percent_regression(
                baseline
                    .report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.upload_mbps),
                current
                    .report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.upload_mbps),
            ),
            thresholds.max_upload_regression_pct,
        ),
    ];
    let passed = checks
        .iter()
        .all(|check| check.status != ThresholdStatus::Fail);

    BaselineEvaluation {
        baseline,
        current,
        comparison,
        checks,
        passed,
    }
}

pub fn summarize_trend(target: &str, limit: usize) -> Result<Option<TrendSummary>> {
    let mut runs = list_runs(Some(target), limit.max(2))?;
    if runs.len() < 2 {
        return Ok(None);
    }

    runs.sort_by(|left, right| {
        left.report
            .created_at_unix_ms
            .cmp(&right.report.created_at_unix_ms)
            .then_with(|| left.id.cmp(&right.id))
    });

    let oldest = runs.first().expect("at least two runs are available");
    let latest = runs.last().expect("at least two runs are available");
    let comparison = compare_reports(&oldest.report, &latest.report);
    let download_delta_pct = percent_change(
        oldest
            .report
            .bandwidth
            .value
            .as_ref()
            .map(|value| value.download_mbps),
        latest
            .report
            .bandwidth
            .value
            .as_ref()
            .map(|value| value.download_mbps),
    );
    let upload_delta_pct = percent_change(
        oldest
            .report
            .bandwidth
            .value
            .as_ref()
            .map(|value| value.upload_mbps),
        latest
            .report
            .bandwidth
            .value
            .as_ref()
            .map(|value| value.upload_mbps),
    );
    let verdict = trend_verdict(&comparison, download_delta_pct, upload_delta_pct);

    Ok(Some(TrendSummary {
        target: target.to_string(),
        runs_analyzed: runs.len(),
        oldest_run_id: oldest.id.clone(),
        latest_run_id: latest.id.clone(),
        ping_avg_delta_ms: comparison.ping_avg_delta_ms,
        packet_loss_delta_pct: comparison.packet_loss_delta_pct,
        dns_delta_ms: comparison.dns_delta_ms,
        download_delta_pct,
        upload_delta_pct,
        verdict,
    }))
}

pub fn compare_reports(previous: &ProbeReport, current: &ProbeReport) -> RunComparison {
    RunComparison {
        previous_run_id: build_run_id(previous.created_at_unix_ms, &previous.target),
        previous_created_at_unix_ms: previous.created_at_unix_ms,
        ping_avg_delta_ms: difference(
            previous.ping.value.as_ref().and_then(|value| value.avg_ms),
            current.ping.value.as_ref().and_then(|value| value.avg_ms),
        ),
        ping_median_delta_ms: difference(
            previous
                .ping
                .value
                .as_ref()
                .and_then(|value| value.median_ms),
            current
                .ping
                .value
                .as_ref()
                .and_then(|value| value.median_ms),
        ),
        packet_loss_delta_pct: difference(
            previous
                .ping
                .value
                .as_ref()
                .map(|value| value.packet_loss_pct),
            current
                .ping
                .value
                .as_ref()
                .map(|value| value.packet_loss_pct),
        ),
        dns_delta_ms: difference(
            previous
                .dns
                .value
                .as_ref()
                .map(|value| value.resolution_time_ms),
            current
                .dns
                .value
                .as_ref()
                .map(|value| value.resolution_time_ms),
        ),
        download_delta_mbps: difference(
            previous
                .bandwidth
                .value
                .as_ref()
                .map(|value| value.download_mbps),
            current
                .bandwidth
                .value
                .as_ref()
                .map(|value| value.download_mbps),
        ),
        upload_delta_mbps: difference(
            previous
                .bandwidth
                .value
                .as_ref()
                .map(|value| value.upload_mbps),
            current
                .bandwidth
                .value
                .as_ref()
                .map(|value| value.upload_mbps),
        ),
    }
}

pub fn format_history(runs: &[StoredRun]) -> String {
    if runs.is_empty() {
        return "No saved runs.".to_string();
    }

    runs.iter()
        .map(|run| {
            format!(
                "{} | {} | target: {} | profile: {} | provider: {} | endpoint: {} | ping avg: {} | download: {} | upload: {} | measured bytes: {}/{}",
                run.id,
                run.report.created_at_unix_ms,
                run.target,
                run.report.profile,
                run.report.bandwidth_provider,
                run.report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.endpoint.as_str())
                    .unwrap_or("unavailable"),
                format_optional(
                    run.report
                        .ping
                        .value
                        .as_ref()
                        .and_then(|value| value.avg_ms),
                    "ms"
                ),
                format_optional(
                    run.report
                        .bandwidth
                        .value
                        .as_ref()
                        .map(|value| value.download_mbps),
                    "Mbps"
                ),
                format_optional(
                    run.report
                        .bandwidth
                        .value
                        .as_ref()
                        .map(|value| value.upload_mbps),
                    "Mbps"
                ),
                run.report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.calibrated_download_size_bytes.to_string())
                    .unwrap_or_else(|| "unavailable".to_string()),
                run.report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.calibrated_upload_size_bytes.to_string())
                    .unwrap_or_else(|| "unavailable".to_string()),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_compared_runs(compared_runs: &ComparedRuns) -> String {
    [
        format!(
            "Current run: {} ({})",
            compared_runs.current.id, compared_runs.current.report.created_at_unix_ms
        ),
        format!(
            "Previous run: {} ({})",
            compared_runs.previous.id, compared_runs.previous.report.created_at_unix_ms
        ),
        format_comparison(&compared_runs.comparison),
    ]
    .join("\n")
}

pub fn format_baselines(baselines: &[Baseline]) -> String {
    if baselines.is_empty() {
        return "No baselines saved.".to_string();
    }

    baselines
        .iter()
        .map(|baseline| {
            format!(
                "{} | target: {} | run: {} | created: {} | download: {} | upload: {}",
                baseline.name,
                baseline.target,
                baseline.run_id,
                baseline.created_at_unix_ms,
                format_optional(
                    baseline
                        .report
                        .bandwidth
                        .value
                        .as_ref()
                        .map(|value| value.download_mbps),
                    "Mbps"
                ),
                format_optional(
                    baseline
                        .report
                        .bandwidth
                        .value
                        .as_ref()
                        .map(|value| value.upload_mbps),
                    "Mbps"
                )
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_baseline_evaluation(evaluation: &BaselineEvaluation) -> String {
    let status = if evaluation.passed { "pass" } else { "fail" };
    let mut lines = vec![
        format!(
            "Baseline check: {status} | baseline: {} | current: {}",
            evaluation.baseline.name, evaluation.current.id
        ),
        format_comparison(&evaluation.comparison),
    ];

    lines.extend(evaluation.checks.iter().map(|check| {
        format!(
            "  {}: {} (delta {}, threshold {})",
            check.metric,
            format_threshold_status(check.status),
            format_signed(check.delta, &check.unit),
            format!("{:.2} {}", check.threshold, check.unit)
        )
    }));

    lines.join("\n")
}

pub fn format_trend(summary: &TrendSummary) -> String {
    [
        format!(
            "Trend: {} | target: {} | runs: {} | {} -> {}",
            format_trend_verdict(summary.verdict),
            summary.target,
            summary.runs_analyzed,
            summary.oldest_run_id,
            summary.latest_run_id
        ),
        format!(
            "  ping avg delta: {}",
            format_signed(summary.ping_avg_delta_ms, "ms")
        ),
        format!(
            "  packet loss delta: {}",
            format_signed(summary.packet_loss_delta_pct, "pct")
        ),
        format!("  dns delta: {}", format_signed(summary.dns_delta_ms, "ms")),
        format!(
            "  download delta: {}",
            format_signed(summary.download_delta_pct, "pct")
        ),
        format!(
            "  upload delta: {}",
            format_signed(summary.upload_delta_pct, "pct")
        ),
    ]
    .join("\n")
}

pub fn format_comparison(comparison: &RunComparison) -> String {
    [
        format!(
            "Compared with run {} ({})",
            comparison.previous_run_id, comparison.previous_created_at_unix_ms
        ),
        format!(
            "  ping avg delta: {}",
            format_signed(comparison.ping_avg_delta_ms, "ms")
        ),
        format!(
            "  ping median delta: {}",
            format_signed(comparison.ping_median_delta_ms, "ms")
        ),
        format!(
            "  packet loss delta: {}",
            format_signed(comparison.packet_loss_delta_pct, "pct")
        ),
        format!(
            "  dns delta: {}",
            format_signed(comparison.dns_delta_ms, "ms")
        ),
        format!(
            "  download delta: {}",
            format_signed(comparison.download_delta_mbps, "Mbps")
        ),
        format!(
            "  upload delta: {}",
            format_signed(comparison.upload_delta_mbps, "Mbps")
        ),
    ]
    .join("\n")
}

pub fn export_runs_json(runs: &[StoredRun]) -> Result<String> {
    serde_json::to_string_pretty(runs).context("failed to serialize run export as JSON")
}

pub fn export_runs_csv(runs: &[StoredRun]) -> String {
    let mut output = String::from(
        "created_at_unix_ms,target,profile,bandwidth_provider,bandwidth_endpoint,ping_avg_ms,ping_median_ms,ping_p95_ms,packet_loss_pct,dns_resolution_ms,download_mbps,upload_mbps,calibrated_download_size_bytes,calibrated_upload_size_bytes,bandwidth_elapsed_ms\n",
    );

    for run in runs {
        output.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            run.report.created_at_unix_ms,
            csv_escape(&run.target),
            run.report.profile,
            csv_escape(&run.report.bandwidth_provider),
            csv_escape(
                run.report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.endpoint.as_str())
                    .unwrap_or("")
            ),
            csv_number(
                run.report
                    .ping
                    .value
                    .as_ref()
                    .and_then(|value| value.avg_ms)
            ),
            csv_number(
                run.report
                    .ping
                    .value
                    .as_ref()
                    .and_then(|value| value.median_ms)
            ),
            csv_number(
                run.report
                    .ping
                    .value
                    .as_ref()
                    .and_then(|value| value.p95_ms)
            ),
            csv_number(
                run.report
                    .ping
                    .value
                    .as_ref()
                    .map(|value| value.packet_loss_pct)
            ),
            csv_number(
                run.report
                    .dns
                    .value
                    .as_ref()
                    .map(|value| value.resolution_time_ms)
            ),
            csv_number(
                run.report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.download_mbps)
            ),
            csv_number(
                run.report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.upload_mbps)
            ),
            run.report
                .bandwidth
                .value
                .as_ref()
                .map(|value| value.calibrated_download_size_bytes.to_string())
                .unwrap_or_default(),
            run.report
                .bandwidth
                .value
                .as_ref()
                .map(|value| value.calibrated_upload_size_bytes.to_string())
                .unwrap_or_default(),
            csv_number(
                run.report
                    .bandwidth
                    .value
                    .as_ref()
                    .map(|value| value.bandwidth_elapsed_ms)
            ),
        ));
    }

    output
}

fn load_run(path: &Path) -> Result<StoredRun> {
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("failed to parse {}", path.display()))
}

fn load_baseline(path: &Path) -> Result<Baseline> {
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("failed to parse {}", path.display()))
}

fn runs_dir() -> Result<PathBuf> {
    let root = data_dir()?;
    let runs = root.join(RUNS_DIR_NAME);
    fs::create_dir_all(&runs).with_context(|| format!("failed to create {}", runs.display()))?;
    Ok(runs)
}

fn baselines_dir() -> Result<PathBuf> {
    let root = data_dir()?;
    let baselines = root.join(BASELINES_DIR_NAME);
    fs::create_dir_all(&baselines)
        .with_context(|| format!("failed to create {}", baselines.display()))?;
    Ok(baselines)
}

fn baseline_path(name: &str) -> Result<PathBuf> {
    Ok(baselines_dir()?.join(format!("{}.json", normalize_baseline_name(name))))
}

fn data_dir() -> Result<PathBuf> {
    let home = env::var_os("PANTHEON_PROBE_HOME")
        .or_else(|| env::var_os("HOME"))
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or_else(|| anyhow!("failed to resolve a home directory for PantheonProbe storage"))?;

    let path = PathBuf::from(home).join(APP_DIR_NAME);
    fs::create_dir_all(&path).with_context(|| format!("failed to create {}", path.display()))?;
    Ok(path)
}

fn build_compared_runs(previous: StoredRun, current: StoredRun) -> ComparedRuns {
    let comparison = compare_reports(&previous.report, &current.report);

    ComparedRuns {
        current,
        previous,
        comparison,
    }
}

fn build_run_id(created_at_unix_ms: u128, target: &str) -> String {
    format!("{created_at_unix_ms}-{}", sanitize_target(target))
}

fn sanitize_target(target: &str) -> String {
    let sanitized: String = target
        .chars()
        .map(|character| match character {
            'a'..='z' | 'A'..='Z' | '0'..='9' => character,
            _ => '-',
        })
        .collect();

    sanitized.trim_matches('-').to_lowercase()
}

fn normalize_baseline_name(name: &str) -> String {
    let normalized = sanitize_target(name);
    if normalized.is_empty() {
        "default".to_string()
    } else {
        normalized
    }
}

fn difference(previous: Option<f64>, current: Option<f64>) -> Option<f64> {
    Some(current? - previous?)
}

fn percent_change(previous: Option<f64>, current: Option<f64>) -> Option<f64> {
    let previous = previous?;
    if previous.abs() < f64::EPSILON {
        return None;
    }

    Some(((current? - previous) / previous) * 100.0)
}

fn percent_regression(previous: Option<f64>, current: Option<f64>) -> Option<f64> {
    percent_change(previous, current).map(|change| -change)
}

fn build_latency_check(
    metric: &str,
    delta: Option<f64>,
    threshold: f64,
    unit: &str,
) -> ThresholdCheck {
    ThresholdCheck {
        metric: metric.to_string(),
        status: threshold_status(delta, threshold),
        delta,
        threshold,
        unit: unit.to_string(),
    }
}

fn build_throughput_check(
    metric: &str,
    regression_pct: Option<f64>,
    threshold: f64,
) -> ThresholdCheck {
    ThresholdCheck {
        metric: metric.to_string(),
        status: threshold_status(regression_pct, threshold),
        delta: regression_pct,
        threshold,
        unit: "pct".to_string(),
    }
}

fn threshold_status(delta: Option<f64>, threshold: f64) -> ThresholdStatus {
    match delta {
        Some(delta) if delta > threshold => ThresholdStatus::Fail,
        Some(_) => ThresholdStatus::Pass,
        None => ThresholdStatus::Unavailable,
    }
}

fn trend_verdict(
    comparison: &RunComparison,
    download_delta_pct: Option<f64>,
    upload_delta_pct: Option<f64>,
) -> TrendVerdict {
    let degrading_signals = [
        comparison
            .ping_avg_delta_ms
            .is_some_and(|delta| delta > 10.0),
        comparison
            .packet_loss_delta_pct
            .is_some_and(|delta| delta > 1.0),
        comparison.dns_delta_ms.is_some_and(|delta| delta > 10.0),
        download_delta_pct.is_some_and(|delta| delta < -10.0),
        upload_delta_pct.is_some_and(|delta| delta < -10.0),
    ]
    .into_iter()
    .filter(|signal| *signal)
    .count();
    let improving_signals = [
        comparison
            .ping_avg_delta_ms
            .is_some_and(|delta| delta < -10.0),
        comparison
            .packet_loss_delta_pct
            .is_some_and(|delta| delta < -1.0),
        comparison.dns_delta_ms.is_some_and(|delta| delta < -10.0),
        download_delta_pct.is_some_and(|delta| delta > 10.0),
        upload_delta_pct.is_some_and(|delta| delta > 10.0),
    ]
    .into_iter()
    .filter(|signal| *signal)
    .count();

    match (improving_signals, degrading_signals) {
        (0, 0) => TrendVerdict::Stable,
        (improving, 0) if improving > 0 => TrendVerdict::Improving,
        (0, degrading) if degrading > 0 => TrendVerdict::Degrading,
        _ => TrendVerdict::Mixed,
    }
}

fn format_optional(value: Option<f64>, unit: &str) -> String {
    value
        .map(|value| format!("{value:.2} {unit}"))
        .unwrap_or_else(|| "unavailable".to_string())
}

fn format_signed(value: Option<f64>, unit: &str) -> String {
    value
        .map(|value| format!("{value:+.2} {unit}"))
        .unwrap_or_else(|| "unavailable".to_string())
}

fn format_threshold_status(status: ThresholdStatus) -> &'static str {
    match status {
        ThresholdStatus::Pass => "pass",
        ThresholdStatus::Fail => "fail",
        ThresholdStatus::Unavailable => "unavailable",
    }
}

fn format_trend_verdict(verdict: TrendVerdict) -> &'static str {
    match verdict {
        TrendVerdict::Improving => "improving",
        TrendVerdict::Stable => "stable",
        TrendVerdict::Degrading => "degrading",
        TrendVerdict::Mixed => "mixed",
    }
}

fn csv_number(value: Option<f64>) -> String {
    value.map(|value| format!("{value:.4}")).unwrap_or_default()
}

fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_run_id, compare_reports, csv_escape, evaluate_baseline, export_runs_csv,
        format_baseline_evaluation, format_baselines, format_compared_runs, format_history,
        percent_change, sanitize_target, trend_verdict, Baseline, BaselineThresholds, ComparedRuns,
        StoredRun, ThresholdStatus, TrendVerdict,
    };
    use crate::probe::{
        BandwidthProviderPreset, BandwidthSummary, DnsSummary, MeasurementProfile, MetricStats,
        PingSummary, ProbeOutcome, ProbeReport, TransferSample,
    };

    #[test]
    fn sanitizes_targets_for_storage_ids() {
        assert_eq!(sanitize_target("1.1.1.1"), "1-1-1-1");
        assert_eq!(sanitize_target("Example Host"), "example-host");
        assert_eq!(build_run_id(42, "example.com"), "42-example-com");
    }

    #[test]
    fn formats_csv_rows() {
        let runs = vec![fixture_run(42)];
        let csv = export_runs_csv(&runs);

        assert!(csv.contains("created_at_unix_ms,target"));
        assert!(csv.contains("42,example.com,"));
    }

    #[test]
    fn formats_history_rows_with_run_ids() {
        let history = format_history(&[fixture_run(42)]);
        assert!(history.contains("42-example-com"));
        assert!(history.contains("target: example.com"));
        assert!(history.contains("profile: standard"));
        assert!(history.contains("endpoint: global"));
    }

    #[test]
    fn escapes_csv_cells() {
        assert_eq!(csv_escape("example"), "example");
        assert_eq!(csv_escape("hello,world"), "\"hello,world\"");
    }

    #[test]
    fn compares_reports_by_metric_delta() {
        let previous = fixture_run(1).report;
        let mut current = fixture_run(2).report;
        if let Some(ping) = current.ping.value.as_mut() {
            ping.avg_ms = Some(20.0);
            ping.median_ms = Some(19.0);
            ping.packet_loss_pct = 5.0;
        }

        let comparison = compare_reports(&previous, &current);
        assert!(comparison.ping_avg_delta_ms.is_some());
        assert!(comparison.packet_loss_delta_pct.is_some());
    }

    #[test]
    fn formats_compared_runs() {
        let previous = fixture_run(1);
        let current = fixture_run(2);
        let compared_runs = ComparedRuns {
            comparison: compare_reports(&previous.report, &current.report),
            previous,
            current,
        };

        let formatted = format_compared_runs(&compared_runs);
        assert!(formatted.contains("Current run: 2-example-com"));
        assert!(formatted.contains("Previous run: 1-example-com"));
    }

    #[test]
    fn evaluates_baseline_thresholds() {
        let baseline_run = fixture_run(1);
        let mut current = fixture_run(2);
        if let Some(ping) = current.report.ping.value.as_mut() {
            ping.avg_ms = Some(40.0);
        }
        if let Some(bandwidth) = current.report.bandwidth.value.as_mut() {
            bandwidth.download_mbps = 25.0;
        }
        let baseline = Baseline {
            name: "home".to_string(),
            target: baseline_run.target.clone(),
            run_id: baseline_run.id.clone(),
            created_at_unix_ms: baseline_run.report.created_at_unix_ms,
            report: baseline_run.report,
        };

        let evaluation = evaluate_baseline(
            baseline,
            current,
            BaselineThresholds {
                max_ping_regression_ms: 20.0,
                max_packet_loss_regression_pct: 2.0,
                max_dns_regression_ms: 20.0,
                max_download_regression_pct: 25.0,
                max_upload_regression_pct: 25.0,
            },
        );

        assert!(!evaluation.passed);
        assert!(evaluation
            .checks
            .iter()
            .any(|check| check.metric == "ping avg" && check.status == ThresholdStatus::Fail));
        assert!(evaluation
            .checks
            .iter()
            .any(|check| check.metric == "download" && check.status == ThresholdStatus::Fail));
    }

    #[test]
    fn formats_baseline_outputs() {
        let run = fixture_run(42);
        let baseline = Baseline {
            name: "office".to_string(),
            target: run.target.clone(),
            run_id: run.id.clone(),
            created_at_unix_ms: run.report.created_at_unix_ms,
            report: run.report.clone(),
        };
        let baselines = vec![baseline.clone()];
        let evaluation = evaluate_baseline(
            baseline,
            run,
            BaselineThresholds {
                max_ping_regression_ms: 20.0,
                max_packet_loss_regression_pct: 2.0,
                max_dns_regression_ms: 20.0,
                max_download_regression_pct: 25.0,
                max_upload_regression_pct: 25.0,
            },
        );

        assert!(format_baselines(&baselines).contains("office | target: example.com"));
        assert!(format_baseline_evaluation(&evaluation).contains("Baseline check: pass"));
    }

    #[test]
    fn summarizes_trend_verdicts() {
        let previous = fixture_run(1).report;
        let mut current = fixture_run(2).report;
        if let Some(ping) = current.ping.value.as_mut() {
            ping.avg_ms = Some(35.0);
        }
        let comparison = compare_reports(&previous, &current);

        assert_eq!(
            trend_verdict(&comparison, Some(-20.0), Some(-20.0)),
            TrendVerdict::Degrading
        );
        assert_eq!(percent_change(Some(50.0), Some(75.0)), Some(50.0));
    }

    fn fixture_run(created_at_unix_ms: u128) -> StoredRun {
        StoredRun {
            id: format!("{created_at_unix_ms}-example-com"),
            target: "example.com".to_string(),
            report: ProbeReport {
                target: "example.com".to_string(),
                profile: MeasurementProfile::Standard,
                bandwidth_provider: BandwidthProviderPreset::Cloudflare.to_string(),
                samples: 5,
                created_at_unix_ms,
                ping: ProbeOutcome {
                    value: Some(PingSummary {
                        sent: 5,
                        received: 5,
                        packet_loss_pct: 0.0,
                        min_ms: Some(10.0),
                        avg_ms: Some(12.0),
                        median_ms: Some(11.0),
                        p95_ms: Some(14.0),
                        max_ms: Some(15.0),
                        stddev_ms: Some(1.5),
                        jitter_ms: Some(1.0),
                        samples_ms: vec![10.0, 11.0, 12.0, 13.0, 15.0],
                    }),
                    error: None,
                },
                dns: ProbeOutcome {
                    value: Some(DnsSummary {
                        resolution_time_ms: 1.2,
                        addresses: vec!["93.184.216.34".to_string()],
                    }),
                    error: None,
                },
                bandwidth: ProbeOutcome {
                    value: Some(BandwidthSummary {
                        provider: BandwidthProviderPreset::Cloudflare.to_string(),
                        endpoint: "global".to_string(),
                        endpoint_latency_ms: Some(30.0),
                        endpoint_candidates: Vec::new(),
                        download_mbps: 50.0,
                        upload_mbps: 20.0,
                        download: MetricStats {
                            min: 45.0,
                            mean: 50.0,
                            median: 50.0,
                            p95: 54.0,
                            max: 55.0,
                            stddev: 3.0,
                        },
                        upload: MetricStats {
                            min: 18.0,
                            mean: 20.0,
                            median: 20.0,
                            p95: 21.5,
                            max: 22.0,
                            stddev: 1.4,
                        },
                        download_runs: vec![TransferSample {
                            target_bytes: 4_000_000,
                            mbps: 50.0,
                            bytes: 4_000_000,
                            elapsed_ms: 640.0,
                            streams: 2,
                        }],
                        upload_runs: vec![TransferSample {
                            target_bytes: 1_000_000,
                            mbps: 20.0,
                            bytes: 1_000_000,
                            elapsed_ms: 400.0,
                            streams: 2,
                        }],
                        warmup_download_runs: vec![TransferSample {
                            target_bytes: 4_000_000,
                            mbps: 48.0,
                            bytes: 4_000_000,
                            elapsed_ms: 666.0,
                            streams: 2,
                        }],
                        warmup_upload_runs: vec![TransferSample {
                            target_bytes: 1_000_000,
                            mbps: 18.0,
                            bytes: 1_000_000,
                            elapsed_ms: 444.0,
                            streams: 2,
                        }],
                        download_bytes: 4_000_000,
                        upload_bytes: 1_000_000,
                        download_size_bytes: 4_000_000,
                        upload_size_bytes: 1_000_000,
                        calibrated_download_size_bytes: 6_000_000,
                        calibrated_upload_size_bytes: 2_000_000,
                        target_transfer_duration_ms: 2_500,
                        bandwidth_elapsed_ms: 3_000.0,
                        runs: 1,
                        warmup_runs: 1,
                        transfer_attempts: 2,
                        transfer_timeout_seconds: 30,
                        download_streams: 2,
                        upload_streams: 2,
                        download_url: "https://speed.cloudflare.com/__down?bytes=4000000"
                            .to_string(),
                        upload_url: "https://speed.cloudflare.com/__up".to_string(),
                    }),
                    error: None,
                },
            },
        }
    }
}
