use super::*;
use anyhow::Context;
use sqlx::SqliteConnection;

fn slug(name: &str) -> String {
    let name: String = name
        .chars()
        .take(80)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.trim_matches('-').is_empty() {
        "session".into()
    } else {
        name
    }
}

async fn free_name(db: &mut SqliteConnection, name: &str) -> Result<String> {
    let base = slug(name);
    let mut candidate = base.clone();
    for i in 2.. {
        if !scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM sessions WHERE name=?)")
            .bind(&candidate)
            .fetch_one(&mut *db)
            .await?
        {
            return Ok(candidate);
        }
        let suffix = format!("-{i}");
        candidate = format!("{}{}", &base[..base.len().min(80 - suffix.len())], suffix);
    }
    unreachable!()
}

pub async fn migrate(pool: &SqlitePool) -> Result<()> {
    let mut tx = pool.begin().await?;
    let version: i64 = scalar("PRAGMA user_version").fetch_one(&mut *tx).await?;
    ensure!(version <= 3, "unsupported database version {version}");
    if version == 1 {
        sqlx::raw_sql("
        ALTER TABLE sessions RENAME COLUMN compute_node_id TO node_id;
        ALTER TABLE sessions ADD COLUMN status TEXT NOT NULL DEFAULT 'ACTIVE' CHECK(status IN ('ACTIVE','CLOSED'));
        ALTER TABLE sessions ADD COLUMN closed_at INTEGER;
        ALTER TABLE runs ADD COLUMN name TEXT;
        ALTER TABLE runs ADD COLUMN step INTEGER;
        ALTER TABLE runs ADD COLUMN memo_path TEXT;
        ALTER TABLE runs ADD COLUMN memo_title TEXT;
        ALTER TABLE runs ADD COLUMN memo_sha256 TEXT;
        WITH numbered AS MATERIALIZED (
            SELECT id,row_number() OVER(PARTITION BY session_id ORDER BY created_at,rowid) AS num FROM runs
        )
        UPDATE runs SET step=n.num,name='#'||n.num,
          memo_path=json_extract(spec,'$.memo_path'),memo_title=json_extract(spec,'$.memo_title'),
          memo_sha256=json_extract(spec,'$.memo_sha256') FROM numbered n WHERE runs.id=n.id;
        ").execute(&mut *tx).await?;
        let old = q("SELECT id,coalesce(name,'session') FROM sessions ORDER BY rowid")
            .fetch_all(&mut *tx)
            .await?;
        q("UPDATE sessions SET name=NULL").execute(&mut *tx).await?;
        q("CREATE UNIQUE INDEX session_names ON sessions(name)")
            .execute(&mut *tx)
            .await?;
        for row in old {
            let name = free_name(&mut tx, row.get(1)).await?;
            q("UPDATE sessions SET name=? WHERE id=?")
                .bind(name)
                .bind(row.get::<String, _>(0))
                .execute(&mut *tx)
                .await?;
        }
    }
    if version < 2 {
        sqlx::raw_sql(include_str!("schema.sql"))
            .execute(&mut *tx)
            .await?;
    }
    q("CREATE INDEX IF NOT EXISTS commands_by_run ON commands(run_id)")
        .execute(&mut *tx)
        .await?;
    if version < 3 {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS test_sessions(
                session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE);
            CREATE TABLE session_tags(
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                tag TEXT NOT NULL, PRIMARY KEY(session_id,tag));
            CREATE TABLE run_tags(
                run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
                tag TEXT NOT NULL, PRIMARY KEY(run_id,tag));
            INSERT INTO session_tags SELECT session_id,'test' FROM test_sessions;
            INSERT INTO run_tags SELECT id,'test' FROM runs WHERE json_extract(spec,'$.is_test')=1;
            DROP VIEW IF EXISTS classified_runs;
            DROP TABLE test_sessions;
            CREATE INDEX session_tags_by_tag ON session_tags(tag,session_id);
            CREATE INDEX run_tags_by_tag ON run_tags(tag,run_id);
            CREATE VIEW classified_runs AS
            SELECT r.rowid AS run_order,r.*,
                EXISTS(SELECT 1 FROM session_tags WHERE session_id=r.session_id AND tag='test') AS session_test,
                EXISTS(SELECT 1 FROM run_tags WHERE run_id=r.id AND tag='test')
                    OR EXISTS(SELECT 1 FROM session_tags WHERE session_id=r.session_id AND tag='test') AS is_test,
                (SELECT json_group_array(tag) FROM (SELECT tag FROM run_tags WHERE run_id=r.id ORDER BY tag)) AS tags
            FROM runs r;
            PRAGMA user_version=3;",
        ).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn resolve(db: &mut SqliteConnection, kind: &str, key: &str) -> Result<String> {
    let (table, name) = match kind {
        "runs" => ("runs", "name"),
        "targets" => (
            "(SELECT id, name FROM runs UNION ALL SELECT id, name FROM sessions)",
            "name",
        ),
        "wakes" => (
            "(SELECT id, name FROM runs UNION ALL SELECT id, NULL FROM wakes)",
            "name",
        ),
        "sessions" => ("sessions", "name"),
        "nodes" => ("nodes", "hostname"),
        "drains" => ("drains", "id"),
        _ => bail!("unknown collection"),
    };
    ensure!(!key.is_empty(), "missing identifier");
    // A literal name takes precedence over a partial UUID. Never choose between duplicates.
    let sql=format!("SELECT id,CASE WHEN id=lower(?1) THEN 0 WHEN {name}=?1 THEN 1 ELSE 2 END AS priority
        FROM {table} WHERE {name}=?1 OR substr(id,1,length(?1))=lower(?1) ORDER BY priority LIMIT 2");
    let matches = q(&sql).bind(key).fetch_all(db).await?;
    let first = matches
        .first()
        .with_context(|| format!("unknown {kind} identifier: {key}"))?;
    if let Some(second) = matches.get(1) {
        ensure!(
            first.get::<i64, _>(1) != second.get::<i64, _>(1),
            "ambiguous {kind} identifier '{key}', use a longer UUID prefix"
        );
    }
    let id = first.get::<String, _>(0);
    Ok(id)
}

pub async fn insert(db: &mut SqliteConnection, s: &RunSpec) -> Result<()> {
    let mut run = s.clone();
    let node = s.agent_node_id.to_string();
    let session = &mut run.session;
    let lookup = if s.named_session { "name" } else { "id" };
    let key = if s.named_session {
        session.name.clone()
    } else {
        session.id.to_string()
    };
    let existing = q(&format!(
        "SELECT id,name,node_id,status FROM sessions WHERE {lookup}=?"
    ))
    .bind(key)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(row) = existing {
        ensure!(
            row.get::<String, _>("node_id") == node,
            "session belongs to a different node"
        );
        ensure!(
            row.get::<String, _>("status") == "ACTIVE",
            "session is closed"
        );
        session.id = decode(row.get("id"))?;
        session.name = row.get("name");
    } else {
        if s.named_session {
            session.id = SessionId::random();
        } else {
            session.name = free_name(db, &session.name).await?;
        }
        q("INSERT INTO sessions(id,name,node_id,session_dir) VALUES(?,?,?,?)")
            .bind(session.id.to_string())
            .bind(&session.name)
            .bind(&node)
            .bind(session.session_dir.to_string_lossy().as_ref())
            .execute(&mut *db)
            .await?;
    }
    let sid = session.id.to_string();
    run.tags = s.normalized_tags()?;
    let session_test: bool =
        scalar("SELECT EXISTS(SELECT 1 FROM session_tags WHERE session_id=? AND tag='test')")
            .bind(&sid)
            .fetch_one(&mut *db)
            .await?;
    if session_test && !run.tags.iter().any(|tag| tag == "test") {
        run.tags.push("test".into());
        run.tags.sort();
    }
    run.is_test = run.tags.iter().any(|tag| tag == "test");
    // Multiple outstanding steps are safe only under the same node FIFO.
    let conflict: bool = scalar(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE session_id=?1
         AND state IN ('QUEUED','SUBMITTED','RUNNING','PAUSED')
         AND (?2 IS NULL OR json_extract(spec,'$.queue') IS NOT ?2))",
    )
    .bind(&sid)
    .bind(&s.queue)
    .fetch_one(&mut *db)
    .await?;
    ensure!(
        !conflict,
        "session already has an active run; use its queue or wait"
    );
    let step: i64 = scalar("SELECT coalesce(max(step),0)+1 FROM runs WHERE session_id=?")
        .bind(&sid)
        .fetch_one(&mut *db)
        .await?;
    let name = run
        .run_name
        .get_or_insert_with(|| format!("#{step}"))
        .clone();
    q("UPDATE sessions SET updated_at=unixepoch() WHERE id=?")
        .bind(&sid)
        .execute(&mut *db)
        .await?;
    q("INSERT INTO runs(id,session_id,compute_node_id,agent_node_id,state,spec,account_id,name,step,memo_path,memo_title,memo_sha256) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")
        .bind(s.id.to_string()).bind(sid).bind(&node).bind(&node).bind(if run.queue.is_some() {"QUEUED"} else {"SUBMITTED"}).bind(encode(&run)?)
        .bind(s.console.as_ref().map(|c|&c.account_id)).bind(name).bind(step)
        .bind(s.memo_path.to_string_lossy().as_ref()).bind(&s.memo_title).bind(&s.memo_sha256).execute(&mut *db).await?;
    for tag in &run.tags {
        q("INSERT INTO run_tags(run_id,tag) VALUES(?,?)")
            .bind(s.id.to_string())
            .bind(tag)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

pub async fn submit(State(h): State<Hub>, Json(event): Json<Event>) -> Api {
    let EventBody::Submitted { spec } = &event.payload else {
        return Err(anyhow::anyhow!("expected submission").into());
    };
    queue::ingest(&h, &event).await?;
    let spec: String = scalar("SELECT spec FROM runs WHERE id=? AND compute_node_id=?")
        .bind(spec.id.to_string())
        .bind(event.node_id.to_string())
        .fetch_one(&h.db)
        .await?;
    let run: RunSpec = parse(&spec)?;
    let mut db = h.db.acquire().await?;
    let mut data = tag_status(&mut db, "runs", &run.id.to_string()).await?;
    data["session_id"] = json!(run.session.id);
    data["session_name"] = json!(run.session.name);
    data["run_name"] = json!(run.run_name);
    Ok(Json(data))
}

async fn tag_status(db: &mut SqliteConnection, kind: &str, id: &str) -> Result<V> {
    let sql = if kind == "sessions" {
        "SELECT json_object('id',id,'tags',json((SELECT json_group_array(tag) FROM
          (SELECT tag FROM session_tags WHERE session_id=s.id ORDER BY tag))),
          'is_test',json(iif(EXISTS(SELECT 1 FROM session_tags WHERE session_id=s.id AND tag='test'),'true','false')))
          FROM sessions s WHERE id=?"
    } else {
        "SELECT json_object('id',id,'tags',json(tags),'is_test',json(iif(is_test,'true','false')))
          FROM classified_runs WHERE id=?"
    };
    Ok(parse(
        &scalar::<_, String>(sql).bind(id).fetch_one(db).await?,
    )?)
}

pub async fn change_tag(
    db: &mut SqliteConnection,
    kind: &str,
    key: &str,
    tag: &str,
    add: bool,
) -> Result<V> {
    ensure!(
        matches!(kind, "sessions" | "runs" | "targets"),
        "unknown tag target"
    );
    let tag = normalize_tag(tag)?;
    let id = resolve(db, kind, key).await?;
    let session = if kind == "targets" {
        scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?)")
            .bind(&id)
            .fetch_one(&mut *db)
            .await?
    } else {
        kind == "sessions"
    };
    let (table, column) = if session {
        ("session_tags", "session_id")
    } else {
        ("run_tags", "run_id")
    };
    let sql = if add {
        format!("INSERT OR IGNORE INTO {table}({column},tag) VALUES(?,?)")
    } else {
        format!("DELETE FROM {table} WHERE {column}=? AND tag=?")
    };
    q(&sql).bind(&id).bind(&tag).execute(&mut *db).await?;
    let kind = if session { "sessions" } else { "runs" };
    let data = tag_status(db, kind, &id).await?;
    if !session {
        q("UPDATE runs SET spec=json_set(spec,'$.tags',json(?),'$.is_test',json(?)) WHERE id=?")
            .bind(encode(&data["tags"])?)
            .bind(
                if data["tags"].as_array().unwrap().iter().any(|v| v == "test") {
                    "true"
                } else {
                    "false"
                },
            )
            .bind(&id)
            .execute(db)
            .await?;
    }
    Ok(data)
}

pub async fn classify(db: &mut SqliteConnection, kind: &str, key: &str, body: &V) -> Result<V> {
    let test = body["is_test"]
        .as_bool()
        .context("is_test must be boolean")?;
    change_tag(db, kind, key, "test", test).await
}

pub async fn close(db: &mut SqliteConnection, key: &str) -> Result<V> {
    let id = resolve(db, "sessions", key).await?;
    let name:Option<String>=scalar("UPDATE sessions SET status='CLOSED',closed_at=unixepoch(),updated_at=unixepoch()
        WHERE id=? AND status='ACTIVE' AND NOT EXISTS(SELECT 1 FROM runs WHERE session_id=sessions.id AND state IN ('QUEUED','RUNNING','SUBMITTED','PAUSED')) RETURNING name")
        .bind(&id).fetch_optional(db).await?;
    Ok(
        json!({"id":id,"name":name.context("session already closed or has an active run")?,"status":"CLOSED"}),
    )
}

pub const LIST:&str="WITH visible AS (
    SELECT r.id,r.name,r.state,r.is_test,r.session_test,r.memo_title,r.session_id,json_extract(r.spec,'$.queue') AS queue,
    row_number() OVER(PARTITION BY session_id ORDER BY
      CASE WHEN state IN ('RUNNING','PAUSED','SUBMITTED') THEN 0 WHEN state='QUEUED' THEN 1 ELSE 2 END,
      CASE WHEN state='QUEUED' THEN step ELSE -step END) AS position
    FROM classified_runs r WHERE (?2 IS NULL OR r.session_id=?2) AND (?1 OR NOT r.is_test)
)
SELECT json_object('id',s.id,'name',s.name,'node_id',s.node_id,'hostname',n.hostname,'status',s.status,
    'is_test',json(iif(EXISTS(SELECT 1 FROM session_tags WHERE session_id=s.id AND tag='test') OR coalesce(min(v.is_test),0),'true','false')),
    'session_test',json(iif(EXISTS(SELECT 1 FROM session_tags WHERE session_id=s.id AND tag='test'),'true','false')),
    'tags',json((SELECT json_group_array(tag) FROM (SELECT tag FROM session_tags WHERE session_id=s.id ORDER BY tag))),
    'activity',CASE WHEN s.status='CLOSED' THEN 'CLOSED' ELSE
      coalesce(max(CASE WHEN position=1 THEN CASE state WHEN 'DONE' THEN 'IDLE' ELSE state END END),'IDLE') END,
    'queue',max(CASE WHEN position=1 THEN v.queue END),
    'display_name',CASE WHEN s.name GLOB 'session-*' AND length(s.name)=40 AND substr(s.name,9) NOT GLOB '*[^0-9a-fA-F]*' THEN
      coalesce(max(CASE WHEN position=1 AND v.name NOT LIKE '#%' THEN v.name END),'Session') || ' · ' || substr(s.name,9,8) ELSE s.name END,
    'created_at',s.created_at,'closed_at',s.closed_at,'run_count',count(v.id),
    'memo_title',max(CASE WHEN position=1 THEN v.memo_title END))
FROM sessions s JOIN nodes n ON s.node_id=n.id LEFT JOIN visible v ON v.session_id=s.id
WHERE (?2 IS NULL OR s.id=?2) AND (?3 IS NULL OR EXISTS(SELECT 1 FROM session_tags WHERE session_id=s.id AND tag=?3))
GROUP BY s.id HAVING ?1 OR count(v.id)>0 ORDER BY s.updated_at DESC,s.rowid DESC";

pub fn include_tests(p: &Params) -> Result<bool> {
    Ok(p.get("include_tests")
        .map(|v| v.parse::<bool>())
        .transpose()?
        .unwrap_or(true))
}

pub async fn show(State(h): State<Hub>, Path(key): Path<String>, Query(p): Query<Params>) -> Api {
    let tests = include_tests(&p)?;
    let mut db = h.db.acquire().await?;
    let id = resolve(&mut db, "sessions", &key).await?;
    let mut data: V = parse(
        &scalar::<_, String>(LIST)
            .bind(tests)
            .bind(&id)
            .bind(None::<String>)
            .fetch_one(&mut *db)
            .await?,
    )?;
    if let Some(url) = data["name"].as_str().and_then(dashboard_url) {
        data["dashboard_url"] = json!(url);
    }
    let rows = scalar::<_, String>(RUNS_SQL)
        .bind(None::<String>)
        .bind(None::<String>)
        .bind(&id)
        .bind(-1)
        .bind(tests)
        .bind(None::<String>)
        .fetch_all(&mut *db)
        .await?;
    data["runs"] = V::Array(
        rows.into_iter()
            .rev()
            .map(|v| parse(&v))
            .collect::<serde_json::Result<_>>()?,
    );
    for row in data["runs"].as_array_mut().unwrap() {
        decorate_row(&h, row);
    }
    let timeline=scalar::<_,String>("SELECT item FROM (
        SELECT json_object('kind','ALERT','at',e.created_at/1000,'code',json_extract(e.payload_json,'$.report.code'),
        'summary',json_extract(e.payload_json,'$.report.summary'),'run_id',e.run_id) AS item,e.created_at AS t
        FROM events e JOIN classified_runs r ON r.id=e.run_id WHERE e.kind='ALERT' AND r.session_id=?1 AND (?2 OR NOT r.is_test)
        UNION ALL
        SELECT json_object('kind','WAKE','at',w.created_at,'state',w.state,'cause',w.event_type,'run_id',w.run_id),w.created_at*1000
        FROM wakes w JOIN classified_runs r ON r.id=w.run_id WHERE r.session_id=?1 AND (?2 OR NOT r.is_test)
    ) ORDER BY t").bind(&id).bind(tests).fetch_all(&mut *db).await?;
    data["events"] = V::Array(
        timeline
            .iter()
            .map(|v| parse(v))
            .collect::<serde_json::Result<_>>()?,
    );
    Ok(Json(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migrate_v2_test_flags_to_tags_once() -> Result<()> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(include_str!("schema.sql"))
            .execute(&pool)
            .await?;
        sqlx::raw_sql(
            r#"
            INSERT INTO nodes(id,hostname,status) VALUES('node','lab','APPROVED');
            INSERT INTO sessions(id,name,node_id) VALUES('s1','trial','node'),('s2','other','node');
            INSERT INTO runs(id,session_id,compute_node_id,name,step,state,spec) VALUES
              ('r1','s1','node','first',1,'DONE','{"is_test":true}'),
              ('r2','s1','node','second',2,'DONE','{"is_test":false}'),
              ('r3','s2','node','third',1,'DONE','{}');
            CREATE TABLE test_sessions(session_id TEXT PRIMARY KEY REFERENCES sessions(id));
            INSERT INTO test_sessions VALUES('s2');
            CREATE VIEW classified_runs AS SELECT * FROM runs;
        "#,
        )
        .execute(&pool)
        .await?;
        migrate(&pool).await?;
        {
            let mut db = pool.acquire().await?;
            assert_eq!(
                tag_status(&mut db, "runs", "r1").await?["tags"],
                json!(["test"])
            );
            assert_eq!(tag_status(&mut db, "runs", "r3").await?["is_test"], true);
            assert_eq!(
                tag_status(&mut db, "sessions", "s2").await?["tags"],
                json!(["test"])
            );
            let visible = scalar::<_, String>(RUNS_SQL)
                .bind(None::<String>)
                .bind(None::<String>)
                .bind(None::<String>)
                .bind(-1)
                .bind(false)
                .bind(None::<String>)
                .fetch_all(&mut *db)
                .await?;
            assert_eq!(visible.len(), 1);
            assert_eq!(parse::<V>(&visible[0])?["run_id"], "r2");
            change_tag(&mut db, "runs", "r1", "test", false).await?;
            change_tag(&mut db, "sessions", "s2", "test", false).await?;
        }
        migrate(&pool).await?;
        let mut db = pool.acquire().await?;
        assert_eq!(tag_status(&mut db, "runs", "r1").await?["tags"], json!([]));
        assert_eq!(tag_status(&mut db, "runs", "r3").await?["is_test"], false);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_sessions_keep_history_and_resolve_unambiguous_names() -> Result<()> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(include_str!("../tests/fixtures/v1.sql"))
            .execute(&pool)
            .await?;
        sqlx::raw_sql("PRAGMA user_version=1;
            INSERT INTO nodes(id,hostname,status) VALUES('abc1','lab','APPROVED'),('abc2','lab','APPROVED');
            INSERT INTO sessions(id,name,compute_node_id) VALUES('s1','trial','abc1'),('s2','trial','abc2');
            INSERT INTO runs(id,session_id,state,spec) VALUES('aa123','s1','DONE','{\"memo_path\":\"old.md\"}'),('aa234','s1','DONE','{}'),('aa345','s2','DONE','{}');").execute(&pool).await?;
        migrate(&pool).await?;
        migrate(&pool).await?;
        let mut db = pool.acquire().await?;
        assert_eq!(resolve(&mut db, "sessions", "trial").await?, "s1");
        assert_eq!(resolve(&mut db, "sessions", "trial-2").await?, "s2");
        assert_eq!(resolve(&mut db, "runs", "#2").await?, "aa234");
        assert_eq!(resolve(&mut db, "runs", "AA1").await?, "aa123");
        for (kind, key) in [
            ("runs", "#1"),
            ("runs", "aa"),
            ("nodes", "abc"),
            ("nodes", "lab"),
        ] {
            assert!(
                resolve(&mut db, kind, key)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("ambiguous")
            );
        }
        let path: String = scalar("SELECT memo_path FROM runs WHERE id='aa123'")
            .fetch_one(&mut *db)
            .await?;
        assert_eq!(path, "old.md");
        Ok(())
    }
}
