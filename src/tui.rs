use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Row, Table, Wrap},
    Frame, Terminal,
};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::probe::{
    format_report, run_probe_suite_with_progress, BandwidthSummary, ProbeOptions, ProbeReport,
    ProbeStage,
};
use crate::storage::{
    compare_reports, format_comparison, format_history, format_trend, latest_run, list_runs,
    save_run, summarize_trend, RunComparison, StoredRun, TrendSummary,
};
use crate::version;

const MIN_INTERVAL_SECONDS: u64 = 1;
const MAX_INTERVAL_SECONDS: u64 = 3_600;

pub async fn run_tui(options: ProbeOptions, interval_seconds: u64) -> Result<()> {
    let mut terminal = setup_terminal()?;
    let mut state = TuiState::new(&options, interval_seconds);
    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let mut probe_task: Option<JoinHandle<()>> = None;
    let mut next_run_id = 1_u64;
    let mut next_refresh_at = Instant::now();

    loop {
        while let Ok(event) = events_rx.try_recv() {
            if apply_probe_event(&mut state, event)? {
                probe_task = None;
                next_refresh_at = Instant::now() + Duration::from_secs(state.interval_seconds);
            }
        }

        if !state.active_probe && !state.paused && Instant::now() >= next_refresh_at {
            probe_task = Some(spawn_probe_run(
                next_run_id,
                options.clone(),
                events_tx.clone(),
            ));
            state.start_probe(next_run_id);
            next_run_id += 1;
        }

        draw(&mut terminal, &state)?;

        if event::poll(Duration::from_millis(200))? {
            let input = event::read()?;
            if let Event::Key(key) = input {
                if key.kind == KeyEventKind::Press {
                    match handle_key(&mut state, key.code) {
                        TuiAction::Quit => {
                            if let Some(task) = probe_task.take() {
                                task.abort();
                            }
                            restore_terminal(&mut terminal)?;
                            return Ok(());
                        }
                        TuiAction::Refresh => {
                            if state.active_probe {
                                state.status = "Probe already running. Press c to cancel it first."
                                    .to_string();
                            } else {
                                probe_task = Some(spawn_probe_run(
                                    next_run_id,
                                    options.clone(),
                                    events_tx.clone(),
                                ));
                                state.start_probe(next_run_id);
                                next_run_id += 1;
                            }
                        }
                        TuiAction::Cancel => {
                            if let Some(task) = probe_task.take() {
                                task.abort();
                                state.cancel_probe();
                                next_refresh_at =
                                    Instant::now() + Duration::from_secs(state.interval_seconds);
                            } else {
                                state.status = "No active probe to cancel.".to_string();
                            }
                        }
                        TuiAction::Continue => {}
                    }
                }
            }
        }
    }
}

pub fn smoke_tui(options: &ProbeOptions, interval_seconds: u64) -> Result<String> {
    let state = TuiState::new(options, interval_seconds);
    let snapshot = format_tui_snapshot(&state);

    if !snapshot.contains("Starting PantheonProbe TUI")
        || !snapshot.contains("Views: 1 overview | 2 details | 3 history | 4 controls")
        || !snapshot.contains("Controls: space pause/resume | ? help | +/- interval")
        || !snapshot.contains("c cancel")
    {
        anyhow::bail!("tui smoke snapshot did not include expected dashboard chrome");
    }

    Ok(snapshot)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TuiView {
    Overview,
    Details,
    History,
    Controls,
}

impl TuiView {
    fn next(self) -> Self {
        match self {
            Self::Overview => Self::Details,
            Self::Details => Self::History,
            Self::History => Self::Controls,
            Self::Controls => Self::Overview,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Details => "details",
            Self::History => "history",
            Self::Controls => "controls",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TuiAction {
    Continue,
    Cancel,
    Refresh,
    Quit,
}

enum TuiProbeEvent {
    Stage {
        run_id: u64,
        stage: ProbeStage,
    },
    Complete {
        run_id: u64,
        result: Box<std::result::Result<ProbeReport, String>>,
    },
}

struct TuiState {
    target: String,
    profile: String,
    provider: String,
    endpoint: String,
    samples: u32,
    bandwidth_runs: u32,
    warmup_runs: u32,
    download_streams: u32,
    upload_streams: u32,
    transfer_timeout_seconds: u64,
    interval_seconds: u64,
    refresh_count: u64,
    view: TuiView,
    paused: bool,
    show_help: bool,
    active_probe: bool,
    active_run_id: Option<u64>,
    current_stage: Option<ProbeStage>,
    stage_log: Vec<ProbeStage>,
    status: String,
    report: Option<ProbeReport>,
    comparison: Option<RunComparison>,
    history: Vec<StoredRun>,
    trend: Option<TrendSummary>,
    error: Option<String>,
}

fn format_tui_snapshot(state: &TuiState) -> String {
    [
        version::short_banner(&state.target),
        format!(
            "Mode: {} | refresh every {}s | completed runs: {}",
            if state.paused { "paused" } else { "running" },
            state.interval_seconds,
            state.refresh_count
        ),
        "Views: 1 overview | 2 details | 3 history | 4 controls".to_string(),
        "Controls: space pause/resume | ? help | +/- interval | r refresh | c cancel | q quit"
            .to_string(),
        state.status.clone(),
    ]
    .join("\n")
}

impl TuiState {
    fn new(options: &ProbeOptions, interval_seconds: u64) -> Self {
        Self {
            target: options.target.clone(),
            profile: options.profile.to_string(),
            provider: options.bandwidth.provider.to_string(),
            endpoint: options
                .bandwidth
                .endpoint
                .clone()
                .unwrap_or_else(|| "auto".to_string()),
            samples: options.samples,
            bandwidth_runs: options.bandwidth.runs,
            warmup_runs: options.bandwidth.warmup_runs,
            download_streams: options.bandwidth.download_streams,
            upload_streams: options.bandwidth.upload_streams,
            transfer_timeout_seconds: options.bandwidth.transfer_timeout_seconds,
            interval_seconds: clamp_interval(interval_seconds),
            refresh_count: 0,
            view: TuiView::Overview,
            paused: false,
            show_help: false,
            active_probe: false,
            active_run_id: None,
            current_stage: None,
            stage_log: Vec::new(),
            status: "Starting PantheonProbe TUI...".to_string(),
            report: None,
            comparison: None,
            history: Vec::new(),
            trend: None,
            error: None,
        }
    }

    fn start_probe(&mut self, run_id: u64) {
        self.active_probe = true;
        self.active_run_id = Some(run_id);
        self.current_stage = Some(ProbeStage::Starting);
        self.stage_log.clear();
        self.error = None;
        self.status = "Probe running in background. Press c to cancel.".to_string();
    }

    fn cancel_probe(&mut self) {
        self.active_probe = false;
        self.active_run_id = None;
        self.current_stage = None;
        self.status = "Probe cancelled. Press r to start a fresh run.".to_string();
    }
}

fn handle_key(state: &mut TuiState, code: KeyCode) -> TuiAction {
    match code {
        KeyCode::Char('q') => TuiAction::Quit,
        KeyCode::Char('r') => {
            state.status = "Manual refresh requested...".to_string();
            TuiAction::Refresh
        }
        KeyCode::Char('c') => TuiAction::Cancel,
        KeyCode::Char('1') => {
            state.view = TuiView::Overview;
            TuiAction::Continue
        }
        KeyCode::Char('2') => {
            state.view = TuiView::Details;
            TuiAction::Continue
        }
        KeyCode::Char('3') => {
            state.view = TuiView::History;
            TuiAction::Continue
        }
        KeyCode::Char('4') => {
            state.view = TuiView::Controls;
            TuiAction::Continue
        }
        KeyCode::Tab => {
            state.view = state.view.next();
            TuiAction::Continue
        }
        KeyCode::Char(' ') => {
            state.paused = !state.paused;
            state.status = controls_status(state);
            TuiAction::Continue
        }
        KeyCode::Char('?') | KeyCode::Char('h') => {
            state.show_help = !state.show_help;
            TuiAction::Continue
        }
        KeyCode::Esc => {
            state.show_help = false;
            TuiAction::Continue
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            state.interval_seconds = clamp_interval(state.interval_seconds + 5);
            state.status = controls_status(state);
            TuiAction::Continue
        }
        KeyCode::Char('-') | KeyCode::Char('_') => {
            state.interval_seconds = clamp_interval(state.interval_seconds.saturating_sub(5));
            state.status = controls_status(state);
            TuiAction::Continue
        }
        _ => TuiAction::Continue,
    }
}

fn controls_status(state: &TuiState) -> String {
    let mode = if state.paused { "paused" } else { "running" };
    format!("{mode} | space pause/resume | ? help | +/- interval | r refresh | c cancel | q quit")
}

fn clamp_interval(interval_seconds: u64) -> u64 {
    interval_seconds.clamp(MIN_INTERVAL_SECONDS, MAX_INTERVAL_SECONDS)
}

fn spawn_probe_run(
    run_id: u64,
    options: ProbeOptions,
    events: mpsc::UnboundedSender<TuiProbeEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let progress_events = events.clone();
        let result = run_probe_suite_with_progress(&options, move |stage| {
            let _ = progress_events.send(TuiProbeEvent::Stage { run_id, stage });
        })
        .await
        .map_err(|error| error.to_string());

        let _ = events.send(TuiProbeEvent::Complete {
            run_id,
            result: Box::new(result),
        });
    })
}

fn apply_probe_event(state: &mut TuiState, event: TuiProbeEvent) -> Result<bool> {
    match event {
        TuiProbeEvent::Stage { run_id, stage } => {
            if state.active_run_id == Some(run_id) {
                state.current_stage = Some(stage);
                if !state.stage_log.contains(&stage) {
                    state.stage_log.push(stage);
                }
                state.status = format!("{}: {}", stage.label(), stage.detail());
            }
            Ok(false)
        }
        TuiProbeEvent::Complete { run_id, result } => {
            if state.active_run_id != Some(run_id) {
                return Ok(false);
            }

            state.active_probe = false;
            state.active_run_id = None;
            state.current_stage = Some(ProbeStage::Complete);

            match *result {
                Ok(report) => {
                    let comparison = latest_run(&state.target)?
                        .map(|previous| compare_reports(&previous.report, &report));
                    save_run(&report)?;
                    state.report = Some(report);
                    state.comparison = comparison;
                    state.history = list_runs(Some(&state.target), 5)?;
                    state.trend = summarize_trend(&state.target, 5)?;
                    state.error = None;
                    state.refresh_count += 1;
                    state.status = controls_status(state);
                }
                Err(error) => {
                    state.error = Some(error);
                    state.status = "Probe run failed. Press r to retry or q to quit.".to_string();
                }
            }

            Ok(true)
        }
    }
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok(terminal)
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    Ok(())
}

fn draw(terminal: &mut Terminal<CrosstermBackend<Stdout>>, state: &TuiState) -> Result<()> {
    terminal.draw(|frame| {
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4),
                Constraint::Length(7),
                Constraint::Min(10),
                Constraint::Length(3),
            ])
            .split(frame.area());

        let header = Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    version::short_banner(&state.target),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    format!("view: {}", state.view.label()),
                    Style::default().fg(Color::Yellow),
                ),
            ]),
            Line::from(format!(
                "{} | refresh {}s | completed runs: {} | tab next | ? help | 1/2/3/4 views",
                mode_label(state),
                state.interval_seconds,
                state.refresh_count
            )),
        ])
        .block(styled_block("Command deck", Color::Cyan));
        frame.render_widget(header, layout[0]);

        draw_metrics(frame, layout[1], state);

        match state.view {
            TuiView::Overview => draw_overview(frame, layout[2], state),
            TuiView::Details => draw_details(frame, layout[2], state),
            TuiView::History => draw_history(frame, layout[2], state),
            TuiView::Controls => draw_controls(frame, layout[2], state),
        }

        let footer = Paragraph::new(Line::from(state.status.clone()))
            .style(Style::default().fg(status_color(state)))
            .block(styled_block("Status", status_color(state)));
        frame.render_widget(footer, layout[3]);

        if state.show_help {
            draw_help_overlay(frame, frame.area());
        }
    })?;

    Ok(())
}

fn draw_metrics(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let cards = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
        ])
        .split(area);

    let (ping, loss, download, upload) = metric_values(state.report.as_ref());
    draw_metric_card(
        frame,
        cards[0],
        "latency",
        ping,
        "lower is better",
        Color::Cyan,
    );
    draw_metric_card(
        frame,
        cards[1],
        "packet loss",
        loss,
        "stability signal",
        Color::Magenta,
    );
    draw_metric_card(
        frame,
        cards[2],
        "download",
        download,
        "median throughput",
        Color::Green,
    );
    draw_metric_card(
        frame,
        cards[3],
        "upload",
        upload,
        "median throughput",
        Color::Yellow,
    );
}

fn draw_overview(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let body_layout = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(68), Constraint::Percentage(32)])
        .split(area);

    let left = match (&state.report, &state.error) {
        (_, Some(error)) => format!("Probe error\n\n{error}"),
        (_, None) if state.active_probe => format_live_probe(state),
        (Some(report), None) => format_overview(report, state.comparison.as_ref()),
        (None, None) => "Waiting for first probe run...\n\nThe dashboard will populate latency, DNS, bandwidth, trend, and history after the first refresh.".to_string(),
    };

    let overview = Paragraph::new(left)
        .block(styled_block("Live summary", Color::Cyan))
        .wrap(Wrap { trim: false });
    frame.render_widget(overview, body_layout[0]);

    let context = format_context_panel(state);
    let side_panel = Paragraph::new(context)
        .block(styled_block("Context", Color::Blue))
        .wrap(Wrap { trim: false });
    frame.render_widget(side_panel, body_layout[1]);
}

fn draw_details(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let body_text = match (&state.report, &state.error) {
        (_, Some(error)) => format!("Probe error\n\n{error}"),
        (Some(report), None) => format_report(report),
        (None, None) => "Waiting for first probe run...".to_string(),
    };

    let details = Paragraph::new(body_text)
        .block(styled_block("Full report", Color::Green))
        .wrap(Wrap { trim: false });
    frame.render_widget(details, area);
}

fn draw_history(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
        .split(area);

    let history_rows = state.history.iter().map(|run| {
        let bandwidth = run.report.bandwidth.value.as_ref();
        Row::new(vec![
            run.id.clone(),
            format_optional_ms(run.report.ping.value.as_ref().and_then(|ping| ping.avg_ms)),
            bandwidth
                .map(|value| format!("{:.2}", value.download_mbps))
                .unwrap_or_else(|| "n/a".to_string()),
            bandwidth
                .map(|value| format!("{:.2}", value.upload_mbps))
                .unwrap_or_else(|| "n/a".to_string()),
        ])
    });

    let table = Table::new(
        history_rows,
        [
            Constraint::Percentage(46),
            Constraint::Percentage(18),
            Constraint::Percentage(18),
            Constraint::Percentage(18),
        ],
    )
    .header(
        Row::new(vec!["run", "ping", "down", "up"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(styled_block("Recent runs", Color::Yellow));
    frame.render_widget(table, columns[0]);

    let trend = state
        .trend
        .as_ref()
        .map(format_trend)
        .unwrap_or_else(|| "Trend needs at least two saved runs for this target.".to_string());
    let trend_panel = Paragraph::new(trend)
        .block(styled_block("Trend", Color::Magenta))
        .wrap(Wrap { trim: false });
    frame.render_widget(trend_panel, columns[1]);
}

fn draw_controls(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(area);

    let controls = vec![
        Line::from("space  pause or resume auto refresh"),
        Line::from("r      run a measurement immediately"),
        Line::from("c      cancel the active background probe"),
        Line::from("+ / =  increase refresh interval by 5 seconds"),
        Line::from("- / _  decrease refresh interval by 5 seconds"),
        Line::from("? / h  toggle help overlay"),
        Line::from("esc    close help overlay"),
        Line::from("tab    cycle views"),
        Line::from("q      quit"),
    ];
    let controls_panel = Paragraph::new(controls)
        .block(styled_block("Keyboard", Color::Cyan))
        .wrap(Wrap { trim: false });
    frame.render_widget(controls_panel, columns[0]);

    let runtime = vec![
        Line::from(format!("target: {}", state.target)),
        Line::from(format!("profile: {}", state.profile)),
        Line::from(format!("provider: {}", state.provider)),
        Line::from(format!("endpoint: {}", state.endpoint)),
        Line::from(format!("ping samples: {}", state.samples)),
        Line::from(format!(
            "bandwidth runs: {} (+{} warmup)",
            state.bandwidth_runs, state.warmup_runs
        )),
        Line::from(format!(
            "streams: {} down / {} up",
            state.download_streams, state.upload_streams
        )),
        Line::from(format!(
            "transfer timeout: {}s",
            state.transfer_timeout_seconds
        )),
        Line::from(format!(
            "refresh: {}s ({})",
            state.interval_seconds,
            mode_label(state)
        )),
    ];
    let runtime_panel = Paragraph::new(runtime)
        .block(styled_block("Runtime config", Color::Blue))
        .wrap(Wrap { trim: false });
    frame.render_widget(runtime_panel, columns[1]);
}

fn draw_help_overlay(frame: &mut Frame<'_>, area: Rect) {
    let popup = centered_rect(72, 12, area);
    let help = Paragraph::new(vec![
        Line::from(Span::styled(
            "PantheonProbe controls",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("space toggles pause/resume, while r starts a measurement immediately."),
        Line::from("c cancels an active background probe without closing the dashboard."),
        Line::from("+ and - tune the refresh cadence without restarting the dashboard."),
        Line::from("tab cycles views, or use 1 overview, 2 details, 3 history, 4 controls."),
        Line::from("? or h closes this help overlay. esc also closes it. q quits."),
    ])
    .block(styled_block("Help", Color::Cyan))
    .wrap(Wrap { trim: false });

    frame.render_widget(Clear, popup);
    frame.render_widget(help, popup);
}

fn draw_metric_card(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    value: String,
    detail: &str,
    color: Color,
) {
    let card = Paragraph::new(vec![
        Line::from(Span::styled(
            value,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            detail.to_string(),
            Style::default().fg(Color::Gray),
        )),
    ])
    .block(styled_block(title, color));
    frame.render_widget(card, area);
}

fn format_overview(report: &ProbeReport, comparison: Option<&RunComparison>) -> String {
    let ping = report.ping.value.as_ref();
    let dns = report.dns.value.as_ref();
    let bandwidth = report.bandwidth.value.as_ref();
    let mut lines = vec![
        format!("target: {}", report.target),
        format!("profile: {} | samples: {}", report.profile, report.samples),
        format!(
            "latency: {} avg | {} median | packet loss {}",
            format_optional_ms(ping.and_then(|value| value.avg_ms)),
            format_optional_ms(ping.and_then(|value| value.median_ms)),
            ping.map(|value| format!("{:.2}%", value.packet_loss_pct))
                .unwrap_or_else(|| "unavailable".to_string())
        ),
        format!(
            "dns: {} | addresses: {}",
            format_optional_ms(dns.map(|value| value.resolution_time_ms)),
            dns.map(|value| value.addresses.join(", "))
                .unwrap_or_else(|| "unavailable".to_string())
        ),
        format_bandwidth_line(bandwidth),
    ];

    if let Some(comparison) = comparison {
        lines.push(String::new());
        lines.push("since previous run".to_string());
        lines.push(format!(
            "ping avg: {} | packet loss: {}",
            format_signed(comparison.ping_avg_delta_ms, "ms"),
            format_signed(comparison.packet_loss_delta_pct, "pct")
        ));
        lines.push(format!(
            "download: {} | upload: {}",
            format_signed(comparison.download_delta_mbps, "Mbps"),
            format_signed(comparison.upload_delta_mbps, "Mbps")
        ));
    }

    lines.join("\n")
}

fn format_live_probe(state: &TuiState) -> String {
    let mut lines = vec![
        format!("target: {}", state.target),
        format!("profile: {} | samples: {}", state.profile, state.samples),
        "probe is running in the background; controls remain active".to_string(),
    ];

    if let Some(stage) = state.current_stage {
        lines.push(String::new());
        lines.push(format!("current stage: {}", stage.label()));
        lines.push(stage.detail().to_string());
    }

    if !state.stage_log.is_empty() {
        lines.push(String::new());
        lines.push("stages seen".to_string());
        lines.extend(
            state
                .stage_log
                .iter()
                .map(|stage| format!("- {}", stage.label())),
        );
    }

    lines.join("\n")
}

fn format_context_panel(state: &TuiState) -> String {
    let mut sections = Vec::new();

    if state.active_probe {
        sections.push(format_probe_progress(state));
    }

    if let Some(trend) = &state.trend {
        sections.push(format_trend(trend));
    } else {
        sections.push("Trend: waiting for at least two saved runs.".to_string());
    }

    if let Some(comparison) = &state.comparison {
        sections.push(format_comparison(comparison));
    }

    if state.history.is_empty() {
        sections.push("No saved history yet.".to_string());
    } else {
        sections.push(format!("Recent runs\n{}", format_history(&state.history)));
    }

    sections.join("\n\n")
}

fn format_probe_progress(state: &TuiState) -> String {
    let stage = state
        .current_stage
        .map(|stage| format!("{}: {}", stage.label(), stage.detail()))
        .unwrap_or_else(|| "starting: Preparing probe suite".to_string());
    let seen = if state.stage_log.is_empty() {
        "none yet".to_string()
    } else {
        state
            .stage_log
            .iter()
            .map(|stage| stage.label())
            .collect::<Vec<_>>()
            .join(" -> ")
    };

    format!("Live probe\ncurrent: {stage}\nseen: {seen}")
}

fn metric_values(report: Option<&ProbeReport>) -> (String, String, String, String) {
    let ping = report.and_then(|report| report.ping.value.as_ref());
    let bandwidth = report.and_then(|report| report.bandwidth.value.as_ref());

    (
        format_optional_ms(ping.and_then(|value| value.avg_ms)),
        ping.map(|value| format!("{:.2}%", value.packet_loss_pct))
            .unwrap_or_else(|| "waiting".to_string()),
        bandwidth
            .map(|value| format!("{:.2} Mbps", value.download_mbps))
            .unwrap_or_else(|| "waiting".to_string()),
        bandwidth
            .map(|value| format!("{:.2} Mbps", value.upload_mbps))
            .unwrap_or_else(|| "waiting".to_string()),
    )
}

fn format_bandwidth_line(bandwidth: Option<&BandwidthSummary>) -> String {
    bandwidth
        .map(|value| {
            format!(
                "bandwidth: {:.2} Mbps down | {:.2} Mbps up | endpoint {} | elapsed {:.2} ms",
                value.download_mbps, value.upload_mbps, value.endpoint, value.bandwidth_elapsed_ms
            )
        })
        .unwrap_or_else(|| "bandwidth: unavailable".to_string())
}

fn mode_label(state: &TuiState) -> &'static str {
    if state.active_probe {
        "probing"
    } else if state.paused {
        "paused"
    } else {
        "running"
    }
}

fn styled_block(title: &str, color: Color) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(color))
        .title(Span::styled(
            title.to_string(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ))
}

fn status_color(state: &TuiState) -> Color {
    if state.error.is_some() {
        Color::Red
    } else if state.active_probe {
        Color::Cyan
    } else if state.paused {
        Color::Blue
    } else if state.report.is_some() {
        Color::Green
    } else {
        Color::Yellow
    }
}

fn format_optional_ms(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.2} ms"))
        .unwrap_or_else(|| "waiting".to_string())
}

fn format_signed(value: Option<f64>, unit: &str) -> String {
    value
        .map(|value| format!("{value:+.2} {unit}"))
        .unwrap_or_else(|| "unavailable".to_string())
}

fn centered_rect(width_percent: u16, height: u16, area: Rect) -> Rect {
    let width = area.width.saturating_mul(width_percent).saturating_div(100);
    let x_margin = area.width.saturating_sub(width) / 2;
    let height = height.min(area.height);
    let y_margin = area.height.saturating_sub(height) / 2;

    Rect {
        x: area.x + x_margin,
        y: area.y + y_margin,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{
        BandwidthConfig, BandwidthEndpoint, BandwidthProviderPreset, MeasurementProfile,
    };

    fn probe_options() -> ProbeOptions {
        ProbeOptions {
            target: "1.1.1.1".to_string(),
            profile: MeasurementProfile::Standard,
            samples: 5,
            bandwidth: BandwidthConfig {
                provider: BandwidthProviderPreset::Cloudflare,
                endpoint: None,
                endpoints: vec![BandwidthEndpoint {
                    name: "global".to_string(),
                    download_url: "https://speed.cloudflare.com/__down?bytes=1".to_string(),
                    upload_url: "https://speed.cloudflare.com/__up".to_string(),
                }],
                download_size_bytes: 4_000_000,
                upload_size_bytes: 1_000_000,
                runs: 3,
                warmup_runs: 1,
                transfer_attempts: 2,
                transfer_timeout_seconds: 30,
                download_streams: 2,
                upload_streams: 2,
                target_transfer_duration_ms: 2_500,
                max_download_size_bytes: 32_000_000,
                max_upload_size_bytes: 8_000_000,
            },
        }
    }

    #[test]
    fn tab_cycles_through_tui_views() {
        let mut state = TuiState::new(&probe_options(), 30);

        assert_eq!(state.view, TuiView::Overview);
        assert_eq!(handle_key(&mut state, KeyCode::Tab), TuiAction::Continue);
        assert_eq!(state.view, TuiView::Details);
        assert_eq!(handle_key(&mut state, KeyCode::Tab), TuiAction::Continue);
        assert_eq!(state.view, TuiView::History);
        assert_eq!(handle_key(&mut state, KeyCode::Tab), TuiAction::Continue);
        assert_eq!(state.view, TuiView::Controls);
        assert_eq!(handle_key(&mut state, KeyCode::Tab), TuiAction::Continue);
        assert_eq!(state.view, TuiView::Overview);
    }

    #[test]
    fn interval_controls_are_clamped() {
        let mut state = TuiState::new(&probe_options(), 3_599);

        assert_eq!(
            handle_key(&mut state, KeyCode::Char('+')),
            TuiAction::Continue
        );
        assert_eq!(state.interval_seconds, MAX_INTERVAL_SECONDS);
        assert_eq!(
            handle_key(&mut state, KeyCode::Char('-')),
            TuiAction::Continue
        );
        assert_eq!(state.interval_seconds, 3_595);

        state.interval_seconds = 3;
        assert_eq!(
            handle_key(&mut state, KeyCode::Char('-')),
            TuiAction::Continue
        );
        assert_eq!(state.interval_seconds, MIN_INTERVAL_SECONDS);
    }

    #[test]
    fn pause_and_help_keys_toggle_state() {
        let mut state = TuiState::new(&probe_options(), 30);

        assert_eq!(
            handle_key(&mut state, KeyCode::Char(' ')),
            TuiAction::Continue
        );
        assert!(state.paused);
        assert!(state.status.contains("paused"));

        assert_eq!(
            handle_key(&mut state, KeyCode::Char('?')),
            TuiAction::Continue
        );
        assert!(state.show_help);
        assert_eq!(handle_key(&mut state, KeyCode::Esc), TuiAction::Continue);
        assert!(!state.show_help);
    }

    #[test]
    fn probe_stage_events_update_live_state() {
        let mut state = TuiState::new(&probe_options(), 30);
        state.start_probe(7);

        let completed = apply_probe_event(
            &mut state,
            TuiProbeEvent::Stage {
                run_id: 7,
                stage: ProbeStage::Dns,
            },
        )
        .expect("stage event should apply");

        assert!(!completed);
        assert!(state.active_probe);
        assert_eq!(state.current_stage, Some(ProbeStage::Dns));
        assert_eq!(state.stage_log, vec![ProbeStage::Dns]);
        assert!(state.status.contains("Resolving target addresses"));
    }

    #[test]
    fn stale_probe_events_are_ignored() {
        let mut state = TuiState::new(&probe_options(), 30);
        state.start_probe(7);

        let completed = apply_probe_event(
            &mut state,
            TuiProbeEvent::Stage {
                run_id: 8,
                stage: ProbeStage::BandwidthDownload,
            },
        )
        .expect("stale stage event should be harmless");

        assert!(!completed);
        assert_eq!(state.current_stage, Some(ProbeStage::Starting));
        assert!(state.stage_log.is_empty());
    }

    #[test]
    fn cancel_clears_active_probe_state() {
        let mut state = TuiState::new(&probe_options(), 30);
        state.start_probe(7);
        state.cancel_probe();

        assert!(!state.active_probe);
        assert_eq!(state.active_run_id, None);
        assert_eq!(state.current_stage, None);
        assert!(state.status.contains("cancelled"));
    }
}
