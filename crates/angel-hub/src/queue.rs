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
            sessions::insert(db, s).await?;
            Some(s.id)
        }
        EventBody::Transition {
            run_id,
            event,
            exit_code,
            ..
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
            q("UPDATE runs SET state=?,exit_code=?,fail_reason=?,started_at=CASE WHEN state='QUEUED' AND ? THEN NULL ELSE coalesce(started_at,?) END,finished_at=? WHERE id=?").bind(label(next)).bind(exit_code).bind(reason).bind(next.terminal()).bind(e.created_at_ms/1000).bind(next.terminal().then_some(e.created_at_ms/1000)).bind(id).execute(&mut *db).await?;
            Some(*run_id)
        }
        EventBody::Alert { run_id, .. } => {
            cause = Some(WakeCause::Alert);
            Some(*run_id)
        }
        EventBody::Ack { run_id, wake_id } => {
            let id = wake_id.to_string();
            let run = run_id.to_string();
            let state: String =
                scalar("SELECT state FROM wakes WHERE id=? AND run_id=? AND attempts>0")
                    .bind(&id)
                    .bind(&run)
                    .fetch_optional(&mut *db)
                    .await?
                    .context("unknown wake")?;
            // A late node ACK after dismissal must not mark the run as acknowledged.
            if state != "ACKED" {
                close_wake(db, &id).await?;
                q("UPDATE runs SET acked_at=unixepoch() WHERE id=?")
                    .bind(run)
                    .execute(&mut *db)
                    .await?;
            }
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

async fn close_wake(db: &mut SqliteConnection, id: &str) -> Result<()> {
    q("UPDATE wakes SET state='ACKED',acked_at=unixepoch() WHERE id=?")
        .bind(id)
        .execute(&mut *db)
        .await?;
    q("UPDATE commands SET done=1 WHERE wake_id=? AND done=0")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

const HELD: &str = "EXISTS(SELECT 1 FROM drains d WHERE scope_type='global' OR (scope_type='account' AND scope_value=w.account_id) OR (scope_type='node' AND scope_value=(SELECT compute_node_id FROM runs WHERE id=w.run_id)))";
pub async fn control(db: &mut SqliteConnection, key: &str, action: &str, body: &V) -> Result<V> {
    let target = sessions::resolve(db, "wakes", key).await?;
    let rows = q(
        "SELECT id,run_id,state FROM wakes WHERE (id=?1 OR run_id=?1) AND state!='ACKED' LIMIT 2",
    )
    .bind(target)
    .fetch_all(&mut *db)
    .await?;
    let row = rows.first().context("no unacknowledged wake")?;
    ensure!(
        rows.len() == 1,
        "multiple unacknowledged wakes, use a wake ID"
    );
    let id: &str = row.get("id");
    let run: &str = row.get("run_id");
    match action {
        "dismiss" => {
            close_wake(db, id).await?;
            Ok(json!({"wake_id":id,"run_id":run,"state":"ACKED"}))
        }
        "force" => {
            ensure!(
                row.get::<&str, _>("state") == "WAITING_QUOTA",
                "wake is not waiting for quota"
            );
            let queued = q("SELECT w.*,r.spec,r.agent_node_id FROM wakes w JOIN runs r ON r.id=w.run_id WHERE w.id=?")
                .bind(id).fetch_one(&mut *db).await?;
            ensure!(
                dispatch(db, &queued).await?,
                "wake cannot be sent now: account busy, drain active or agent node unavailable"
            );
            Ok(json!({"wake_id":id,"run_id":run,"state":"WAKING"}))
        }
        "account" => {
            ensure!(
                matches!(
                    row.get::<&str, _>("state"),
                    "WAITING_QUOTA" | "HELD" | "READY_TO_WAKE"
                ),
                "wake is not queued"
            );
            let account = body["account_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                .context("missing or invalid account_id")?;
            q("UPDATE runs SET account_id=?1,spec=json_set(spec,'$.console.account_id',?1) WHERE id=?2")
                .bind(account).bind(run).execute(&mut *db).await?;
            q("UPDATE wakes SET account_id=?,last_error=NULL,next_attempt_at=unixepoch() WHERE id=?")
                .bind(account).bind(id).execute(&mut *db).await?;
            // Quota and account drains must be evaluated against the new account.
            let state: String = scalar(&format!("UPDATE wakes AS w SET state=CASE WHEN {HELD} THEN 'HELD' ELSE 'WAITING_QUOTA' END WHERE id=? RETURNING state"))
                .bind(id).fetch_one(db).await?;
            Ok(json!({"wake_id":id,"run_id":run,"account_id":account,"state":state}))
        }
        _ => bail!("unsupported wake action"),
    }
}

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
        let spec: RunSpec = parse(row.get("spec"))?;
        let agent = spec.console.as_ref().map(|console| console.agent);
        let decision = h.quota.check_for_agent(&account, agent).await;
        if !decision.as_ref().is_ok_and(angel_hub::quota_ready) {
            let retry = angel_hub::quota_retry_secs(decision.as_ref().ok());
            let reason = match decision {
                Ok(d) => {
                    let percent = |value: Option<f64>| {
                        value
                            .filter(|n| n.is_finite())
                            .map_or_else(|| "unknown".into(), |n| format!("{n:.2}%"))
                    };
                    let provider_retry = d.retry_after_secs.map_or_else(String::new, |secs| {
                        format!(", provider retry after {secs}s")
                    });
                    format!(
                        "Quota unavailable · remaining 5h: {}, weekly: {} · required: {MIN_REMAINING_QUOTA_PCT:.0}%{provider_retry} · recheck in {retry}s",
                        percent(d.remaining_5h_pct),
                        percent(d.remaining_weekly_pct)
                    )
                }
                Err(e) => format!("{e}; recheck in {retry}s"),
            };
            q("UPDATE wakes SET last_error=?,next_attempt_at=unixepoch()+? WHERE account_id=? AND state='WAITING_QUOTA' AND run_id IN (SELECT id FROM runs WHERE json_extract(spec,'$.console.agent') IS ?)").bind(reason).bind(retry as i64).bind(&account).bind(agent.map(label)).execute(&h.db).await?;
            continue;
        }
        let mut tx = h.db.begin().await?;
        dispatch(&mut tx, &row).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn dispatch(db: &mut SqliteConnection, row: &SqliteRow) -> Result<bool> {
    let id: String = row.get("id");
    let account: String = row.get("account_id");
    let spec: RunSpec = parse(row.get("spec"))?;
    let node: String = row.get("agent_node_id");
    let result=q(&format!("UPDATE wakes AS w SET state='WAKING',attempts=attempts+1,next_attempt_at=unixepoch()+120,last_error=NULL WHERE id=? AND account_id=? AND state='WAITING_QUOTA' AND NOT {HELD} AND EXISTS(SELECT 1 FROM nodes WHERE id=? AND status='APPROVED' AND last_seen_at>unixepoch()-90) AND NOT EXISTS(SELECT 1 FROM wakes b WHERE b.account_id=w.account_id AND b.state='WAKING')")).bind(&id).bind(&account).bind(&node).execute(&mut *db).await?;
    if result.rows_affected() == 0 {
        return Ok(false);
    }
    let context = WakeContext {
        run_id: spec.id,
        cause: decode(row.get("event_type"))?,
        memo_path: spec.memo_path,
        summary_path: spec.session.session_dir.join(".a2/summary.txt"),
    };
    enqueue(
        db,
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
    Ok(true)
}
