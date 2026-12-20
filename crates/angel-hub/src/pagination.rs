use super::*;

fn current_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn cutoff(p: &Params, now: i64) -> Result<Option<i64>> {
    let seconds = match p.get("range").map(String::as_str) {
        None | Some("all") => return Ok(None),
        Some("15m") => 900,
        Some("1h") => 3600,
        Some("6h") => 21600,
        Some("24h") => 86400,
        _ => bail!("invalid time range"),
    };
    Ok(Some(now - seconds))
}

pub async fn page(
    State(h): State<Hub>,
    Path(collection): Path<String>,
    Query(p): Query<Params>,
) -> Api {
    let tests = sessions::include_tests(&p)?;
    let cutoff = cutoff(&p, current_time())?;
    let base = match collection.as_str() {
        "sessions" => sessions::LIST.replace("?2", "NULL").replace("?3", "NULL"),
        "runs" => RUNS_SQL
            .replace("?1", "NULL")
            .replace("?2", "NULL")
            .replace("?3", "NULL")
            .replace("?4", "-1")
            .replace("?5", "?1")
            .replace("?6", "NULL"),
        "wakes" => WAKES_SQL.to_owned(),
        _ => return Err(anyhow::anyhow!("unknown paginated collection").into()),
    };
    let size = p
        .get("size")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let requested = p
        .get("page")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(1)
        .max(1);
    let search = p
        .get("search")
        .map(|v| v.trim().to_lowercase())
        .unwrap_or_default();
    let tag = p.get("tag").map(String::as_str).unwrap_or("");
    let state = p.get("state").map(String::as_str).unwrap_or("");
    let recent = collection == "runs" && p.get("order").is_some_and(|v| v == "recent");
    if recent && search.is_empty() && tag.is_empty() && state.is_empty() {
        let total: i64 = scalar("SELECT count(*) FROM classified_runs WHERE (?1 OR NOT is_test)
            AND (?2 IS NULL OR state IN ('RUNNING','QUEUED','SUBMITTED','PAUSED') OR coalesce(finished_at,started_at,created_at)>=?2)")
            .bind(tests).bind(cutoff)
            .fetch_one(&h.db)
            .await?;
        let page = requested.min(((total + size - 1) / size).max(1));
        let sql = RUNS_SQL.replace(
            "ORDER BY r.run_order DESC LIMIT ?4",
            "AND (?8 IS NULL OR r.state IN ('RUNNING','QUEUED','SUBMITTED','PAUSED') OR coalesce(r.finished_at,r.started_at,r.created_at)>=?8)
             ORDER BY CASE r.state WHEN 'RUNNING' THEN 0 WHEN 'QUEUED' THEN 1 ELSE 2 END,
             CASE WHEN r.state='QUEUED' THEN r.run_order ELSE -r.run_order END LIMIT ?4 OFFSET ?7",
        );
        let rows = scalar::<_, String>(&sql)
            .bind(None::<String>)
            .bind(None::<String>)
            .bind(None::<String>)
            .bind(size)
            .bind(tests)
            .bind(None::<String>)
            .bind((page - 1) * size)
            .bind(cutoff)
            .fetch_all(&h.db)
            .await?;
        let mut rows = rows
            .iter()
            .map(|row| parse::<V>(row))
            .collect::<serde_json::Result<Vec<_>>>()?;
        for row in &mut rows {
            decorate_row(&h, row);
        }
        return Ok(Json(
            json!({"total":total,"page":page,"size":size,"rows":rows}),
        ));
    }
    let mut accounts = Vec::new();
    if !search.is_empty() && !search.starts_with("tag:") {
        let rows = q("SELECT DISTINCT account_id, json_extract(spec,'$.console.agent') AS agent
            FROM classified_runs WHERE account_id IS NOT NULL AND (?1 OR NOT is_test)
            UNION SELECT DISTINCT w.account_id, json_extract(r.spec,'$.console.agent')
            FROM wakes w JOIN classified_runs r ON r.id=w.run_id WHERE w.account_id IS NOT NULL AND (?1 OR NOT r.is_test)")
            .bind(tests).fetch_all(&h.db).await?;
        for row in rows {
            let id: String = row.get("account_id");
            let agent: Option<String> = row.get("agent");
            let provider = agent
                .as_ref()
                .and_then(|value| serde_json::from_value(json!(value)).ok());
            if h.quota
                .account_name_for_agent(&id, provider)
                .is_some_and(|name| name.to_lowercase().contains(&search))
            {
                accounts.push(json!({"id":id,"agent":agent}));
            }
        }
    }
    let sql = format!(
        "WITH base(item) AS ({base}), records AS (
            SELECT item, row_number() OVER () AS ordinal,
                coalesce(item->>'activity',item->>'state',item->>'status') AS state,
                CASE WHEN item->>'is_test' AND NOT EXISTS(SELECT 1 FROM json_each(item->'tags') WHERE value='test')
                    THEN json_insert(item->'tags','$[#]','test') ELSE item->'tags' END AS tags
            FROM base WHERE ?9 IS NULL OR ({range_filter})
        ), filtered AS (
            SELECT * FROM records WHERE (?2='' OR state=?2)
                AND (?3='' OR EXISTS(SELECT 1 FROM json_each(tags) WHERE value=?3))
                AND (?4='' OR CASE WHEN substr(?4,1,4)='tag:' THEN
                    EXISTS(SELECT 1 FROM json_each(tags) WHERE value=trim(substr(?4,5)))
                ELSE EXISTS(SELECT 1 FROM json_each(item) WHERE key IN
                    ('id','name','display_name','session_name','run_name','run_id','hostname','tags','memo_title',
                     'activity','status','state','queue','run_count','created_at','closed_at','step','stop_reason',
                     'started_at','finished_at','exit_code','fail_reason','wake_state','memo_path','memo_sha256',
                     'account_id','account_name','event_type','attempts','next_attempt_at','last_error')
                    AND instr(lower(CAST(value AS TEXT)),?4)>0)
                OR EXISTS(SELECT 1 FROM json_each(?8) a WHERE a.value->>'id'=item->>'account_id'
                    AND a.value->>'agent' IS item->>'agent') {session_search} END)
        ), totals AS (SELECT count(*) AS total FROM filtered),
        position AS (SELECT total, min(?5,max(1,(total+?6-1)/?6)) AS page FROM totals),
        window AS (
            SELECT item FROM filtered ORDER BY
                CASE WHEN ?7 THEN CASE state WHEN 'RUNNING' THEN 0 WHEN 'QUEUED' THEN 1 ELSE 2 END ELSE 0 END,
                CASE WHEN ?7 AND state='QUEUED' THEN -ordinal ELSE ordinal END
            LIMIT ?6 OFFSET (SELECT (page-1)*?6 FROM position)
        )
        SELECT json_object('total',total,'page',page,'size',?6,
            'rows',json((SELECT json_group_array(json(item)) FROM window)),
            'states',json((SELECT json_group_array(state) FROM (SELECT DISTINCT state FROM records ORDER BY state))),
            'tags',json((SELECT json_group_array(value) FROM (SELECT DISTINCT value FROM records,json_each(tags) ORDER BY value))))
        FROM position",
        range_filter = match collection.as_str() {
            "sessions" => "EXISTS(SELECT 1 FROM sessions s WHERE s.id=item->>'id' AND
                (s.updated_at>=?9 OR EXISTS(SELECT 1 FROM classified_runs r WHERE r.session_id=s.id
                    AND (?1 OR NOT r.is_test) AND (r.state IN ('RUNNING','QUEUED','SUBMITTED','PAUSED')
                    OR coalesce(r.finished_at,r.started_at,r.created_at)>=?9))))",
            "runs" => "item->>'state' IN ('RUNNING','QUEUED','SUBMITTED','PAUSED') OR
                coalesce(item->>'finished_at',item->>'started_at',item->>'created_at')>=?9",
            "wakes" => "item->>'state'!='ACKED' OR EXISTS(SELECT 1 FROM wakes w WHERE w.id=item->>'id'
                AND coalesce(w.acked_at,w.created_at)>=?9)",
            _ => unreachable!(),
        },
        session_search = if collection == "sessions" {
            "OR EXISTS(SELECT 1 FROM classified_runs r WHERE r.session_id=item->>'id' AND (?1 OR NOT r.is_test)
                AND (instr(lower(coalesce(r.name,'')||' '||r.id||' '||r.state||' '||
                    coalesce(r.memo_title,'')||' '||r.tags||' '||coalesce(r.memo_path,'')||' '||
                    coalesce(r.account_id,'')||' '||coalesce(json_extract(r.spec,'$.queue'),'')),?4)>0
                    OR EXISTS(SELECT 1 FROM json_each(?8) a WHERE a.value->>'id'=r.account_id
                        AND a.value->>'agent' IS json_extract(r.spec,'$.console.agent'))))"
        } else { "" }
    );
    let result: String = scalar(&sql)
        .bind(tests)
        .bind(state)
        .bind(tag)
        .bind(search)
        .bind(requested)
        .bind(size)
        .bind(recent)
        .bind(encode(&accounts)?)
        .bind(cutoff)
        .fetch_one(&h.db)
        .await?;
    let mut result: V = parse(&result)?;
    for row in result["rows"].as_array_mut().unwrap() {
        decorate_row(&h, row);
    }
    Ok(Json(result))
}

pub async fn summary(State(h): State<Hub>, Query(p): Query<Params>) -> Api {
    let tests = sessions::include_tests(&p)?;
    let now = current_time() + 1;
    let cutoff = cutoff(&p, now - 1)?;
    let (start, width, count) = if let Some(since) = cutoff {
        let span = now - 1 - since;
        let width = match span {
            900 => 60,
            3600 => 300,
            21600 => 900,
            _ => 3600,
        };
        (since, width, span / width)
    } else {
        let earliest: Option<i64> =
            scalar("SELECT min(finished_at) FROM classified_runs WHERE ?1 OR NOT is_test")
                .bind(tests)
                .fetch_one(&h.db)
                .await?;
        let width = ((now - earliest.unwrap_or(now - 86400) + 23) / 24).max(60);
        (now - 24 * width, width, 24)
    };
    let rows = q("SELECT state, count(*) AS count,
        CASE WHEN finished_at>=?2 AND finished_at<?3 THEN min(?6-1,(finished_at-?2)/?4) ELSE -1 END AS bin
        FROM classified_runs WHERE (?1 OR NOT is_test)
            AND (?5 IS NULL OR state IN ('RUNNING','QUEUED','SUBMITTED','PAUSED')
            OR coalesce(finished_at,started_at,created_at)>=?5) GROUP BY state,bin")
    .bind(tests)
    .bind(start)
    .bind(now)
    .bind(width)
    .bind(cutoff)
    .bind(count)
    .fetch_all(&h.db)
    .await?;
    let mut states = std::collections::BTreeMap::<String, i64>::new();
    let mut bins = vec![[0i64; 3]; count as usize];
    let mut failed = 0;
    for row in rows {
        let state: String = row.get("state");
        let count: i64 = row.get("count");
        *states.entry(state.clone()).or_default() += count;
        let bin: i64 = row.get("bin");
        if let Some(bucket) = bins.get_mut(bin as usize) {
            if matches!(state.as_str(), "FAILED" | "HUNG") {
                failed += count;
            }
            bucket[match state.as_str() {
                "DONE" => 0,
                "STOPPED" => 2,
                _ => 1,
            }] += count;
        }
    }
    let sessions: i64 = scalar("SELECT count(*) FROM sessions s
        WHERE (?1 OR EXISTS(SELECT 1 FROM classified_runs r WHERE r.session_id=s.id AND NOT r.is_test))
        AND (?2 IS NULL OR s.updated_at>=?2 OR EXISTS(SELECT 1 FROM classified_runs r
            WHERE r.session_id=s.id AND (?1 OR NOT r.is_test)
            AND (r.state IN ('RUNNING','QUEUED','SUBMITTED','PAUSED')
            OR coalesce(r.finished_at,r.started_at,r.created_at)>=?2)))")
        .bind(tests).bind(cutoff).fetch_one(&h.db).await?;
    let wakes = q(
        "SELECT count(*) AS total, count(CASE WHEN w.state!='ACKED' THEN 1 END) AS pending
        FROM wakes w LEFT JOIN classified_runs r ON r.id=w.run_id WHERE (?1 OR NOT r.is_test)
        AND (?2 IS NULL OR w.state!='ACKED' OR coalesce(w.acked_at,w.created_at)>=?2)",
    )
    .bind(tests)
    .bind(cutoff)
    .fetch_one(&h.db)
    .await?;
    Ok(Json(
        json!({"states":states,"bins":bins,"failed":failed,"now":now,"start":start,"width":width,
        "sessions":sessions,"runs":states.values().sum::<i64>(),"wakes":wakes.get::<i64,_>("total"),
        "pending":wakes.get::<i64,_>("pending")}),
    ))
}
