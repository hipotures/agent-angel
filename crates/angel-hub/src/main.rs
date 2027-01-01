use angel_core::{protocol::*, *};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    extract::{
        ConnectInfo, Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value as V, from_str as parse, json, to_string as encode};
use sqlx::{Row, SqlitePool, query as q, query_scalar as scalar, sqlite::*};
use std::{env, net::SocketAddr, sync::Arc, time::Duration};
mod connections;
mod memo;
mod pagination;
mod queue;
mod queues;
mod sessions;
mod web;
use connections::Connections;
#[derive(Clone)]
struct Hub {
    db: SqlitePool,
    memos: Arc<Connections<memo::Request>>,
    queues: Arc<Connections<queues::Request>>,
    auto: Vec<ipnet::IpNet>,
    quota: Arc<dyn QuotaProvider>,
}
struct ErrApi(anyhow::Error);
impl<E: Into<anyhow::Error>> From<E> for ErrApi {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}
impl IntoResponse for ErrApi {
    fn into_response(self) -> Response {
        (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"error":self.0.to_string()})),
        )
            .into_response()
    }
}
type Api = std::result::Result<Json<V>, ErrApi>;
fn label(v: impl serde::Serialize) -> String {
    json!(v).as_str().unwrap().to_owned()
}
fn decode<T: serde::de::DeserializeOwned>(v: String) -> Result<T> {
    Ok(serde_json::from_value(V::String(v))?)
}
#[tokio::main]
async fn main() -> Result<()> {
    if env::args().nth(1).as_deref() == Some("--version") {
        println!("angel-hub {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let opts = SqliteConnectOptions::new()
        .filename(env::var("A2_DB").unwrap_or("/data/angel.db".into()))
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5))
        .journal_mode(SqliteJournalMode::Wal);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await?;
    sessions::migrate(&db).await?;
    // Pending quota waits from older Hub versions may have a long provider delay.
    q("UPDATE wakes SET next_attempt_at=unixepoch() WHERE state IN ('WAITING_QUOTA','HELD') AND last_error='quota unavailable'")
        .execute(&db).await?;
    let h = Hub {
        memos: Arc::default(),
        queues: Arc::default(),
        db,
        auto: env::var("A2_AUTO_APPROVE_CIDRS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()?,
        quota: Arc::new(angel_drivers::HttpJsonQuotaProvider::new(
            env::var("A2_QUOTA_URL").unwrap_or_default(),
        )),
    };
    let worker = h.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = queue::tick(&worker).await {
                eprintln!("queue: {e}")
            }
            tokio::time::sleep(Duration::from_secs(2)).await
        }
    });
    let api = Router::new()
        .route("/api/v1/submissions", post(sessions::submit))
        .route("/api/v1/queued-submissions", post(sessions::submit))
        .route("/api/v1/sessions/{id}", get(sessions::show))
        .route(ENROLL, post(enroll))
        .route(WS, get(ws))
        .route(EVENTS, post(event))
        .route("/api/v1/{collection}", get(list))
        .route("/api/v1/page/{collection}", get(pagination::page))
        .route("/api/v1/dashboard-summary", get(pagination::summary))
        .route("/api/v1/quotas", get(quotas))
        .route("/api/v1/{collection}/{id}/{action}", post(control))
        .route(
            "/api/v1/{collection}/{id}/tags/{tag}",
            axum::routing::delete(remove_tag),
        )
        .route("/api/v1/runs/{id}", get(run))
        .route("/api/v1/memos/{id}", get(memo::show))
        .route("/api/v1/queues", get(queues::list))
        .route("/api/v1/queues/{id}", post(queues::control))
        .route(DRAINS, post(drain))
        .route("/api/v1/drains/{id}", axum::routing::delete(undrain))
        .with_state(h);
    let app = web::router(api).await?;
    let listener =
        tokio::net::TcpListener::bind(env::var("A2_BIND").unwrap_or("0.0.0.0:8080".into())).await?;
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! { _=term.recv()=>{},_=tokio::signal::ctrl_c()=>{} }
    })
    .await?;
    Ok(())
}
#[derive(serde::Deserialize)]
struct QuotaQuery {
    account: Option<String>,
    agent: Option<String>,
    include_disabled: Option<bool>,
}
async fn quotas(State(h): State<Hub>, Query(query): Query<QuotaQuery>) -> Api {
    let agent = query
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| match raw.to_ascii_lowercase().as_str() {
            "codex" => Ok(AgentType::Codex),
            "claude" | "claudecode" | "claude_code" => Ok(AgentType::ClaudeCode),
            "gemini" => Ok(AgentType::Gemini),
            "agy" | "antigravity" => Ok(AgentType::Antigravity),
            _ => Err(anyhow::anyhow!("unknown agent type: {raw}")),
        })
        .transpose()?;
    let account = query
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let statuses = h
        .quota
        .list_statuses(account, agent, query.include_disabled.unwrap_or(false))
        .await?;
    Ok(Json(json!(statuses)))
}
async fn enroll(
    State(h): State<Hub>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(e): Json<Enrollment>,
) -> Api {
    let status = if h.auto.iter().any(|net| net.contains(&addr.ip())) {
        "APPROVED"
    } else {
        "PENDING"
    };
    let status:String=scalar("INSERT INTO nodes(id,hostname,status,capabilities_json,last_seen_at) VALUES(?,?,?,?,unixepoch()) ON CONFLICT(id) DO UPDATE SET hostname=excluded.hostname, capabilities_json=excluded.capabilities_json,last_seen_at=unixepoch() RETURNING status").bind(e.node_id.to_string()).bind(e.hostname).bind(status).bind(encode(&e.capabilities)?).fetch_one(&h.db).await?;
    Ok(Json(json!({"node_id":e.node_id,"status":status})))
}
async fn event(State(h): State<Hub>, Json(e): Json<Event>) -> Api {
    queue::ingest(&h, &e).await?;
    Ok(Json(json!(EventReceipt {
        event_id: e.event_id
    })))
}
async fn ws(State(h): State<Hub>, up: WebSocketUpgrade) -> Response {
    up.on_upgrade(move |socket| async move {
        if let Err(e) = channel(h, socket).await {
            eprintln!("ws: {e}")
        }
    })
}
async fn channel(h: Hub, mut ws: WebSocket) -> Result<()> {
    let Some(Ok(Message::Text(msg))) =
        tokio::time::timeout(Duration::from_secs(10), ws.recv()).await?
    else {
        bail!("expected hello")
    };
    let NodeFrame::Hello(e) = parse(&msg)? else {
        bail!("expected hello")
    };
    let id = e.node_id.to_string();
    let mut timer = tokio::time::interval(Duration::from_secs(2));
    let (tx, mut requests) = tokio::sync::mpsc::channel::<memo::Request>(4);
    if e.capabilities.iter().any(|c| c == MEMO_CAPABILITY) {
        h.memos.register(&id, tx.clone());
    }
    let mut pending: Option<memo::Request> = None;
    let (queue_tx, mut queue_requests) = tokio::sync::mpsc::channel::<queues::Request>(8);
    if e.capabilities.iter().any(|c| c == QUEUE_CAPABILITY) {
        h.queues.register(&id, queue_tx);
    }
    let mut queue_pending: Option<(CommandId, tokio::sync::oneshot::Sender<QueueReply>)> = None;
    let mut sent = std::collections::HashSet::new();
    loop {
        tokio::select! {
        Some(call)=queue_requests.recv(), if queue_pending.is_none()=>{
            if call.reply.is_closed(){continue}
            let frame=HubFrame::Queue{request_id:call.id,request:call.request};
            ws.send(Message::Text(encode(&frame)?.into())).await?;
            queue_pending=Some((call.id,call.reply));
        },
        Some(request)=requests.recv(), if pending.is_none()=>{
            if request.reply.is_closed(){continue}
            let frame=HubFrame::ReadMemo{request_id:request.id,run_id:request.run};
            ws.send(Message::Text(encode(&frame)?.into())).await?;
            pending=Some(request);
        },
        _=timer.tick()=>{
        if pending.as_ref().is_some_and(|p|p.reply.is_closed()){pending=None;}
        if queue_pending.as_ref().is_some_and(|(_,tx)|tx.is_closed()){queue_pending=None;}
        let state:String=scalar("SELECT status FROM nodes WHERE id=?").bind(&id).fetch_one(&h.db).await?;
        ws.send(Message::Text(encode(&HubFrame::Status(EnrollmentReply{node_id:e.node_id,status:decode(state.clone())?}))?.into())).await?;
        if state=="REVOKED"{break}
        if state=="APPROVED"{
        let rows=scalar::<_,String>("SELECT body FROM commands c WHERE node_id=? AND done=0 AND (wake_id IS NULL OR EXISTS (SELECT 1 FROM wakes WHERE id=c.wake_id AND state='WAKING' AND next_attempt_at>unixepoch())) ORDER BY rowid").bind(&id).fetch_all(&h.db).await?;
        for row in rows{let cmd:Command=parse(&row)?;if sent.insert(cmd.command_id){ws.send(Message::Text(encode(&HubFrame::Command(cmd))?.into())).await?}}
        }
        },
        message=ws.recv()=>match message{
        Some(Ok(Message::Text(m)))=>{match parse(&m)?{
            NodeFrame::Queue{request_id,reply}=>{
                if queue_pending.as_ref().is_some_and(|(id,_)|*id==request_id)
                    && let Some((_,tx))=queue_pending.take(){
                    let _=tx.send(reply);
                }
            },
            NodeFrame::Memo{request_id,memo}=>{
                if pending.as_ref().is_some_and(|p|p.id==request_id) && let Some(request)=pending.take(){
                    let _=request.reply.send(memo.filter(|v|v.text.len()<=MAX_MEMO_BYTES));
                }
            },
            NodeFrame::Hello(_)=>bail!("unexpected hello"),
            NodeFrame::Event(ev)=>{ensure!(ev.node_id==e.node_id,"wrong node");queue::ingest(&h,&ev).await?;ws.send(Message::Text(encode(&HubFrame::Received(ev.event_id))?.into())).await?}
        }},
        Some(Ok(Message::Ping(_)|Message::Pong(_)))=>{},_=>break
        }
        }
    }
    Ok(())
}
type Params = std::collections::HashMap<String, String>;
async fn list(State(h): State<Hub>, Path(name): Path<String>, Query(mut p): Query<Params>) -> Api {
    let mut db = h.db.acquire().await?;
    if name == "runs" {
        for (field, kind) in [("id", "runs"), ("node", "nodes"), ("session", "sessions")] {
            if let Some(key) = p.get_mut(field) {
                *key = sessions::resolve(&mut db, kind, key).await?;
            }
        }
    }
    let sql = match name.as_str() {
        "nodes" => {
            "SELECT json_object('id',id,'hostname',hostname,'status',status,'capabilities',json(capabilities_json),'last_seen_at',last_seen_at) FROM nodes WHERE (?1 IS NULL OR status=?1)"
        }
        "runs" => RUNS_SQL,
        "sessions" => sessions::LIST,
        "wakes" => WAKES_SQL,
        "drains" => {
            "SELECT json_object('id',id,'scope',scope_type,'value',scope_value,'reason',reason) FROM drains"
        }
        "commands" => {
            "SELECT json_object('id',id,'run_id',run_id,'done',done,'error',error) FROM commands ORDER BY rowid DESC"
        }
        _ => return Err(anyhow::anyhow!("unknown collection").into()),
    };
    let mut query = scalar::<_, String>(sql);
    if name == "nodes" {
        query = query.bind(p.get("status"))
    }
    if name == "runs" {
        query = query
            .bind(p.get("id"))
            .bind(p.get("node"))
            .bind(p.get("session"))
            .bind(
                p.get("limit")
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(1000)
                    .clamp(1, 10000),
            )
    }
    if matches!(name.as_str(), "runs" | "wakes" | "sessions") {
        query = query.bind(sessions::include_tests(&p)?);
    }
    if name == "sessions" {
        query = query.bind(None::<String>);
    }
    if matches!(name.as_str(), "runs" | "sessions") {
        query = query.bind(p.get("tag").map(|tag| normalize_tag(tag)).transpose()?);
    }
    let rows = query.fetch_all(&mut *db).await?;
    let mut rows = rows
        .iter()
        .map(|r| parse::<V>(r))
        .collect::<serde_json::Result<Vec<_>>>()?;
    if name == "nodes" {
        for row in &mut rows {
            row["memo_online"] = json!(
                row["status"] == "APPROVED"
                    && row["id"]
                        .as_str()
                        .is_some_and(|id| h.memos.get(id).is_some())
            );
        }
    }
    for row in &mut rows {
        decorate_row(&h, row);
    }
    Ok(Json(V::Array(rows)))
}
const WAKES_SQL: &str = "SELECT json_object('id',w.id,'run_id',w.run_id,'account_id',w.account_id,'agent',json_extract(r.spec,'$.console.agent'),
                'session_name',s.name,'run_name',r.name,'hostname',n.hostname,'memo_title',r.memo_title,
                'created_at',w.created_at,'state',w.state,'attempts',w.attempts,'event_type',w.event_type,
                'last_error',w.last_error,'next_attempt_at',w.next_attempt_at,
                'is_test',json(iif(r.is_test,'true','false')),'session_test',json(iif(r.session_test,'true','false')),
                'tags',json(r.tags),'session_id',r.session_id,'node_id',r.compute_node_id,'step',r.step)
             FROM wakes w LEFT JOIN classified_runs r ON r.id=w.run_id
             LEFT JOIN sessions s ON s.id=r.session_id LEFT JOIN nodes n ON n.id=r.compute_node_id
             WHERE ?1 OR NOT r.is_test
             ORDER BY w.rowid DESC";
const RUNS_SQL: &str = "SELECT json_object(
    'run_id',r.id,'run_name',r.name,'step',r.step,'session_name',s.name,'session_id',r.session_id,
    'memo_title',r.memo_title,'memo_path',r.memo_path,'memo_sha256',r.memo_sha256,
    'session_dir',coalesce(nullif(json_extract(r.spec,'$.session.session_dir'),''),nullif(s.session_dir,'')),
    'is_test',json(iif(r.is_test,'true','false')),'session_test',json(iif(r.session_test,'true','false')),'tags',json(r.tags),
    'node_id',r.compute_node_id,'hostname',n.hostname,'state',r.state,'account_id',r.account_id,'agent',json_extract(r.spec,'$.console.agent'),
    'queue',json_extract(r.spec,'$.queue'),
    'stop_reason',coalesce(
        CASE WHEN r.state='STOPPED' AND r.started_at IS NULL THEN (SELECT json_extract(payload_json,'$.stop_reason') FROM events WHERE run_id=r.id AND kind='TRANSITION' ORDER BY rowid DESC LIMIT 1) END,
        (SELECT json_extract(body,'$.action.reason') FROM commands WHERE run_id=r.id AND json_extract(body,'$.action.type')='STOP' ORDER BY rowid DESC LIMIT 1)),
    'pause_reason',CASE WHEN r.pause_requested OR r.state='PAUSED' THEN (SELECT json_extract(body,'$.action.reason') FROM commands WHERE run_id=r.id AND json_extract(body,'$.action.type')='PAUSE' ORDER BY rowid DESC LIMIT 1) END,
    'alert',json(CASE WHEN r.state IN ('RUNNING','PAUSED') THEN (SELECT json_extract(payload_json,'$.report') FROM events WHERE run_id=r.id AND kind='ALERT' ORDER BY rowid DESC LIMIT 1) END),
    'exit_code',r.exit_code,'fail_reason',r.fail_reason,'created_at',r.created_at,
    'started_at',r.started_at,'finished_at',r.finished_at,
    'pause_requested',json(iif(r.pause_requested,'true','false')),
    'stop_requested',json(iif(r.stop_requested,'true','false')),
    'no_wake',json(iif(coalesce(json_extract(r.spec,'$.no_wake'),0)=1,'true','false')),
    'wake',CASE WHEN coalesce(json_extract(r.spec,'$.no_wake'),0)=0 AND json_extract(r.spec,'$.console') IS NOT NULL THEN
      json_patch(
        json_object(
          'driver',json_extract(r.spec,'$.console.driver'),
          'agent',json_extract(r.spec,'$.console.agent'),
          'account_id',json_extract(r.spec,'$.console.account_id')
        ),
        json_patch(
          CASE WHEN coalesce(
              CASE WHEN trim(json_extract(r.spec,'$.console.pane_id'))!='' THEN json_extract(r.spec,'$.console.pane_id') END,
              CASE WHEN substr(json_extract(r.spec,'$.console.target'),1,6)!='label:' AND trim(json_extract(r.spec,'$.console.target'))!='' THEN json_extract(r.spec,'$.console.target') END
            ) IS NOT NULL
            THEN json_object('pane_id',coalesce(
              CASE WHEN trim(json_extract(r.spec,'$.console.pane_id'))!='' THEN json_extract(r.spec,'$.console.pane_id') END,
              CASE WHEN substr(json_extract(r.spec,'$.console.target'),1,6)!='label:' AND trim(json_extract(r.spec,'$.console.target'))!='' THEN json_extract(r.spec,'$.console.target') END
            ))
            ELSE json('{}') END,
          CASE WHEN substr(json_extract(r.spec,'$.console.target'),1,6)='label:' AND trim(substr(json_extract(r.spec,'$.console.target'),7))!=''
            THEN json_object('label',substr(json_extract(r.spec,'$.console.target'),7))
            ELSE json('{}') END
        )
      )
    END,
    'wake_state',(SELECT state FROM wakes WHERE run_id=r.id ORDER BY rowid DESC LIMIT 1),
    'wake_id',(SELECT id FROM wakes WHERE run_id=r.id ORDER BY rowid DESC LIMIT 1),
    'wakes',json((SELECT json_group_array(json_object('id',id,'run_id',run_id,'account_id',account_id,'state',state,
       'event_type',event_type,'attempts',attempts,'last_error',last_error,'next_attempt_at',next_attempt_at))
       FROM wakes WHERE run_id=r.id AND state!='ACKED')))
    FROM classified_runs r JOIN nodes n ON n.id=r.compute_node_id JOIN sessions s ON s.id=r.session_id
    WHERE (?1 IS NULL OR r.id=?1) AND (?2 IS NULL OR n.id=?2) AND (?3 IS NULL OR r.session_id=?3)
    AND (?5 OR NOT r.is_test) AND (?6 IS NULL OR (?6='test' AND r.is_test) OR EXISTS(SELECT 1 FROM run_tags WHERE run_id=r.id AND tag=?6)) ORDER BY r.run_order DESC LIMIT ?4";
fn dashboard_url(name: &str) -> Option<String> {
    let template = env::var("A2_DASHBOARD_URL").ok()?;
    if !template.contains("{session}") {
        return None;
    }
    let url = reqwest::Url::parse(&template.replace("{session}", name)).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| url.to_string())
}

fn decorate_row(h: &Hub, row: &mut V) {
    if row.get("session_dir").is_some_and(V::is_null)
        && let Some(parent) = row["memo_path"]
            .as_str()
            .and_then(|path| std::path::Path::new(path).parent())
            .filter(|path| !path.as_os_str().is_empty())
    {
        row["session_dir"] = json!(parent);
    }
    if let Some(name) = row["session_name"].as_str().and_then(dashboard_url) {
        row["dashboard_url"] = json!(name);
    }
    let agent = serde_json::from_value::<AgentType>(row["agent"].clone()).ok();
    if let Some(name) = row["account_id"]
        .as_str()
        .and_then(|id| h.quota.account_name_for_agent(id, agent))
    {
        row["account_name"] = json!(name);
    }
    if let Some(wakes) = row["wakes"].as_array_mut() {
        for wake in wakes {
            if let Some(name) = wake["account_id"]
                .as_str()
                .and_then(|id| h.quota.account_name_for_agent(id, agent))
            {
                wake["account_name"] = json!(name);
            }
        }
    }
}

async fn run(h: State<Hub>, Path(id): Path<String>) -> Result<Response, ErrApi> {
    let Json(v) = list(
        h.clone(),
        Path("runs".into()),
        Query(Params::from([("id".into(), id)])),
    )
    .await?;
    let mut row = v
        .get(0)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("unknown run"))?;
    // Only the single-run endpoint exposes argv. Match the node's resume fallback.
    let argv = scalar::<_, Option<String>>(
        "SELECT CASE WHEN json_extract(spec,'$.continued_from') IS NOT NULL
            THEN coalesce(json_extract(spec,'$.resume_cmd'),json_extract(spec,'$.command'))
            ELSE json_extract(spec,'$.command') END FROM runs WHERE id=?",
    )
    .bind(row["run_id"].as_str())
    .fetch_one(&h.db)
    .await?;
    row["command"] = json!(argv.as_deref().map(parse::<Vec<String>>).transpose()?);
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], Json(row)).into_response())
}
async fn control(
    State(h): State<Hub>,
    Path((kind, id, act)): Path<(String, String, String)>,
    Json(body): Json<V>,
) -> Api {
    let mut tx = h.db.begin().await?;
    let value = match kind.as_str() {
        "sessions" | "runs" if act == "test" => {
            sessions::classify(&mut tx, &kind, &id, &body).await?
        }
        "sessions" | "runs" | "targets" if act == "tags" => {
            let tag = body["tag"].as_str().context("missing tag")?;
            sessions::change_tag(&mut tx, &kind, &id, tag, true).await?
        }
        "wakes" => queue::control(&mut tx, &id, &act, &body).await?,
        "sessions" if act == "close" => sessions::close(&mut tx, &id).await?,
        "nodes" => {
            let action: NodeAction = decode(act.to_uppercase())?;
            let all = id == "all" && action == NodeAction::Approve;
            let id = if all {
                id
            } else {
                sessions::resolve(&mut tx, "nodes", &id).await?
            };
            let rows = q(
                "SELECT id,status FROM nodes WHERE id=?1 AND NOT ?2 OR (?2 AND status='PENDING')",
            )
            .bind(id)
            .bind(all)
            .fetch_all(&mut *tx)
            .await?;
            if !all && rows.len() != 1 {
                return Err(anyhow::anyhow!("unknown or ambiguous node").into());
            }
            for row in &rows {
                let s: NodeState = decode(row.get(1))?;
                q("UPDATE nodes SET status=? WHERE id=?")
                    .bind(label(s.apply(action)?))
                    .bind(row.get::<String, _>(0))
                    .execute(&mut *tx)
                    .await?;
            }
            json!({"changed":rows.len()})
        }
        "runs" => {
            let id = sessions::resolve(&mut tx, "runs", &id).await?;
            if act == "continue" {
                let active:bool=scalar("SELECT s.status='ACTIVE' FROM sessions s JOIN runs r ON s.id=r.session_id WHERE r.id=?").bind(&id).fetch_one(&mut *tx).await?;
                if !active {
                    return Err(anyhow::anyhow!("session is closed").into());
                }
            }
            let node: String = scalar(
                "SELECT compute_node_id FROM runs JOIN nodes ON nodes.id=runs.compute_node_id
                 WHERE runs.id=?1 AND status='APPROVED' AND CASE
                 WHEN ?2='stop' AND state='QUEUED' THEN 1
                 WHEN ?2='continue' THEN state IN ('STOPPED','HUNG','FAILED')
                 ELSE state IN ('SUBMITTED','RUNNING','PAUSED') END",
            )
            .bind(&id)
            .bind(&act)
            .fetch_one(&mut *tx)
            .await?;
            let action = match act.as_str() {
                "pause" => Action::Pause {
                    reason: body["reason"].as_str().unwrap_or("operator").into(),
                },
                "unpause" => Action::Unpause,
                "continue" => Action::Continue {
                    no_wake: body["no_wake"] == true,
                },
                "stop" => Action::Stop {
                    reason: body["reason"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| {
                            !s.is_empty()
                                && s.chars().count() <= 512
                                && !s.chars().any(char::is_control)
                        })
                        .context("stop reason must contain 1-512 printable characters")?
                        .into(),
                    force: body["force"] == true,
                },
                _ => return Err(anyhow::anyhow!("unsupported action").into()),
            };
            let cmd = Command {
                command_id: CommandId::random(),
                run_id: serde_json::from_value(json!(id))?,
                action,
            };
            queue::enqueue(&mut tx, &node, &cmd, None).await?;
            q("UPDATE runs SET pause_requested=CASE ? WHEN 'pause' THEN 1 WHEN 'unpause' THEN 0 ELSE pause_requested END,stop_requested=stop_requested OR ?='stop' WHERE id=?").bind(&act).bind(&act).bind(id).execute(&mut *tx).await?;
            json!(cmd)
        }
        _ => return Err(anyhow::anyhow!("unknown endpoint").into()),
    };
    tx.commit().await?;
    Ok(Json(value))
}
async fn remove_tag(
    State(h): State<Hub>,
    Path((kind, id, tag)): Path<(String, String, String)>,
) -> Api {
    let mut tx = h.db.begin().await?;
    let result = sessions::change_tag(&mut tx, &kind, &id, &tag, false).await?;
    tx.commit().await?;
    Ok(Json(result))
}
async fn drain(State(h): State<Hub>, Json(req): Json<DrainRequest>) -> Api {
    let value = json!(req.scope);
    let id:String=scalar("INSERT INTO drains(id,scope_type,scope_value,reason) VALUES(?,?,?,?) ON CONFLICT(scope_type,scope_value) DO UPDATE SET reason=excluded.reason RETURNING id").bind(EventId::random().to_string()).bind(value["scope"].as_str()).bind(value["value"].as_str().unwrap_or("")).bind(req.reason).fetch_one(&h.db).await?;
    Ok(Json(json!({"id":id})))
}
async fn undrain(State(h): State<Hub>, Path(id): Path<String>) -> Api {
    let mut db = h.db.acquire().await?;
    let id = if id == "all" {
        id
    } else {
        sessions::resolve(&mut db, "drains", &id).await?
    };
    let result = q("DELETE FROM drains WHERE id=?1 OR ?1='all'")
        .bind(id)
        .execute(&mut *db)
        .await?;
    Ok(Json(json!({"removed":result.rows_affected()})))
}
