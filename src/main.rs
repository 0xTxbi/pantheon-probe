mod cli;
mod probe;
mod storage;
mod tui;
mod version;

use anyhow::Result;
use clap::Parser;
use cli::{
    BaselineArgs, BaselineCommands, BaselineThresholdArgs, Cli, Commands, CompareArgs,
    ExportFormat, TrendArgs,
};
use probe::{format_provider_catalog, format_report, provider_catalog, run_probe_suite};
use serde::Serialize;
use storage::{
    compare_latest_runs, compare_reports, compare_run_ids, evaluate_baseline, export_runs_csv,
    export_runs_json, format_baseline_evaluation, format_baselines, format_compared_runs,
    format_comparison, format_history, format_trend, get_baseline, get_run, latest_run,
    list_baselines, list_runs, save_baseline, save_run, summarize_trend, BaselineEvaluation,
    BaselineThresholds, ComparedRuns, RunComparison, StoredRun, TrendSummary,
};

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Run(args) => {
            let output = run_and_store(
                args.probe.to_probe_options()?,
                args.baseline.as_deref(),
                thresholds_from_args(&args.thresholds),
            )
            .await;
            print_output(&output, args.json)?;
        }
        Commands::Watch(args) => {
            let probe_options = args.probe.to_probe_options()?;
            let mut run_number = 1_u64;

            loop {
                let output = run_and_store(probe_options.clone(), None, default_thresholds()).await;
                println!(
                    "{} run #{run_number}\n",
                    version::short_banner(&probe_options.target)
                );
                print_output(&output, args.json)?;
                tokio::time::sleep(std::time::Duration::from_secs(args.interval)).await;
                run_number += 1;
            }
        }
        Commands::Tui(args) => {
            let options = args.probe.to_probe_options()?;
            if args.smoke {
                println!("{}", tui::smoke_tui(&options, args.interval)?);
            } else {
                tui::run_tui(options, args.interval).await?;
            }
        }
        Commands::Providers(args) => {
            let providers = provider_catalog();
            if args.json {
                println!("{}", serde_json::to_string_pretty(&providers)?);
            } else {
                println!("{}", format_provider_catalog(&providers));
            }
        }
        Commands::History(args) => {
            let runs = list_runs(args.target.as_deref(), args.limit)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&runs)?);
            } else {
                println!("{}", format_history(&runs));
            }
        }
        Commands::Export(args) => {
            let runs = list_runs(args.target.as_deref(), args.limit)?;
            let output = match args.format {
                ExportFormat::Json => export_runs_json(&runs)?,
                ExportFormat::Csv => export_runs_csv(&runs),
            };
            println!("{output}");
        }
        Commands::Compare(args) => {
            let output = build_compare_output(args)?;
            if output.json {
                println!("{}", serde_json::to_string_pretty(&output.compared_runs)?);
            } else {
                println!("{}", format_compared_runs(&output.compared_runs));
            }
        }
        Commands::Baseline(args) => {
            print_baseline_output(build_baseline_output(args)?)?;
        }
        Commands::Trend(args) => {
            print_trend_output(build_trend_output(args)?)?;
        }
    }

    Ok(())
}

#[derive(Debug, Serialize)]
struct RunOutput {
    run: StoredRun,
    comparison: Option<RunComparison>,
    baseline_evaluation: Option<BaselineEvaluation>,
}

async fn run_and_store(
    options: probe::ProbeOptions,
    baseline_name: Option<&str>,
    thresholds: BaselineThresholds,
) -> Result<RunOutput> {
    let previous = latest_run(&options.target)?;
    let report = run_probe_suite(&options).await?;
    let run = save_run(&report)?;
    let comparison = previous.map(|previous| compare_reports(&previous.report, &report));
    let baseline_evaluation = match baseline_name {
        Some(name) => {
            let baseline = get_baseline(name)?
                .ok_or_else(|| anyhow::anyhow!("failed to find baseline {name}"))?;
            Some(evaluate_baseline(baseline, run.clone(), thresholds))
        }
        None => None,
    };

    Ok(RunOutput {
        run,
        comparison,
        baseline_evaluation,
    })
}

struct CompareCommandOutput {
    compared_runs: ComparedRuns,
    json: bool,
}

enum BaselineCommandOutput {
    Set {
        baseline: Box<storage::Baseline>,
        json: bool,
    },
    List {
        baselines: Vec<storage::Baseline>,
        json: bool,
    },
    Check {
        evaluation: Box<BaselineEvaluation>,
        json: bool,
    },
}

struct TrendCommandOutput {
    summary: TrendSummary,
    json: bool,
}

fn build_compare_output(args: CompareArgs) -> Result<CompareCommandOutput> {
    let compared_runs = match (args.target, args.previous_id, args.current_id) {
        (Some(target), None, None) => compare_latest_runs(&target)?.ok_or_else(|| {
            anyhow::anyhow!("need at least two saved runs for target {target} to compare")
        })?,
        (None, Some(previous_id), Some(current_id)) => compare_run_ids(&previous_id, &current_id)?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "failed to find both saved runs for ids {previous_id} and {current_id}"
                )
            })?,
        (Some(_), Some(_), Some(_)) => {
            anyhow::bail!("use either --target or both --previous-id and --current-id")
        }
        _ => {
            anyhow::bail!("provide --target or both --previous-id and --current-id")
        }
    };

    Ok(CompareCommandOutput {
        compared_runs,
        json: args.json,
    })
}

fn build_baseline_output(args: BaselineArgs) -> Result<BaselineCommandOutput> {
    match args.command {
        BaselineCommands::Set(args) => {
            let run = match (args.target, args.run_id) {
                (Some(target), None) => latest_run(&target)?
                    .ok_or_else(|| anyhow::anyhow!("no saved runs found for target {target}"))?,
                (None, Some(run_id)) => get_run(&run_id)?
                    .ok_or_else(|| anyhow::anyhow!("failed to find saved run for id {run_id}"))?,
                (Some(_), Some(_)) => {
                    anyhow::bail!("use either --target or --run-id when setting a baseline")
                }
                (None, None) => {
                    anyhow::bail!("provide --target or --run-id when setting a baseline")
                }
            };
            let baseline = save_baseline(&args.name, &run)?;

            Ok(BaselineCommandOutput::Set {
                baseline: Box::new(baseline),
                json: args.json,
            })
        }
        BaselineCommands::List(args) => Ok(BaselineCommandOutput::List {
            baselines: list_baselines(args.target.as_deref())?,
            json: args.json,
        }),
        BaselineCommands::Check(args) => {
            let baseline = get_baseline(&args.name)?
                .ok_or_else(|| anyhow::anyhow!("failed to find baseline {}", args.name))?;
            let current = match (args.target, args.run_id) {
                (Some(target), None) => latest_run(&target)?
                    .ok_or_else(|| anyhow::anyhow!("no saved runs found for target {target}"))?,
                (None, Some(run_id)) => get_run(&run_id)?
                    .ok_or_else(|| anyhow::anyhow!("failed to find saved run for id {run_id}"))?,
                (None, None) => latest_run(&baseline.target)?.ok_or_else(|| {
                    anyhow::anyhow!("no saved runs found for target {}", baseline.target)
                })?,
                (Some(_), Some(_)) => {
                    anyhow::bail!("use either --target or --run-id when checking a baseline")
                }
            };
            let thresholds = BaselineThresholds {
                max_ping_regression_ms: args.thresholds.max_ping_regression_ms,
                max_packet_loss_regression_pct: args.thresholds.max_packet_loss_regression_pct,
                max_dns_regression_ms: args.thresholds.max_dns_regression_ms,
                max_download_regression_pct: args.thresholds.max_download_regression_pct,
                max_upload_regression_pct: args.thresholds.max_upload_regression_pct,
            };

            Ok(BaselineCommandOutput::Check {
                evaluation: Box::new(evaluate_baseline(baseline, current, thresholds)),
                json: args.json,
            })
        }
    }
}

fn thresholds_from_args(args: &BaselineThresholdArgs) -> BaselineThresholds {
    BaselineThresholds {
        max_ping_regression_ms: args.max_ping_regression_ms,
        max_packet_loss_regression_pct: args.max_packet_loss_regression_pct,
        max_dns_regression_ms: args.max_dns_regression_ms,
        max_download_regression_pct: args.max_download_regression_pct,
        max_upload_regression_pct: args.max_upload_regression_pct,
    }
}

fn default_thresholds() -> BaselineThresholds {
    BaselineThresholds {
        max_ping_regression_ms: 20.0,
        max_packet_loss_regression_pct: 2.0,
        max_dns_regression_ms: 20.0,
        max_download_regression_pct: 25.0,
        max_upload_regression_pct: 25.0,
    }
}

fn build_trend_output(args: TrendArgs) -> Result<TrendCommandOutput> {
    let summary = summarize_trend(&args.target, args.limit)?.ok_or_else(|| {
        anyhow::anyhow!(
            "need at least two saved runs for target {} to summarize trend",
            args.target
        )
    })?;

    Ok(TrendCommandOutput {
        summary,
        json: args.json,
    })
}

fn print_baseline_output(output: BaselineCommandOutput) -> Result<()> {
    match output {
        BaselineCommandOutput::Set { baseline, json } => {
            if json {
                println!("{}", serde_json::to_string_pretty(&baseline)?);
            } else {
                println!("Saved baseline: {} ({})", baseline.name, baseline.run_id);
            }
        }
        BaselineCommandOutput::List { baselines, json } => {
            if json {
                println!("{}", serde_json::to_string_pretty(&baselines)?);
            } else {
                println!("{}", format_baselines(&baselines));
            }
        }
        BaselineCommandOutput::Check { evaluation, json } => {
            if json {
                println!("{}", serde_json::to_string_pretty(&evaluation)?);
            } else {
                println!("{}", format_baseline_evaluation(&evaluation));
            }
        }
    }

    Ok(())
}

fn print_trend_output(output: TrendCommandOutput) -> Result<()> {
    if output.json {
        println!("{}", serde_json::to_string_pretty(&output.summary)?);
    } else {
        println!("{}", format_trend(&output.summary));
    }

    Ok(())
}

fn print_output(output: &Result<RunOutput, anyhow::Error>, json: bool) -> Result<()> {
    if json {
        let output = match output {
            Ok(output) => serde_json::to_string_pretty(output)?,
            Err(error) => serde_json::to_string_pretty(&serde_json::json!({
                "error": error.to_string(),
            }))?,
        };
        println!("{output}");
        return Ok(());
    }

    match output {
        Ok(output) => {
            println!("{}", format_report(&output.run.report));
            println!("Saved run: {}", output.run.id);
            if let Some(comparison) = &output.comparison {
                println!("Comparison");
                println!("{}", format_comparison(comparison));
            }
            if let Some(evaluation) = &output.baseline_evaluation {
                println!("Baseline");
                println!("{}", format_baseline_evaluation(evaluation));
            }
        }
        Err(error) => eprintln!("Probe failed: {error}"),
    }

    Ok(())
}
