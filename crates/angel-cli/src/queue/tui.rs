use super::*;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::widgets::TableState;
use std::time::Instant;
use tokio::task::JoinHandle;

mod draw;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Panel {
    #[default]
    List,
    Details,
    Read(Preview),
}

type Target = (NodeId, QueueRequest);

struct Item {
    node: NodeId,
    hostname: String,
    queue: String,
    held: bool,
    run: Option<QueueRun>,
}
impl Item {
    fn key(&self) -> (NodeId, &str, Option<RunId>) {
        (self.node, &self.queue, self.run.as_ref().map(|r| r.run_id))
    }
}

struct Confirmation {
    target: Target,
    question: String,
}

#[derive(Default)]
struct App {
    items: Vec<Item>,
    table: TableState,
    visible: std::ops::Range<u16>,
    nodes: usize,
    unavailable: Vec<String>,
    updating: Vec<String>,
    panel: Panel,
    text: String,
    scroll: u16,
    horizontal: u16,
    notice: String,
    stale: bool,
    confirm: Option<Confirmation>,
}

impl App {
    fn selected(&self) -> Option<&Item> {
        self.table.selected().and_then(|i| self.items.get(i))
    }

    fn set_nodes(&mut self, nodes: Vec<QueueSnapshot>) {
        self.nodes = nodes.len();
        self.unavailable.clear();
        self.updating.clear();
        let mut rows = vec![];
        for node in nodes {
            if let Some(err) = node.error {
                self.unavailable
                    .push(format!("{} · {}", clean(&node.hostname), clean(&err)));
                continue;
            }
            if node.update_pending {
                self.updating.push(clean(&node.hostname));
            }
            for q in node.queues {
                let item = |run| Item {
                    node: node.node_id,
                    hostname: clean(&node.hostname),
                    queue: q.name.clone(),
                    held: q.held,
                    run,
                };
                if q.runs.is_empty() {
                    rows.push(item(None));
                }
                rows.extend(q.runs.into_iter().map(|r| item(Some(r))));
            }
        }
        let same = self
            .selected()
            .and_then(|old| rows.iter().position(|row| row.key() == old.key()));
        if same.is_none() {
            self.panel = Panel::List;
            self.confirm = None;
        }
        let index = same.or_else(|| {
            (!rows.is_empty()).then(|| self.table.selected().unwrap_or(0).min(rows.len() - 1))
        });
        self.table.select(index);
        self.items = rows;
        self.stale = false;
    }

    fn select(&mut self, index: usize) {
        if !self.items.is_empty() {
            self.table.select(Some(index.min(self.items.len() - 1)));
            if self.selected().is_none_or(|item| item.run.is_none()) {
                self.panel = Panel::List;
            }
            self.scroll = 0;
        }
    }

    fn navigate(&mut self, delta: isize) {
        if matches!(self.panel, Panel::Read(_)) {
            let delta = if self.panel == Panel::Read(Preview::Memo) {
                delta
            } else {
                -delta
            };
            self.scroll = (self.scroll as usize)
                .saturating_add_signed(delta)
                .min(u16::MAX as usize) as u16;
        } else {
            self.select(
                self.table
                    .selected()
                    .unwrap_or(0)
                    .saturating_add_signed(delta),
            );
        }
    }

    fn preview(&self) -> Option<(NodeId, RunId, Preview)> {
        let Panel::Read(kind) = self.panel else {
            return None;
        };
        let item = self.selected()?;
        Some((item.node, item.run.as_ref()?.run_id, kind))
    }

    fn waiting(&self, item: &Item) -> Vec<RunId> {
        self.items
            .iter()
            .filter(|i| i.node == item.node && i.queue == item.queue)
            .filter_map(|i| {
                i.run
                    .as_ref()
                    .filter(|r| r.position.is_some())
                    .map(|r| r.run_id)
            })
            .collect()
    }

    fn input(&mut self, event: Event) -> Option<Target> {
        if self.confirm.is_some() {
            if let Event::Key(k) = event
                && k.kind == KeyEventKind::Press
            {
                match k.code {
                    KeyCode::Char('y' | 'Y') => return self.confirm.take().map(|c| c.target),
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => self.confirm = None,
                    _ => {}
                }
            }
            return None;
        }
        let (key, shift) = match event {
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                (k.code, k.modifiers.contains(KeyModifiers::SHIFT))
            }
            Event::Mouse(mouse) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.navigate(-1),
                    MouseEventKind::ScrollDown => self.navigate(1),
                    MouseEventKind::Down(MouseButton::Left)
                        if self.visible.contains(&mouse.row) =>
                    {
                        let index =
                            self.table.offset() + usize::from(mouse.row - self.visible.start);
                        if index < self.items.len() {
                            self.select(index);
                        }
                    }
                    _ => {}
                }
                return None;
            }
            _ => return None,
        };
        let item = self.selected()?;
        let node = item.node;
        let queue = item.queue.clone();
        let run = item.run.as_ref();
        match key {
            KeyCode::Up | KeyCode::Down if shift && !self.stale => {
                let run = run?;
                let Some(position) = run.position else {
                    self.notice = "Only waiting jobs can move".into();
                    return None;
                };
                let expected = self.waiting(item);
                let pos = if key == KeyCode::Up {
                    position.saturating_sub(1)
                } else {
                    position.saturating_add(1)
                };
                if (1..=expected.len()).contains(&pos) {
                    return Some((
                        node,
                        QueueRequest::Move {
                            run_id: run.run_id,
                            position: pos,
                            expected,
                        },
                    ));
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.navigate(-1),
            KeyCode::Down | KeyCode::Char('j') => self.navigate(1),
            KeyCode::Left => self.horizontal = self.horizontal.saturating_sub(10),
            KeyCode::Right => self.horizontal = self.horizontal.saturating_add(10),
            KeyCode::PageUp => self.navigate(-10),
            KeyCode::PageDown => self.navigate(10),
            KeyCode::Esc => self.panel = Panel::List,
            KeyCode::Tab if run.is_some() => {
                self.panel = match self.panel {
                    Panel::List => Panel::Details,
                    Panel::Details => Panel::Read(Preview::Memo),
                    Panel::Read(Preview::Memo) => Panel::Read(Preview::Stdout),
                    Panel::Read(Preview::Stdout) => Panel::Read(Preview::Stderr),
                    Panel::Read(Preview::Stderr) => Panel::List,
                };
            }
            KeyCode::Enter if run.is_some() => {
                self.panel = if self.panel == Panel::Details {
                    Panel::List
                } else {
                    Panel::Details
                };
            }
            KeyCode::Char('l' | 'L') if run.is_some() => {
                self.panel = match self.panel {
                    Panel::Read(Preview::Stdout) => Panel::Read(Preview::Stderr),
                    Panel::Read(Preview::Stderr) => Panel::List,
                    _ => Panel::Read(Preview::Stdout),
                };
            }
            KeyCode::Char('m' | 'M') if run.is_some() => {
                self.panel = if self.panel == Panel::Read(Preview::Memo) {
                    Panel::List
                } else {
                    Panel::Read(Preview::Memo)
                };
            }
            KeyCode::Char('p' | 'P') if !self.stale => {
                let request = if item.held {
                    QueueRequest::Resume { queue }
                } else {
                    QueueRequest::Hold { queue }
                };
                return Some((node, request));
            }
            KeyCode::Char('d' | 'D') if !self.stale => {
                if let Some(r) = run.filter(|r| r.position.is_some()) {
                    self.confirm = Some(Confirmation {
                        question: format!(
                            "Cancel {} · {} on {} / {}?",
                            name(r),
                            &r.run_id.to_string()[..8],
                            item.hostname,
                            clean(&queue)
                        ),
                        target: (
                            node,
                            QueueRequest::Cancel {
                                run_id: r.run_id,
                                reason: "Cancelled in a2 queue".into(),
                            },
                        ),
                    });
                } else {
                    self.notice = "Only waiting jobs can be cancelled here".into()
                }
            }
            KeyCode::Char('C') if !self.stale => {
                let expected = self.waiting(item);
                if !expected.is_empty() {
                    self.confirm = Some(Confirmation {
                        question: format!(
                            "Cancel {} waiting jobs on {} / {}?",
                            expected.len(),
                            item.hostname,
                            clean(&queue)
                        ),
                        target: (
                            node,
                            QueueRequest::Clear {
                                queue,
                                expected,
                                reason: "Queue cleared in a2 queue".into(),
                            },
                        ),
                    });
                }
            }
            _ => {}
        }
        None
    }
}

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(
            std::io::stdout(),
            DisableMouseCapture,
            crossterm::cursor::Show
        );
        let _ = ratatui::try_restore();
    }
}

fn quit(event: &Event) -> bool {
    matches!(
        event,
        Event::Key(KeyEvent {
            code: KeyCode::Char('q' | 'Q'),
            ..
        })
    ) || matches!(event,Event::Key(k) if k.code==KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL))
}

fn safe_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect()
}

async fn read(client: Client, (node, run_id, stream): (NodeId, RunId, Preview)) -> Result<String> {
    let reply = client
        .send(node, QueueRequest::Read { run_id, stream })
        .await?;
    let QueueReply::Text { text, changed } = reply else {
        bail!("unexpected preview response")
    };
    let prefix = if changed {
        "Memo changed since submission\n\n"
    } else {
        ""
    };
    Ok(format!("{prefix}{}", safe_text(&text)))
}

pub(super) async fn run(client: Client) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "a2 queue -i requires an interactive terminal"
    );
    let _guard = TerminalGuard;
    let mut term = ratatui::try_init()?;
    crossterm::execute!(std::io::stdout(), EnableMouseCapture)?;
    let mut app = App {
        notice: "Connecting…".into(),
        ..App::default()
    };
    let mut action: Option<JoinHandle<Result<QueueReply>>> = None;
    let mut list: Option<JoinHandle<Result<Vec<QueueSnapshot>>>> = None;
    let mut preview: Option<JoinHandle<Result<String>>> = None;
    let mut next_list = Instant::now();
    let mut next_preview = Instant::now();
    let mut last_preview = None;
    let mut redraw = Instant::now();
    let mut clear_notice = None;
    // Keep input responsive even while a remote node is timing out. Never
    // apply an old list or preview to the next selection after a mutation.
    loop {
        if clear_notice.is_some_and(|when| Instant::now() >= when) {
            clear_notice = None;
            if !app.stale && action.is_none() {
                app.notice.clear();
                redraw = Instant::now();
            }
        }
        if action.as_ref().is_some_and(|job| job.is_finished()) {
            let result = action.take().unwrap().await?.and_then(|r| applied(&r));
            app.notice =
                result.unwrap_or_else(|e| format!("Action failed · {}", clean(&e.to_string())));
            clear_notice = Some(Instant::now() + Duration::from_secs(4));
            redraw = Instant::now();
            next_list = Instant::now();
        }
        if list.as_ref().is_some_and(|job| job.is_finished()) {
            match list.take().unwrap().await? {
                Ok(nodes) => {
                    if app.stale || app.notice == "Connecting…" {
                        app.notice.clear();
                    }
                    app.set_nodes(nodes)
                }
                Err(e) => {
                    app.stale = true;
                    app.confirm = None;
                    app.notice = format!("Stale · {}", clean(&e.to_string()));
                }
            }
            redraw = Instant::now();
            next_list = Instant::now() + Duration::from_secs(2);
        }
        if Instant::now() >= next_list && list.is_none() && action.is_none() {
            let c = client.clone();
            list = Some(tokio::spawn(async move { c.list().await }));
        }
        let target = app.preview();
        if last_preview != target {
            if let Some(job) = preview.take() {
                job.abort();
            }
            last_preview = target;
            app.text = "Loading…".into();
            app.scroll = 0;
            app.horizontal = 0;
            next_preview = Instant::now();
        }
        if preview.as_ref().is_some_and(|job| job.is_finished()) {
            app.text = preview
                .take()
                .unwrap()
                .await?
                .unwrap_or_else(|e| clean(&e.to_string()));
            redraw = Instant::now();
            next_preview = Instant::now()
                + match target {
                    Some((_, _, Preview::Memo)) => Duration::from_secs(10),
                    _ => Duration::from_secs(1),
                };
        }
        let waiting_for_start = matches!(app.panel, Panel::Read(Preview::Stdout | Preview::Stderr))
            && app
                .selected()
                .and_then(|item| item.run.as_ref())
                .is_some_and(|run| run.position.is_some());
        if waiting_for_start {
            app.text = "Logs will appear when the job starts.".into();
        } else if let Some(key) = target
            && preview.is_none()
            && Instant::now() >= next_preview
        {
            preview = Some(tokio::spawn(read(client.clone(), key)));
        }
        if Instant::now() >= redraw {
            term.draw(|frame| draw::render(frame, &mut app))?;
            redraw = Instant::now() + Duration::from_secs(1);
        }
        if event::poll(Duration::from_millis(100))? {
            let ev = event::read()?;
            redraw = Instant::now();
            if quit(&ev) {
                break;
            }
            let size = term.size()?;
            if action.is_some() || !draw::fits(size.width, size.height) {
                continue;
            }
            let old_notice = app.notice.clone();
            if let Some((id, req)) = app.input(ev) {
                if let Some(job) = list.take() {
                    job.abort();
                }
                let c = client.clone();
                app.notice = "Applying…".into();
                action = Some(tokio::spawn(async move { c.send(id, req).await }));
            } else if app.notice != old_notice {
                clear_notice = Some(Instant::now() + Duration::from_secs(4));
            }
        }
    }
    Ok(())
}
