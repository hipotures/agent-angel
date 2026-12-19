use super::*;
pub async fn enqueue(
    db: &mut SqliteConnection,
    node: &str,
    c: &Command,
    wake: Option<&str>,
) -> Result<()> {
    q("INSERT INTO commands(id,node_id,run_id,body,wake_id) VALUES(?,?,?,?,?)")
        .bind(c.command_id.to_string())
        .bind(node)
        .bind(c.run_id.to_string())
        .bind(encode(c)?)
        .bind(wake)
        .execute(db)
        .await?;
    Ok(())
}
pub async fn ingest(h: &Hub, e: &Event) -> Result<()> {
    let mut tx = h.db.begin().await?;
    let db = &mut *tx;
    let node = e.node_id.to_string();
    ensure!(q("UPDATE nodes SET last_seen_at=unixepoch() WHERE id=? AND status IN ('APPROVED','DISABLED')").bind(&node).execute(&mut *db).await?.rows_affected()==1,"node not approved");
    let inserted = q(
        "INSERT OR IGNORE INTO events(id,node_id,kind,payload_json,created_at) VALUES(?,?,?,?,?)",
    )
    .bind(e.event_id.to_string())
    .bind(&node)
    .bind(json!(e.payload)["type"].as_str())
    .bind(encode(&e.payload)?)
    .bind(e.created_at_ms)
    .execute(&mut *db)
    .await?;
    if inserted.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(());
    }
    let mut cause = None;
    let run = match &e.payload {
        EventBody::Submitted { spec: s } => {
            s.validate()?;
            ensure!(s.agent_node_id == e.node_id, "foreign run");
            let session = &s.session;
            q("INSERT INTO sessions(id,name,compute_node_id,session_dir) VALUES(?,?,?,?) ON CONFLICT(id) DO UPDATE SET updated_at=unixepoch()").bind(session.id.to_string()).bind(&session.name).bind(&node).bind(session.session_dir.to_string_lossy().as_ref()).execute(&mut *db).await?;
            q("INSERT INTO runs(id,session_id,compute_node_id,agent_node_id,state,spec,account_id) VALUES(?,?,?,?,'SUBMITTED',?,?)").bind(s.id.to_string()).bind(session.id.to_string()).bind(&node).bind(&node).bind(encode(s)?).bind(s.console.as_ref().map(|c|&c.account_id)).execute(&mut *db).await?;
            Some(s.id)
        }
        EventBody::Transition {
            run_id,
            event,
            exit_code,
        } => {
            let id = run_id.to_string();
            let state: RunState = decode(
                scalar("SELECT state FROM runs WHERE id=? AND compute_node_id=?")
                    .bind(&id)
                    .bind(&node)
                    .fetch_one(&mut *db)
                    .await?,
            )?;
            let next = state.apply(*event)?;
            if next.terminal() {
                q("UPDATE runs SET pause_requested=0,stop_requested=0 WHERE id=?")
                    .bind(&id)
                    .execute(&mut *db)
                    .await?;
                cause = Some(decode(label(next))?)
            }
            let reason = if let RunEvent::Failed { reason } = event {
                Some(label(reason))
            } else {
                None
            };
            q("UPDATE runs SET state=?,exit_code=?,fail_reason=?,started_at=coalesce(started_at,?),finished_at=? WHERE id=?").bind(label(next)).bind(exit_code).bind(reason).bind(e.created_at_ms/1000).bind(next.terminal().then_some(e.created_at_ms/1000)).bind(id).execute(&mut *db).await?;
            Some(*run_id)
        }
        EventBody::Alert { run_id, .. } => {
            cause = Some(WakeCause::Alert);
            Some(*run_id)
        }
        EventBody::Ack { run_id, wake_id } => {
            let id = wake_id.to_string();
            ensure!(q("UPDATE wakes SET state='ACKED',acked_at=unixepoch() WHERE id=? AND run_id=? AND attempts>0").bind(&id).bind(run_id.to_string()).execute(&mut *db).await?.rows_affected()==1,"unknown wake");
            q("UPDATE commands SET done=1 WHERE wake_id=?")
                .bind(id)
                .execute(&mut *db)
                .await?;
            q("UPDATE runs SET acked_at=unixepoch() WHERE id=?")
                .bind(run_id.to_string())
                .execute(&mut *db)
                .await?;
            Some(*run_id)
        }
        EventBody::CommandResult { command_id, error } => {
            let wake: Option<String> = scalar(
                "UPDATE commands SET done=1,error=? WHERE id=? AND node_id=? RETURNING wake_id",
            )
            .bind(error)
            .bind(command_id.to_string())
            .bind(&node)
            .fetch_one(&mut *db)
            .await?;
            if let (Some(w), Some(err)) = (wake, error) {
                q("UPDATE wakes SET last_error=?,next_attempt_at=unixepoch()+30 WHERE id=? AND state='WAKING'").bind(err).bind(w).execute(&mut *db).await?;
            }
            None
        }
        EventBody::Heartbeat => None,
    };
    if let Some(run) = run {
        let id = run.to_string();
        let spec: RunSpec = parse(
            &scalar::<_, String>("SELECT spec FROM runs WHERE id=? AND compute_node_id=?")
                .bind(&id)
                .bind(&node)
                .fetch_one(&mut *db)
                .await?,
        )?;
        q("UPDATE events SET run_id=? WHERE id=?")
            .bind(&id)
            .bind(e.event_id.to_string())
            .execute(&mut *db)
            .await?;
        if let Some(c) = cause.filter(|_| !spec.no_wake) {
            q("INSERT INTO wakes(id,run_id,account_id,priority,event_type) VALUES(?,?,?,?,?)")
                .bind(WakeId::random().to_string())
                .bind(id)
                .bind(spec.console.unwrap().account_id)
                .bind(c.priority())
                .bind(label(c))
                .execute(&mut *db)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
const HELD: &str = "EXISTS(SELECT 1 FROM drains d WHERE scope_type='global' OR (scope_type='account' AND scope_value=w.account_id) OR (scope_type='node' AND scope_value=(SELECT compute_node_id FROM runs WHERE id=w.run_id)))";
pub async fn tick(h: &Hub) -> Result<()> {
    let mut tx = h.db.begin().await?;
    q("UPDATE commands SET done=1 WHERE wake_id IN (SELECT id FROM wakes WHERE state='WAKING' AND next_attempt_at<=unixepoch())").execute(&mut *tx).await?;
    q("UPDATE wakes SET state='WAITING_QUOTA',last_error='ACK_TIMEOUT',next_attempt_at=unixepoch()+min(900,30 << min(5,attempts-1)) WHERE state='WAKING' AND next_attempt_at<=unixepoch()").execute(&mut *tx).await?;
    q(&format!("UPDATE wakes AS w SET state=CASE WHEN {HELD} THEN 'HELD' ELSE 'WAITING_QUOTA' END WHERE state IN ('HELD','WAITING_QUOTA') AND ((state='HELD') != ({HELD}))")).execute(&mut *tx).await?;
    tx.commit().await?;
    let rows=q("SELECT w.*,r.spec,r.agent_node_id FROM wakes w JOIN runs r ON r.id=w.run_id JOIN nodes n ON n.id=r.agent_node_id WHERE n.status='APPROVED' AND n.last_seen_at>unixepoch()-90 AND w.state='WAITING_QUOTA' AND next_attempt_at<=unixepoch() AND NOT EXISTS(SELECT 1 FROM wakes b WHERE b.account_id=w.account_id AND b.state='WAKING') ORDER BY priority DESC,w.rowid").fetch_all(&h.db).await?;
    let mut accounts = std::collections::HashSet::new();
    for row in rows {
        let account: String = row.get("account_id");
        if !accounts.insert(account.clone()) {
            continue;
        }
        let id: String = row.get("id");
        let decision = h.quota.check(&account).await;
        if !decision.as_ref().is_ok_and(angel_hub::quota_ready) {
            let retry = decision
                .as_ref()
                .ok()
                .and_then(|d| d.retry_after_secs)
                .unwrap_or(30)
                .clamp(1, 604800);
            q("UPDATE wakes SET last_error=?,next_attempt_at=unixepoch()+? WHERE account_id=? AND state='WAITING_QUOTA'").bind(decision.err().map(|e|e.to_string()).unwrap_or("quota unavailable".into())).bind(retry as i64).bind(&account).execute(&h.db).await?;
            continue;
        }
        let mut tx = h.db.begin().await?;
        let node: String = row.get("agent_node_id");
        let result=q(&format!("UPDATE wakes AS w SET state='WAKING',attempts=attempts+1,next_attempt_at=unixepoch()+120,last_error=NULL WHERE id=? AND state='WAITING_QUOTA' AND NOT {HELD} AND EXISTS(SELECT 1 FROM nodes WHERE id=? AND status='APPROVED')")).bind(&id).bind(&node).execute(&mut *tx).await?;
        if result.rows_affected() == 1 {
            let spec: RunSpec = parse(row.get("spec"))?;
            let context = WakeContext {
                run_id: spec.id,
                cause: decode(row.get("event_type"))?,
                memo_path: spec.memo_path,
                summary_path: spec.session.session_dir.join(".a2/summary.txt"),
            };
            enqueue(
                &mut tx,
                &node,
                &Command {
                    command_id: CommandId::random(),
                    run_id: spec.id,
                    action: Action::WakeAgent {
                        wake_id: decode(id.clone())?,
                        context,
                    },
                },
                Some(&id),
            )
            .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
