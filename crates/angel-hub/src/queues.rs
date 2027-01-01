//! Live node-local job queues, independent of the Hub's wake delivery queue.
use super::*;
use axum::http::header;
use futures_util::{StreamExt, TryStreamExt, stream};
use tokio::sync::oneshot;

pub struct Request {
    pub id: CommandId,
    pub request: QueueRequest,
    pub reply: oneshot::Sender<QueueReply>,
}

async fn ask(h: &Hub, node: &str, request: QueueRequest) -> Result<QueueReply> {
    let tx = h
        .queues
        .get(node)
        .context("node offline or missing queue support")?;
    let (reply, rx) = oneshot::channel();
    tx.try_send(Request {
        id: CommandId::random(),
        request,
        reply,
    })
    .map_err(|_| anyhow::anyhow!("node offline or busy"))?;
    let response = tokio::time::timeout(Duration::from_secs(6), rx)
        .await
        .context("node timeout, check queue before retrying")?
        .context("node disconnected, check queue before retrying")?;
    match response {
        QueueReply::Error { message } => bail!("{message}"),
        other => Ok(other),
    }
}

fn uncached(value: V) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

// Do not hold the Hub's database connection while waiting for any node.
pub async fn list(State(h): State<Hub>, Query(p): Query<Params>) -> Result<Response, ErrApi> {
    let target = if let Some(key) = p.get("node") {
        let mut db = h.db.acquire().await?;
        Some(sessions::resolve(&mut db, "nodes", key).await?)
    } else {
        None
    };
    let nodes = q("SELECT id,hostname FROM nodes WHERE status='APPROVED'
                   AND (?1 IS NULL OR id=?1) ORDER BY hostname,id")
    .bind(&target)
    .fetch_all(&h.db)
    .await?;
    if target.is_some() && nodes.is_empty() {
        return Err(anyhow::anyhow!("node is not approved").into());
    }
    let views = stream::iter(nodes)
        .map(|row| {
            let h = &h;
            async move {
                let id: String = row.get("id");
                let node_id: NodeId = id.parse()?;
                let hostname: String = row.get("hostname");
                let result = ask(h, &id, QueueRequest::List).await;
                let error = match result {
                    Ok(QueueReply::Snapshot(mut view)) if view.node_id == node_id => {
                        view.hostname = hostname;
                        return Ok::<_, anyhow::Error>(view);
                    }
                    Ok(_) => "invalid queue snapshot".to_owned(),
                    Err(e) => e.to_string(),
                };
                Ok(QueueSnapshot {
                    node_id,
                    hostname,
                    update_pending: false,
                    queues: vec![],
                    error: Some(error),
                })
            }
        })
        .buffered(16)
        .try_collect::<Vec<_>>()
        .await?;
    if target.is_some()
        && let Some(message) = &views[0].error
    {
        return Err(anyhow::anyhow!("{message}").into());
    }
    Ok(uncached(json!(views)))
}

pub async fn control(
    State(h): State<Hub>,
    Path(id): Path<NodeId>,
    Json(req): Json<QueueRequest>,
) -> Result<Response, ErrApi> {
    let id = id.to_string();
    let approved: bool =
        scalar("SELECT EXISTS(SELECT 1 FROM nodes WHERE id=? AND status='APPROVED')")
            .bind(&id)
            .fetch_one(&h.db)
            .await?;
    if !approved {
        return Err(anyhow::anyhow!("node is not approved").into());
    }
    let reply = ask(&h, &id, req).await?;
    Ok(uncached(json!(reply)))
}
