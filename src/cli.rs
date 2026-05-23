use clap::{Args, Parser, Subcommand, ValueEnum};

use anyhow::Result;

use crate::probe::{
    resolve_probe_options, BandwidthProviderPreset, MeasurementProfile, ProbeOptions,
    ProbeOverrides,
};

const DEFAULT_INTERVAL_SECONDS: u64 = 15;
const DEFAULT_HISTORY_LIMIT: usize = 10;

#[derive(Debug, Parser)]
#[command(
    name = "pantheon-probe",
    version,
    about = "Measure latency, jitter, packet loss, DNS resolution, and HTTP transfer throughput."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    Run(RunArgs),
    Watch(WatchArgs),
    Tui(TuiArgs),
    Providers(ProvidersArgs),
    History(HistoryArgs),
    Export(ExportArgs),
    Compare(CompareArgs),
    Baseline(BaselineArgs),
    Trend(TrendArgs),
}

#[derive(Debug, Clone, Args)]
pub struct SharedProbeArgs {
    #[arg(short, long)]
    pub target: String,
    #[arg(long, value_enum, default_value_t = MeasurementProfile::Standard)]
    pub profile: MeasurementProfile,
    #[arg(long, value_enum, default_value_t = BandwidthProviderPreset::Cloudflare)]
    pub provider: BandwidthProviderPreset,
    #[arg(long)]
    pub endpoint: Option<String>,
    #[arg(short = 'n', long)]
    pub samples: Option<u32>,
    #[arg(long)]
    pub download_url: Vec<String>,
    #[arg(long)]
    pub upload_url: Vec<String>,
    #[arg(long)]
    pub download_size_bytes: Option<usize>,
    #[arg(long)]
    pub upload_size_bytes: Option<usize>,
    #[arg(long)]
    pub bandwidth_runs: Option<u32>,
    #[arg(long)]
    pub bandwidth_warmup_runs: Option<u32>,
    #[arg(long)]
    pub transfer_attempts: Option<u32>,
    #[arg(long)]
    pub transfer_timeout_seconds: Option<u64>,
    #[arg(long)]
    pub download_streams: Option<u32>,
    #[arg(long)]
    pub upload_streams: Option<u32>,
    #[arg(long)]
    pub target_transfer_duration_ms: Option<u64>,
    #[arg(long)]
    pub max_download_size_bytes: Option<usize>,
    #[arg(long)]
    pub max_upload_size_bytes: Option<usize>,
}

impl SharedProbeArgs {
    pub fn to_probe_options(&self) -> Result<ProbeOptions> {
        resolve_probe_options(ProbeOverrides {
            target: self.target.clone(),
            profile: self.profile,
            provider: self.provider,
            endpoint: self.endpoint.clone(),
            samples: self.samples,
            download_urls: self.download_url.clone(),
            upload_urls: self.upload_url.clone(),
            download_size_bytes: self.download_size_bytes,
            upload_size_bytes: self.upload_size_bytes,
            bandwidth_runs: self.bandwidth_runs,
            bandwidth_warmup_runs: self.bandwidth_warmup_runs,
            transfer_attempts: self.transfer_attempts,
            transfer_timeout_seconds: self.transfer_timeout_seconds,
            download_streams: self.download_streams,
            upload_streams: self.upload_streams,
            target_transfer_duration_ms: self.target_transfer_duration_ms,
            max_download_size_bytes: self.max_download_size_bytes,
            max_upload_size_bytes: self.max_upload_size_bytes,
        })
    }
}

#[derive(Debug, Clone, Args)]
pub struct RunArgs {
    #[command(flatten)]
    pub probe: SharedProbeArgs,
    #[arg(long)]
    pub baseline: Option<String>,
    #[command(flatten)]
    pub thresholds: BaselineThresholdArgs,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ProvidersArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct HistoryArgs {
    #[arg(short, long)]
    pub target: Option<String>,
    #[arg(short, long, default_value_t = DEFAULT_HISTORY_LIMIT)]
    pub limit: usize,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ExportArgs {
    #[arg(short, long)]
    pub target: Option<String>,
    #[arg(short, long, default_value_t = DEFAULT_HISTORY_LIMIT)]
    pub limit: usize,
    #[arg(short, long, value_enum, default_value_t = ExportFormat::Json)]
    pub format: ExportFormat,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ExportFormat {
    Json,
    Csv,
}

#[derive(Debug, Clone, Args)]
pub struct CompareArgs {
    #[arg(short, long)]
    pub target: Option<String>,
    #[arg(long)]
    pub previous_id: Option<String>,
    #[arg(long)]
    pub current_id: Option<String>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BaselineArgs {
    #[command(subcommand)]
    pub command: BaselineCommands,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BaselineCommands {
    Set(BaselineSetArgs),
    List(BaselineListArgs),
    Check(BaselineCheckArgs),
}

#[derive(Debug, Clone, Args)]
pub struct BaselineSetArgs {
    #[arg(short, long)]
    pub name: String,
    #[arg(short, long)]
    pub target: Option<String>,
    #[arg(long)]
    pub run_id: Option<String>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BaselineListArgs {
    #[arg(short, long)]
    pub target: Option<String>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BaselineCheckArgs {
    #[arg(short, long)]
    pub name: String,
    #[arg(short, long)]
    pub target: Option<String>,
    #[arg(long)]
    pub run_id: Option<String>,
    #[command(flatten)]
    pub thresholds: BaselineThresholdArgs,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BaselineThresholdArgs {
    #[arg(long, default_value_t = 20.0)]
    pub max_ping_regression_ms: f64,
    #[arg(long, default_value_t = 2.0)]
    pub max_packet_loss_regression_pct: f64,
    #[arg(long, default_value_t = 20.0)]
    pub max_dns_regression_ms: f64,
    #[arg(long, default_value_t = 25.0)]
    pub max_download_regression_pct: f64,
    #[arg(long, default_value_t = 25.0)]
    pub max_upload_regression_pct: f64,
}

#[derive(Debug, Clone, Args)]
pub struct TrendArgs {
    #[arg(short, long)]
    pub target: String,
    #[arg(short, long, default_value_t = DEFAULT_HISTORY_LIMIT)]
    pub limit: usize,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct WatchArgs {
    #[command(flatten)]
    pub probe: SharedProbeArgs,
    #[arg(short, long, default_value_t = DEFAULT_INTERVAL_SECONDS)]
    pub interval: u64,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct TuiArgs {
    #[command(flatten)]
    pub probe: SharedProbeArgs,
    #[arg(short, long, default_value_t = DEFAULT_INTERVAL_SECONDS)]
    pub interval: u64,
    #[arg(long)]
    pub smoke: bool,
}
