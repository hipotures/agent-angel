use super::*;
use axum::http::{StatusCode, header};
use pulldown_cmark::{Event as Md, Parser, Tag, TagEnd, html};
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::{mpsc, oneshot};

pub struct Request {
    pub id: CommandId,
    pub run: RunId,
    pub reply: oneshot::Sender<Option<Memo>>,
}

#[derive(Default)]
pub struct Connections(Mutex<HashMap<String, mpsc::Sender<Request>>>);
impl Connections {
    pub fn register(&self, id: &str, tx: mpsc::Sender<Request>) {
        let mut connections = self.0.lock().unwrap();
        connections.retain(|_, sender| !sender.is_closed());
        connections.insert(id.to_owned(), tx);
    }
    pub fn get(&self, id: &str) -> Option<mpsc::Sender<Request>> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .filter(|tx| !tx.is_closed())
            .cloned()
    }
}

// Render formatting only. Never load resources or follow links from a project file.
fn render(text: &str) -> String {
    let events = Parser::new(text).filter_map(|event| match event {
        Md::Html(s) | Md::InlineHtml(s) => Some(Md::Text(s)),
        Md::Start(Tag::Image { .. } | Tag::Link { .. }) | Md::End(TagEnd::Image | TagEnd::Link) => {
            None
        }
        other => Some(other),
    });
    let mut output = String::new();
    html::push_html(&mut output, events);
    output
}

pub async fn show(State(h): State<Hub>, Path(run): Path<RunId>) -> Result<Response, StatusCode> {
    let node = scalar::<_, String>(
        "SELECT n.id FROM runs r JOIN nodes n ON n.id=r.compute_node_id
         WHERE r.id=? AND n.status='APPROVED'",
    )
    .bind(run.to_string())
    .fetch_optional(&h.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let tx = h.memos.get(&node).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let (reply, rx) = oneshot::channel();
    tx.try_send(Request {
        id: CommandId::random(),
        run,
        reply,
    })
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let memo = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let html = tokio::task::spawn_blocking(move || {
        let formatted = render(&memo.text);
        Json(json!({"text":memo.text,"html":formatted,"changed":memo.changed})).into_response()
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        html,
    )
        .into_response())
}

#[test]
fn renders_inert_markdown() {
    let output = render(
        "# Title\n\n![photo](https://example.org) [text](javascript:alert)\n\n<script>bad()</script>",
    );
    assert!(output.contains("<h1>Title</h1>"));
    assert!(!output.contains("<script") && !output.contains("href=") && !output.contains("src="));
}
