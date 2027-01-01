use super::*;
use crossterm::event::MouseEvent;
use ratatui::{Terminal, backend::TestBackend};

fn snapshot() -> QueueSnapshot {
    let run = |name: &str, position: Option<usize>| QueueRun {
        run_id: RunId::random(),
        run_name: name.to_owned(),
        state: if position.is_some() {
            RunState::Queued
        } else {
            RunState::Running
        },
        session_name: "experiment".into(),
        profile: "cpu-strict".into(),
        memo_title: "Test memo".into(),
        is_test: true,
        no_wake: true,
        position,
        started_at_ms: None,
    };
    QueueSnapshot {
        node_id: NodeId::random(),
        hostname: "compute".into(),
        update_pending: false,
        error: None,
        queues: vec![QueueInfo {
            name: "shared".into(),
            held: false,
            runs: vec![
                run("active", None),
                run("first", Some(1)),
                run("last", Some(2)),
            ],
        }],
    }
}

fn press(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn shift_moves_only_waiting_jobs_on_the_selected_node() {
    let mut node = snapshot();
    let mut app = App::default();
    app.set_nodes(vec![node.clone(), snapshot()]);
    let shift = |code| Event::Key(KeyEvent::new(code, KeyModifiers::SHIFT));
    assert!(app.input(shift(KeyCode::Down)).is_none());
    app.input(press(KeyCode::Down));
    assert!(app.input(shift(KeyCode::Up)).is_none());
    let q = &mut node.queues[0];
    let id = q.runs[1].run_id;
    assert_eq!(
        app.input(shift(KeyCode::Down)),
        Some((
            node.node_id,
            QueueRequest::Move {
                run_id: id,
                position: 2,
                expected: q.waiting()
            }
        ))
    );
    q.runs.swap(1, 2);
    q.runs[1].position = Some(1);
    q.runs[2].position = Some(2);
    app.set_nodes(vec![snapshot(), node]);
    assert_eq!(app.selected().unwrap().run.as_ref().unwrap().run_id, id);
    assert_eq!(app.table.selected(), Some(5));
}

#[test]
fn confirmation_stays_bound_to_the_original_waiting_list() {
    let mut node = snapshot();
    let id = node.node_id;
    let mut app = App::default();
    app.set_nodes(vec![node.clone()]);
    let key = |c| press(KeyCode::Char(c));
    app.input(key('d'));
    assert!(app.confirm.is_none());
    app.input(key('C'));
    let expected = node.queues[0].waiting();
    node.queues[0].runs.pop();
    app.set_nodes(vec![node.clone()]);
    let Some((target, QueueRequest::Clear { expected: ids, .. })) = app.input(key('y')) else {
        panic!("expected clear request");
    };
    assert_eq!((target, ids), (id, expected));
    app.input(press(KeyCode::Down));
    app.input(key('d'));
    assert!(app.confirm.is_some());
    app.input(press(KeyCode::Esc));
    assert!(app.input(key('y')).is_none());
    app.input(key('d'));
    node.queues[0].runs.pop();
    app.set_nodes(vec![node]);
    assert!(app.input(key('y')).is_none());
}

#[test]
fn empty_hold_can_be_released_and_stale_views_block_changes() {
    let mut node = snapshot();
    let mut app = App::default();
    app.set_nodes(vec![node.clone()]);
    let p = press(KeyCode::Char('p'));
    assert_eq!(
        app.input(p.clone()),
        Some((
            node.node_id,
            QueueRequest::Hold {
                queue: "shared".into()
            }
        ))
    );
    app.stale = true;
    assert!(app.input(p.clone()).is_none());
    app.input(press(KeyCode::Char('C')));
    assert!(app.confirm.is_none());
    node.queues[0].held = true;
    node.queues[0].runs.clear();
    app.set_nodes(vec![node.clone()]);
    assert_eq!(
        app.input(p),
        Some((
            node.node_id,
            QueueRequest::Resume {
                queue: "shared".into()
            }
        ))
    );
}

#[test]
fn mouse_and_panels_follow_selection_across_terminal_sizes() {
    let node = snapshot();
    let mut app = App::default();
    app.set_nodes(vec![node.clone()]);
    let draw = |app: &mut App, width, height| {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(|frame| draw::render(frame, app)).unwrap();
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
    };
    assert!(draw(&mut app, 80, 24).contains("RUNNING"));
    app.input(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        row: app.visible.start + 1,
        column: 8,
        modifiers: KeyModifiers::NONE,
    }));
    app.input(press(KeyCode::Enter));
    let id = node.queues[0].runs[1].run_id;
    assert!(draw(&mut app, 105, 24).contains(&id.to_string()));
    app.input(press(KeyCode::Char('m')));
    assert_eq!(app.preview(), Some((node.node_id, id, Preview::Memo)));
    app.text = safe_text("line 1\n\x1b[31mline 2\r");
    assert_eq!(app.text, "line 1\n [31mline 2 ");
    assert!(draw(&mut app, 44, 10).contains("line 2"));
    assert!(draw(&mut app, 32, 8).contains("Resize"));
    app.input(press(KeyCode::Tab));
    assert_eq!(app.preview(), Some((node.node_id, id, Preview::Stdout)));
    app.input(press(KeyCode::Char('l')));
    assert_eq!(app.preview(), Some((node.node_id, id, Preview::Stderr)));
    app.input(press(KeyCode::Esc));
    assert!(app.preview().is_none());
}

#[test]
fn names_and_prefixes_never_select_an_ambiguous_or_active_run() {
    let mut node = snapshot();
    let id = RunId(uuid::Uuid::from_u128(1));
    node.queues[0].runs[1].run_id = id;
    node.queues[0].runs[2].run_id = RunId(uuid::Uuid::from_u128(2));
    assert!(resolve(&node, "active").is_err());
    assert!(resolve(&node, "00000000").is_err());
    assert_eq!(resolve(&node, "first").unwrap().1.run_id, id);
    node.queues[0].runs[2].run_name = "first".into();
    assert!(resolve(&node, "first").is_err());
    assert_eq!(resolve(&node, &id.to_string()).unwrap().1.run_id, id);
}
