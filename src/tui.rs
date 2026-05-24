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
    widgets::{Block, Borders, Paragraph, Row, Table, Wrap},
    Frame, Terminal,
};

use crate::probe::{format_report, run_probe_suite, BandwidthSummary, ProbeOptions, ProbeReport};
use crate::storage::{
    compare_reports, format_comparison, format_history, format_trend, latest_run, list_runs,
    save_run, summarize_trend, RunComparison, StoredRun, TrendSummary,
};
use crate::version;

pub async fn run_tui(options: ProbeOptions, interval_seconds: u64) -> Result<()> {
    let mut terminal = setup_terminal()?;
    let mut state = TuiState::new(options.target.clone(), interval_seconds);

    loop {
        state.status = "Collecting measurements...".to_string();
        draw(&mut terminal, &state)?;

        match run_probe_suite(&options).await {
            Ok(report) => {
                let comparison = latest_run(&options.target)?
                    .map(|previous| compare_reports(&previous.report, &report));
                save_run(&report)?;
                state.report = Some(report);
                state.comparison = comparison;
                state.history = list_runs(Some(&options.target), 5)?;
                state.trend = summarize_trend(&options.target, 5)?;
                state.error = None;
                state.refresh_count += 1;
                state.status =
                    "q quit | r refresh | tab next view | 1 overview | 2 details | 3 history"
                        .to_string();
            }
            Err(error) => {
                state.error = Some(error.to_string());
                state.status = "Probe run failed. Press r to retry or q to quit.".to_string();
            }
        }

        let wait_until = Instant::now() + Duration::from_secs(interval_seconds);
        loop {
            draw(&mut terminal, &state)?;

            if event::poll(Duration::from_millis(200))? {
                let input = event::read()?;
                if let Event::Key(key) = input {
                    if key.kind == KeyEventKind::Press {
                        match key.code {
                            KeyCode::Char('q') => {
                                restore_terminal(&mut terminal)?;
                                return Ok(());
                            }
                            KeyCode::Char('r') => break,
                            KeyCode::Char('1') => state.view = TuiView::Overview,
                            KeyCode::Char('2') => state.view = TuiView::Details,
                            KeyCode::Char('3') => state.view = TuiView::History,
                            KeyCode::Tab => state.view = state.view.next(),
                            _ => {}
                        }
                    }
                }
            }

            if Instant::now() >= wait_until {
                break;
            }
        }
    }
}

pub fn smoke_tui(options: &ProbeOptions, interval_seconds: u64) -> Result<String> {
    let state = TuiState::new(options.target.clone(), interval_seconds);
    let snapshot = format_tui_snapshot(&state);

    if !snapshot.contains("Starting PantheonProbe TUI")
        || !snapshot.contains("Views: 1 overview | 2 details | 3 history")
    {
        anyhow::bail!("tui smoke snapshot did not include expected dashboard chrome");
    }

    Ok(snapshot)
}

#[derive(Debug, Clone, Copy)]
enum TuiView {
    Overview,
    Details,
    History,
}

impl TuiView {
    fn next(self) -> Self {
        match self {
            Self::Overview => Self::Details,
            Self::Details => Self::History,
            Self::History => Self::Overview,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Details => "details",
            Self::History => "history",
        }
    }
}

struct TuiState {
    target: String,
    interval_seconds: u64,
    refresh_count: u64,
    view: TuiView,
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
            "Refresh every {}s | completed runs: {}",
            state.interval_seconds, state.refresh_count
        ),
        "Views: 1 overview | 2 details | 3 history".to_string(),
        state.status.clone(),
    ]
    .join("\n")
}

impl TuiState {
    fn new(target: String, interval_seconds: u64) -> Self {
        Self {
            target,
            interval_seconds,
            refresh_count: 0,
            view: TuiView::Overview,
            status: "Starting PantheonProbe TUI...".to_string(),
            report: None,
            comparison: None,
            history: Vec::new(),
            trend: None,
            error: None,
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
                "Refresh every {}s | completed runs: {} | q quit | r refresh | tab next | 1/2/3 views",
                state.interval_seconds, state.refresh_count
            )),
        ])
        .block(styled_block("Command deck", Color::Cyan));
        frame.render_widget(header, layout[0]);

        draw_metrics(frame, layout[1], state);

        match state.view {
            TuiView::Overview => draw_overview(frame, layout[2], state),
            TuiView::Details => draw_details(frame, layout[2], state),
            TuiView::History => draw_history(frame, layout[2], state),
        }

        let footer = Paragraph::new(Line::from(state.status.clone()))
            .style(Style::default().fg(status_color(state)))
            .block(styled_block("Status", status_color(state)));
        frame.render_widget(footer, layout[3]);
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

fn format_context_panel(state: &TuiState) -> String {
    let mut sections = Vec::new();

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
