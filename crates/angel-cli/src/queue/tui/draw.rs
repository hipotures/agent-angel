use super::*;
use ratatui::{
    Frame,
    layout::{
        Constraint::{Fill, Length},
        Layout, Rect,
    },
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Cell, Clear, Paragraph, Row, Table, Wrap},
};
use std::collections::HashSet;

const BG: Color = Color::Rgb(39, 42, 45);
const PANEL: Color = Color::Rgb(49, 54, 57);
const LINE: Color = Color::Rgb(91, 100, 100);
const FG: Color = Color::Rgb(235, 236, 227);
const SOFT: Color = Color::Rgb(176, 185, 182);
const GREEN: Color = Color::Rgb(154, 200, 142);
const GOLD: Color = Color::Rgb(234, 188, 100);
const RED: Color = Color::Rgb(240, 139, 117);
const BLUE: Color = Color::Rgb(152, 199, 234);

fn panel(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(LINE))
        .title(Span::styled(title, Style::new().fg(FG).bold()))
        .bg(PANEL)
}

fn heading(f: &mut Frame, area: Rect, app: &App) {
    let mut running = 0;
    let mut paused = 0;
    let mut waiting = 0;
    let mut held = HashSet::new();
    for row in &app.items {
        if row.held {
            held.insert((row.node, &row.queue));
        }
        if let Some(run) = &row.run {
            match run.state {
                RunState::Queued => waiting += 1,
                RunState::Paused => paused += 1,
                _ => running += 1,
            }
        }
    }
    let status = if app.stale {
        " ● STALE ".fg(RED)
    } else if app.nodes == 0 && !app.notice.is_empty() {
        " ● SYNC ".fg(GOLD)
    } else if app.unavailable.is_empty() {
        " ● LIVE ".fg(GREEN)
    } else {
        " ● PARTIAL ".fg(GOLD)
    };
    let title = Line::from(vec![
        " A2 ".bg(GREEN).fg(BG).bold(),
        "  Agent Angel  /  Work queues  ".bold(),
        status,
    ]);
    let stats = Line::from(vec![
        format!(" {running} running  ").fg(GREEN),
        format!("{paused} paused  ").fg(GOLD),
        format!("{waiting} queued  ").fg(BLUE),
        format!("{} held  ", held.len()).fg(GOLD),
        format!(
            "·  {}/{} nodes online",
            app.nodes - app.unavailable.len(),
            app.nodes
        )
        .fg(SOFT),
    ]);
    f.render_widget(Paragraph::new(vec![title, stats]), area);
}

fn table(f: &mut Frame, area: Rect, app: &mut App) {
    let border = panel(" Dispatch order ");
    let inner = border.inner(area);
    f.render_widget(border, area);
    app.visible = inner.y.saturating_add(1)..inner.bottom();
    if app.items.is_empty() {
        let text = if app.stale || !app.unavailable.is_empty() {
            "  No queue data from the selected nodes"
        } else if app.nodes == 0 && !app.notice.is_empty() {
            "  Connecting…"
        } else {
            "  No active or held queues\n\n  Submit a run with --queue NAME to see it here."
        };
        f.render_widget(
            Paragraph::new(text).fg(SOFT).wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }
    let wide = inner.width >= 102;
    let normal = inner.width >= 72;
    let mut titles = vec!["NODE", "QUEUE", "POS", "STATE"];
    let node_width = app
        .items
        .iter()
        .map(|i| i.hostname.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(6, if normal { 14 } else { 8 }) as u16;
    let queue_width = app
        .items
        .iter()
        .map(|i| i.queue.len() + 2)
        .max()
        .unwrap_or(0)
        .clamp(7, if normal { 15 } else { 9 }) as u16;
    let mut widths = vec![
        Length(node_width),
        Length(queue_width),
        Length(4),
        Length(9),
    ];
    if normal {
        titles.push("ID");
        widths.push(Length(9));
    }
    let session_width = if wide { inner.width / 5 } else { 0 };
    if wide {
        titles.push("SESSION");
        widths.push(Length(session_width));
    }
    titles.push("RUN");
    widths.push(Fill(1));
    if normal {
        titles.push("ELAPSED");
        widths.push(Length(9));
    }
    let fixed = node_width + queue_width + 4 + 9 + session_width + if normal { 18 } else { 0 };
    let label_width = inner
        .width
        .saturating_sub(fixed + 2 + titles.len() as u16 - 1) as usize;
    let rows = app.items.iter().map(|item| {
        let run = item.run.as_ref();
        let pos = run
            .map(|r| {
                r.position
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "▶".into())
            })
            .unwrap_or_default();
        let status = run
            .map(|r| state_name(r.state))
            .unwrap_or_else(|| "EMPTY".into());
        let color = match run.map(|r| r.state) {
            Some(RunState::Paused) => GOLD,
            Some(RunState::Queued) => BLUE,
            None => SOFT,
            _ => GREEN,
        };
        let queue = if item.held {
            Cell::from(format!("Ⅱ {}", clean(&item.queue))).fg(GOLD)
        } else {
            Cell::from(clean(&item.queue))
        };
        let mut cells = vec![
            Cell::from(item.hostname.as_str()),
            queue,
            Cell::from(pos),
            Cell::from(status).fg(color).bold(),
        ];
        if normal {
            cells.push(
                Cell::from(
                    run.map(|r| r.run_id.to_string()[..8].to_owned())
                        .unwrap_or_default(),
                )
                .fg(SOFT),
            );
        }
        if wide {
            cells.push(Cell::from(
                run.map(|r| clean(&r.session_name)).unwrap_or_default(),
            ));
        }
        let label = run.map(name).unwrap_or_else(|| "On hold".into());
        cells.push(Cell::from(human::truncate_chars(&label, label_width)));
        if normal {
            cells.push(Cell::from(run.map(elapsed).unwrap_or_default()));
        }
        Row::new(cells)
    });
    let grid = Table::new(rows, widths)
        .header(Row::new(titles).fg(SOFT).bold())
        .column_spacing(1)
        .highlight_symbol("▌ ")
        .row_highlight_style(
            Style::new()
                .bg(Color::Rgb(65, 81, 60))
                .fg(FG)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(grid, inner, &mut app.table);
}

fn details(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(item) = app.selected() else { return };
    let Some(run) = item.run.as_ref() else { return };
    let label = match app.panel {
        Panel::List => return,
        Panel::Details => "Details",
        Panel::Read(Preview::Memo) => "Memo · ↑ ↓ scroll",
        Panel::Read(Preview::Stdout) => "stdout · L stderr",
        Panel::Read(Preview::Stderr) => "stderr · L close",
    };
    let title = format!(" {label}  /  {} ", name(run));
    let block = panel(&title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    match app.panel {
        Panel::Details => {
            let lines = vec![
                Line::from(vec![
                    " Run      ".fg(SOFT),
                    run.run_id.to_string().fg(GREEN),
                ]),
                Line::from(format!(
                    " Session  {}   ·   {} / {}",
                    clean(&run.session_name),
                    item.hostname,
                    clean(&item.queue)
                )),
                Line::from(format!(
                    " Profile  {}   ·   wake {}   ·   {}",
                    clean(&run.profile),
                    if run.no_wake { "off" } else { "on" },
                    if item.held {
                        "queue held"
                    } else {
                        "queue open"
                    }
                )),
                Line::from(format!(" Memo     {}", clean(&run.memo_title))).fg(SOFT),
            ];
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Panel::Read(Preview::Memo) => {
            let text = Paragraph::new(app.text.as_str()).wrap(Wrap { trim: false });
            let max = text
                .line_count(inner.width)
                .saturating_sub(inner.height as usize)
                .min(u16::MAX as usize) as u16;
            app.scroll = app.scroll.min(max);
            f.render_widget(text.scroll((app.scroll, 0)), inner);
        }
        Panel::Read(_) => {
            let text = if app.text.is_empty() {
                "Waiting for output…"
            } else {
                app.text.as_str()
            };
            let count = text.lines().count();
            let max = count.saturating_sub(inner.height as usize);
            app.scroll = app.scroll.min(max.min(u16::MAX as usize) as u16);
            let lines = text
                .lines()
                .skip(max - app.scroll as usize)
                .take(inner.height as usize)
                .map(Line::from)
                .collect::<Vec<_>>();
            f.render_widget(Paragraph::new(lines).scroll((0, app.horizontal)), inner);
        }
        _ => {}
    }
}

fn footer(f: &mut Frame, area: Rect, app: &App) {
    let status = if !app.notice.is_empty() {
        Line::from(format!(" {}", app.notice)).fg(if app.stale { RED } else { GOLD })
    } else if !app.updating.is_empty() {
        Line::from(format!(
            " Update pending · new queue starts blocked on {}",
            app.updating.join(", ")
        ))
        .fg(GOLD)
    } else if !app.unavailable.is_empty() {
        Line::from(format!(" {}", app.unavailable.join("   "))).fg(GOLD)
    } else if let Some(item) = app.selected() {
        Line::from(format!(
            " {} / {}   ·   {}   ·   {}",
            item.hostname,
            clean(&item.queue),
            if item.held { "Ⅱ Held" } else { "Open" },
            item.run
                .as_ref()
                .map(|r| clean(&r.memo_title))
                .unwrap_or_default()
        ))
        .fg(SOFT)
    } else {
        Line::default()
    };
    let preview = matches!(app.panel, Panel::Read(_));
    let help = if preview {
        " ↑↓ Scroll   ←→ Pan logs   Tab Cycle   Esc Back   Q Quit"
    } else {
        " ↑↓ Select   ⇧↑↓ Move   Enter Details   L Logs   M Memo   Q Quit"
    };
    let actions = if app.selected().is_some_and(|i| i.held) {
        " P Resume queue"
    } else {
        " P Hold queue"
    };
    let keys = Line::from(vec![
        actions.fg(GREEN),
        "   D Cancel waiting job   Shift+C Clear waiting jobs".fg(SOFT),
    ]);
    f.render_widget(
        Paragraph::new(vec![status, Line::from(help).fg(FG), keys]),
        area,
    );
}

pub(super) fn fits(width: u16, height: u16) -> bool {
    width >= 44 && height >= 10
}

pub(super) fn render(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.render_widget(Block::default().bg(BG).fg(FG), area);
    if !fits(area.width, area.height) {
        f.render_widget(
            Paragraph::new("Resize to 44×10 or larger · Q quit").fg(GOLD),
            area,
        );
        app.visible = 0..0;
        return;
    }
    let compact = area.height < 15 && app.panel != Panel::List;
    let preview = match app.panel {
        Panel::List => 0,
        Panel::Details => 7,
        Panel::Read(_) => area.height / 2,
    }
    .min(area.height.saturating_sub(9));
    let [header, grid, content, bottom] = if compact {
        Layout::vertical([Length(2), Length(0), Fill(1), Length(3)]).areas(area)
    } else {
        Layout::vertical([Length(2), Fill(1), Length(preview), Length(3)]).areas(area)
    };
    heading(f, header, app);
    if !compact {
        table(f, grid, app);
    } else {
        app.visible = 0..0;
    }
    if preview > 0 {
        details(f, content, app);
    }
    footer(f, bottom, app);
    if let Some(confirm) = &app.confirm {
        let w = area.width.min(72) - 4;
        let h = area.height.min(8);
        let popup = Rect::new((area.width - w) / 2, (area.height - h) / 2, w, h);
        let block = panel(" Confirm cancellation ").border_style(Style::new().fg(RED));
        let inner = block.inner(popup);
        f.render_widget(Clear, popup);
        f.render_widget(block, popup);
        let [question, buttons] = Layout::vertical([Fill(1), Length(1)]).areas(inner);
        f.render_widget(
            Paragraph::new(confirm.question.as_str()).wrap(Wrap { trim: false }),
            question,
        );
        f.render_widget(
            Paragraph::new(" Y Cancel work    N / Esc Go back")
                .fg(GOLD)
                .bold(),
            buttons,
        );
    }
}
