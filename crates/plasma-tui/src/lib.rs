#![forbid(unsafe_code)]

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use plasma_core::{
    format_bytes, format_uptime, HostMetrics, ProcessInfo, ProcessStatus, Result, SortField,
    SortOrder,
};
use plasma_daemon::PlasmaClient;
use plasma_ipc::{IpcRequest, IpcResponse};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, Paragraph, Row, Sparkline, Table, TableState, Wrap,
};
use ratatui::Terminal;
use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
struct Theme {
    name: &'static str,
    accent: Color,
    online: Color,
    warn: Color,
    err: Color,
    muted: Color,
    border: Color,
    selected_bg: Color,
}

const THEMES: &[Theme] = &[
    Theme {
        name: "plasma",
        accent: Color::Cyan,
        online: Color::Green,
        warn: Color::Yellow,
        err: Color::Red,
        muted: Color::DarkGray,
        border: Color::Gray,
        selected_bg: Color::Rgb(24, 42, 62),
    },
    Theme {
        name: "midnight",
        accent: Color::LightBlue,
        online: Color::LightGreen,
        warn: Color::LightYellow,
        err: Color::LightRed,
        muted: Color::DarkGray,
        border: Color::Blue,
        selected_bg: Color::Rgb(20, 28, 52),
    },
    Theme {
        name: "amber",
        accent: Color::Rgb(251, 191, 36),
        online: Color::Rgb(163, 230, 53),
        warn: Color::Rgb(245, 158, 11),
        err: Color::Rgb(248, 113, 113),
        muted: Color::DarkGray,
        border: Color::Yellow,
        selected_bg: Color::Rgb(56, 40, 14),
    },
    Theme {
        name: "mono",
        accent: Color::White,
        online: Color::White,
        warn: Color::Gray,
        err: Color::Gray,
        muted: Color::DarkGray,
        border: Color::DarkGray,
        selected_bg: Color::Rgb(48, 48, 48),
    },
];

struct TuiState {
    processes: Vec<ProcessInfo>,
    host: HostMetrics,
    logs: Vec<String>,
    cpu_hist: VecDeque<u64>,
    mem_hist: VecDeque<u64>,
    table_state: TableState,
    sort_field: SortField,
    sort_order: SortOrder,
    filter: String,
    filtering: bool,
    err_only: bool,
    paused_logs: bool,
    show_help: bool,
    theme_idx: usize,
    refresh_ms: u64,
    status_msg: String,
}

impl TuiState {
    fn new(refresh_ms: u64) -> Self {
        let mut ts = TableState::default();
        ts.select(Some(0));
        Self {
            processes: Vec::new(),
            host: HostMetrics::default(),
            logs: Vec::new(),
            cpu_hist: VecDeque::from(vec![0; 60]),
            mem_hist: VecDeque::from(vec![0; 60]),
            table_state: ts,
            sort_field: SortField::Id,
            sort_order: SortOrder::Asc,
            filter: String::new(),
            filtering: false,
            err_only: false,
            paused_logs: false,
            show_help: false,
            theme_idx: 0,
            refresh_ms: refresh_ms.clamp(250, 10_000),
            status_msg: String::new(),
        }
    }

    fn theme(&self) -> Theme {
        THEMES[self.theme_idx % THEMES.len()]
    }

    fn filtered_sorted(&self) -> Vec<ProcessInfo> {
        let f = self.filter.to_ascii_lowercase();
        let mut list: Vec<ProcessInfo> = self
            .processes
            .iter()
            .filter(|p| {
                f.is_empty()
                    || p.name.to_ascii_lowercase().contains(&f)
                    || p.namespace.to_ascii_lowercase().contains(&f)
                    || p.status.as_str().contains(&f)
            })
            .cloned()
            .collect();

        list.sort_by(|a, b| {
            let ord = match self.sort_field {
                SortField::Id => a.pm_id.cmp(&b.pm_id),
                SortField::Name => a.name.cmp(&b.name),
                SortField::Namespace => a.namespace.cmp(&b.namespace),
                SortField::Pid => a.pid.cmp(&b.pid),
                SortField::Cpu => a
                    .monit
                    .cpu_percent
                    .partial_cmp(&b.monit.cpu_percent)
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortField::Memory => a.monit.memory_bytes.cmp(&b.monit.memory_bytes),
                SortField::Uptime => a.uptime_started_ms.cmp(&b.uptime_started_ms),
                SortField::Status => a.status.as_str().cmp(b.status.as_str()),
                SortField::Restarts => a.restart_time.cmp(&b.restart_time),
            };
            if self.sort_order == SortOrder::Desc {
                ord.reverse()
            } else {
                ord
            }
        });
        list
    }

    fn selected_proc(&self) -> Option<ProcessInfo> {
        let list = self.filtered_sorted();
        let idx = self.table_state.selected()?;
        list.get(idx).cloned()
    }
}

/// launch the interactive ratatui dashboard (`plasma monit` / `plasma top`).
pub async fn run_dashboard(client: &PlasmaClient, refresh_ms: u64, log_lines: usize) -> Result<()> {
    client.ensure_daemon().await?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut state = TuiState::new(refresh_ms);
    let res = run_loop(&mut terminal, client, &mut state, log_lines).await;

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    res
}

async fn refresh_data(client: &PlasmaClient, state: &mut TuiState, log_lines: usize) {
    if let Ok(IpcResponse::Processes { processes }) = client.request(IpcRequest::List).await {
        state.processes = processes;
    }
    if let Ok(IpcResponse::SystemMetrics { metrics }) =
        client.request(IpcRequest::SystemMetrics).await
    {
        if state.cpu_hist.len() >= 60 {
            state.cpu_hist.pop_front();
        }
        state.cpu_hist.push_back(metrics.cpu_percent.round() as u64);
        if state.mem_hist.len() >= 60 {
            state.mem_hist.pop_front();
        }
        state.mem_hist.push_back(metrics.ram_percent.round() as u64);
        state.host = metrics;
    }
    if !state.paused_logs {
        let target = state
            .selected_proc()
            .map(|p| p.pm_id.to_string())
            .unwrap_or_else(|| "all".into());
        if let Ok(IpcResponse::LogsTail { entries }) = client
            .request(IpcRequest::LogsTail {
                target,
                lines: log_lines,
                out_only: false,
                err_only: state.err_only,
                filter_regex: None,
            })
            .await
        {
            let mut merged = Vec::new();
            for e in entries {
                for l in e.lines {
                    let tag = if e.stream == "err" { "err" } else { "out" };
                    merged.push(format!("[{}:{}:{}] {l}", e.name, e.pm_id, tag));
                }
            }
            let skip = merged.len().saturating_sub(log_lines);
            state.logs = merged.into_iter().skip(skip).collect();
        }
    }
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    client: &PlasmaClient,
    state: &mut TuiState,
    log_lines: usize,
) -> Result<()> {
    let mut last_tick = Instant::now() - Duration::from_secs(10);

    loop {
        if last_tick.elapsed() >= Duration::from_millis(state.refresh_ms) {
            refresh_data(client, state, log_lines).await;
            last_tick = Instant::now();
        }

        terminal.draw(|f| draw_ui(f, state))?;

        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if state.filtering {
                    match key.code {
                        KeyCode::Esc | KeyCode::Enter => state.filtering = false,
                        KeyCode::Backspace => {
                            state.filter.pop();
                        }
                        KeyCode::Char(c) => state.filter.push(c),
                        _ => {}
                    }
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('?') => state.show_help = !state.show_help,
                    KeyCode::Char('/') => state.filtering = true,
                    KeyCode::Char('t') => {
                        state.theme_idx = (state.theme_idx + 1) % THEMES.len();
                        state.status_msg = format!("theme: {}", state.theme().name);
                    }
                    KeyCode::Char('e') => {
                        state.err_only = !state.err_only;
                        last_tick = Instant::now() - Duration::from_secs(10);
                    }
                    KeyCode::Char(' ') => state.paused_logs = !state.paused_logs,
                    KeyCode::Char('+') | KeyCode::Char('=') => {
                        state.refresh_ms = state.refresh_ms.saturating_sub(250).max(250);
                        state.status_msg = format!("refresh: {}ms", state.refresh_ms);
                    }
                    KeyCode::Char('-') => {
                        state.refresh_ms = (state.refresh_ms + 250).min(10_000);
                        state.status_msg = format!("refresh: {}ms", state.refresh_ms);
                    }
                    KeyCode::Char('s') => {
                        state.sort_field = match state.sort_field {
                            SortField::Id => SortField::Name,
                            SortField::Name => SortField::Cpu,
                            SortField::Cpu => SortField::Memory,
                            SortField::Memory => SortField::Restarts,
                            SortField::Restarts => SortField::Status,
                            _ => SortField::Id,
                        };
                        state.status_msg =
                            format!("sort: {:?}", state.sort_field).to_ascii_lowercase();
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let len = state.filtered_sorted().len();
                        if len > 0 {
                            let next = state
                                .table_state
                                .selected()
                                .map(|i| (i + 1) % len)
                                .unwrap_or(0);
                            state.table_state.select(Some(next));
                            last_tick = Instant::now() - Duration::from_secs(10);
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        let len = state.filtered_sorted().len();
                        if len > 0 {
                            let prev = state
                                .table_state
                                .selected()
                                .map(|i| if i == 0 { len - 1 } else { i - 1 })
                                .unwrap_or(0);
                            state.table_state.select(Some(prev));
                            last_tick = Instant::now() - Duration::from_secs(10);
                        }
                    }
                    KeyCode::Char('r') => {
                        if let Some(p) = state.selected_proc() {
                            let _ = client
                                .request(IpcRequest::Restart {
                                    target: p.pm_id.to_string(),
                                    update_env: None,
                                })
                                .await;
                            state.status_msg = format!("restarted {} ({})", p.name, p.pm_id);
                            last_tick = Instant::now() - Duration::from_secs(10);
                        }
                    }
                    KeyCode::Char('R') => {
                        if let Some(p) = state.selected_proc() {
                            let _ = client
                                .request(IpcRequest::Reload {
                                    target: p.pm_id.to_string(),
                                    soft: true,
                                    force: false,
                                    update_env: None,
                                })
                                .await;
                            state.status_msg = format!("reloaded {} ({})", p.name, p.pm_id);
                            last_tick = Instant::now() - Duration::from_secs(10);
                        }
                    }
                    KeyCode::Char('x') => {
                        if let Some(p) = state.selected_proc() {
                            let _ = client
                                .request(IpcRequest::Stop {
                                    target: p.pm_id.to_string(),
                                })
                                .await;
                            state.status_msg = format!("stopped {} ({})", p.name, p.pm_id);
                            last_tick = Instant::now() - Duration::from_secs(10);
                        }
                    }
                    KeyCode::Char('d') => {
                        if let Some(p) = state.selected_proc() {
                            let _ = client
                                .request(IpcRequest::Delete {
                                    target: p.pm_id.to_string(),
                                })
                                .await;
                            state.status_msg = format!("deleted {} ({})", p.name, p.pm_id);
                            last_tick = Instant::now() - Duration::from_secs(10);
                        }
                    }
                    KeyCode::Char('0') => {
                        if let Some(p) = state.selected_proc() {
                            let _ = client
                                .request(IpcRequest::Reset {
                                    target: p.pm_id.to_string(),
                                })
                                .await;
                            state.status_msg = format!("reset {} ({})", p.name, p.pm_id);
                            last_tick = Instant::now() - Duration::from_secs(10);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn draw_ui(f: &mut ratatui::Frame, state: &mut TuiState) {
    let theme = state.theme();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),      // host graphs
            Constraint::Percentage(46), // process table
            Constraint::Min(8),         // logs + metadata
            Constraint::Length(1),      // status/help bar
        ])
        .split(f.area());

    // top row: cpu & memory sparklines
    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(chunks[0]);

    let cpu_data: Vec<u64> = state.cpu_hist.iter().copied().collect();
    let cpu_spark = Sparkline::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.border))
                .title(Span::styled(
                    format!(
                        " plasma · cpu {:.1}% ({} cores) ",
                        state.host.cpu_percent, state.host.cpu_count
                    ),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                )),
        )
        .style(Style::default().fg(theme.accent))
        .max(100)
        .data(&cpu_data);
    f.render_widget(cpu_spark, top_cols[0]);

    let mem_data: Vec<u64> = state.mem_hist.iter().copied().collect();
    let mem_spark = Sparkline::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.border))
                .title(Span::styled(
                    format!(
                        " ram {:.1}% ({}/{}) ",
                        state.host.ram_percent,
                        format_bytes(state.host.ram_used_bytes),
                        format_bytes(state.host.ram_total_bytes)
                    ),
                    Style::default()
                        .fg(theme.online)
                        .add_modifier(Modifier::BOLD),
                )),
        )
        .style(Style::default().fg(theme.online))
        .max(100)
        .data(&mem_data);
    f.render_widget(mem_spark, top_cols[1]);

    // middle: process table
    let rows_data = state.filtered_sorted();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let rows: Vec<Row> = rows_data
        .iter()
        .map(|p| {
            let st_color = match p.status {
                ProcessStatus::Online => theme.online,
                ProcessStatus::Launching | ProcessStatus::WaitingRestart => theme.warn,
                _ => theme.err,
            };
            let uptime = p
                .uptime_started_ms
                .map(|s| format_uptime((now_ms - s).max(0) as u64))
                .unwrap_or_else(|| "0".into());
            Row::new(vec![
                Cell::from(p.pm_id.to_string()),
                Cell::from(p.name.clone()),
                Cell::from(p.namespace.clone()),
                Cell::from(p.exec_mode.short().to_string()),
                Cell::from(p.pid.map(|x| x.to_string()).unwrap_or_else(|| "-".into())),
                Cell::from(uptime),
                Cell::from(p.restart_time.to_string()),
                Cell::from(p.status.as_str().to_string())
                    .style(Style::default().fg(st_color).add_modifier(Modifier::BOLD)),
                Cell::from(format!("{:.1}%", p.monit.cpu_percent)),
                Cell::from(format_bytes(p.monit.memory_bytes)),
                Cell::from(p.health_status.to_string()),
            ])
        })
        .collect();

    let title = if state.filtering {
        format!(" processes [filter: {}_] ", state.filter)
    } else if !state.filter.is_empty() {
        format!(" processes [filter: {}] ", state.filter)
    } else {
        format!(" processes ({}) ", rows_data.len())
    };
    let table = Table::new(
        rows,
        [
            Constraint::Length(4),
            Constraint::Min(14),
            Constraint::Length(10),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(7),
            Constraint::Length(5),
            Constraint::Length(15),
            Constraint::Length(7),
            Constraint::Length(9),
            Constraint::Length(10),
        ],
    )
    .header(
        Row::new(vec![
            "id", "name", "ns", "mode", "pid", "up", "↺", "status", "cpu", "mem", "health",
        ])
        .style(
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.border))
            .title(title),
    )
    .row_highlight_style(
        Style::default()
            .bg(theme.selected_bg)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(table, chunks[1], &mut state.table_state);

    // bottom: logs (70%) + selected metadata (30%)
    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(68), Constraint::Percentage(32)])
        .split(chunks[2]);

    let log_lines: Vec<Line> = state
        .logs
        .iter()
        .map(|l| {
            let color = if l.contains(":err]") || l.to_ascii_uppercase().contains("ERROR") {
                theme.err
            } else if l.to_ascii_uppercase().contains("WARN") {
                theme.warn
            } else {
                theme.online
            };
            Line::from(Span::styled(l.clone(), Style::default().fg(color)))
        })
        .collect();
    let log_title = format!(
        " logs {}{} ",
        if state.err_only { "[err] " } else { "" },
        if state.paused_logs {
            "[paused]"
        } else {
            "[live]"
        }
    );
    let logs_widget = Paragraph::new(log_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.border))
                .title(log_title),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(logs_widget, bot_cols[0]);

    let meta_lines = if let Some(p) = state.selected_proc() {
        vec![
            Line::from(format!("name:      {}", p.name)),
            Line::from(format!("ns:        {}", p.namespace)),
            Line::from(format!("mode:      {}", p.exec_mode.short())),
            Line::from(format!("itp:       {}", p.interpreter)),
            Line::from(format!("script:    {}", p.script)),
            Line::from(format!(
                "restarts:  {} (unstable {})",
                p.restart_time, p.unstable_restarts
            )),
            Line::from(format!("crashloop: {}", p.crash_loop)),
            Line::from(format!("watch:     {}", p.watching)),
            Line::from(format!("health:    {}", p.health_status)),
            Line::from(format!(
                "reason:    {}",
                p.last_restart_reason.unwrap_or_else(|| "-".into())
            )),
            Line::from(format!(
                "disk r/w:  {}/{}",
                format_bytes(p.monit.disk_read_bytes_per_sec as u64),
                format_bytes(p.monit.disk_write_bytes_per_sec as u64)
            )),
        ]
    } else {
        vec![Line::from("no process selected")]
    };
    let meta_widget = Paragraph::new(meta_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.border))
                .title(" metadata "),
        )
        .wrap(Wrap { trim: true });
    f.render_widget(meta_widget, bot_cols[1]);

    // footer keybar
    let bar_text = if !state.status_msg.is_empty() {
        format!(
            " {}  |  ? help  q quit  made by ryze · discord.gg/cse · grave.lat",
            state.status_msg
        )
    } else {
        " j/k move  / filter  s sort  r restart  R reload  x stop  d del  e err  space pause  t theme  ? help  q quit".to_string()
    };
    let footer = Paragraph::new(bar_text).style(Style::default().fg(theme.muted));
    f.render_widget(footer, chunks[3]);

    if state.show_help {
        let area = centered_rect(56, 55, f.area());
        f.render_widget(Clear, area);
        let help = Paragraph::new(vec![
            Line::from("plasma tui keybindings"),
            Line::from(""),
            Line::from("j / k / ↑ / ↓   select process"),
            Line::from("/               filter by name / ns / status"),
            Line::from("s               cycle sort column"),
            Line::from("r               restart selected"),
            Line::from("R               reload selected"),
            Line::from("x               stop selected"),
            Line::from("d               delete selected"),
            Line::from("0               reset restart counters"),
            Line::from("e               toggle error-only logs"),
            Line::from("space           pause/resume live logs"),
            Line::from("+ / -           adjust refresh rate"),
            Line::from("t               cycle color theme"),
            Line::from("q / esc         quit"),
        ])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent))
                .title(" help "),
        );
        f.render_widget(help, area);
    }
}

fn centered_rect(pct_x: u16, pct_y: u16, r: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .split(v[1])[1]
}
