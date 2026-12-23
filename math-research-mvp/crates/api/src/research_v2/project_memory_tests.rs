use super::*;

#[tokio::test]
async fn pmem_auth_required_and_scoped_catalog() {
    let f = Fixture::new().await;
    let (status,_)=f.request(Method::POST,&f.path("/material-imports"),Some(json!({"filename":"catalog.txt","content":"甲🙂乙 source","media_type":"text/plain"})),Some("import-memory")).await;
    assert_eq!(status, StatusCode::CREATED);
    let before = f
        .store
        .read(f.project["id"].as_str().unwrap())
        .await
        .unwrap();
    let (status, page) = f
        .request(
            Method::GET,
            &f.path("/memory?kinds=material&limit=1"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["kind"], "material");
    assert!(page["catalog_revision"].is_u64());
    assert!(!page.to_string().contains("甲🙂乙 source"));
    assert_eq!(
        f.store
            .read(f.project["id"].as_str().unwrap())
            .await
            .unwrap(),
        before
    );
    let unauthorized = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(f.path("/memory"))
                .header(header::HOST, "127.0.0.1:8890")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    for query in [
        "?limit=51",
        "?limit=0",
        "?role=main",
        "?query=title",
        "?kinds=unknown",
    ] {
        let (status, _) = f
            .request(Method::GET, &f.path(&format!("/memory{query}")), None, None)
            .await;
        assert!(status.is_client_error(), "{query}: {status}");
    }
    let other = f
        .store
        .create_project(json!({"problem":"Other project"}), "other-project")
        .await
        .unwrap();
    let path = format!(
        "/api/v2/research/projects/{}/memory/{}/versions",
        other["id"].as_str().unwrap(),
        page["items"][0]["memory_id"].as_str().unwrap()
    );
    let (status, value) = f.request(Method::GET, &path, None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!value.to_string().contains("catalog.txt"));
}

#[tokio::test]
async fn pmem_ui_body_prepare_and_unicode_read_never_create_agent_receipts() {
    let f = Fixture::new().await;
    f.request(
        Method::POST,
        &f.path("/material-imports"),
        Some(json!({"filename":"exact.txt","content":"甲🙂乙\n","media_type":"text/plain"})),
        Some("import-exact"),
    )
    .await;
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let memory = page["items"][0]["memory_id"].as_str().unwrap();
    let revision = page["items"][0]["revision"].as_u64().unwrap();
    let read_path = f.path(&format!("/memory/{memory}/read?revision={revision}"));
    let (status, _) = f.request(Method::GET, &read_path, None, None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let input = json!({"revision":revision,"expected_catalog_revision":page["catalog_revision"]});
    let prepare = f.path(&format!("/memory/{memory}/prepare"));
    let (status, ready) = f
        .request(
            Method::POST,
            &prepare,
            Some(input.clone()),
            Some("prepare-body"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ready["reference"]["memory_id"], memory);
    assert_eq!(ready["reference"]["revision"], revision + 1);
    let before = f
        .store
        .read(f.project["id"].as_str().unwrap())
        .await
        .unwrap();
    let (_, replay) = f
        .request(Method::POST, &prepare, Some(input), Some("prepare-body"))
        .await;
    assert_eq!(replay, ready);
    assert_eq!(
        before,
        f.store
            .read(f.project["id"].as_str().unwrap())
            .await
            .unwrap()
    );
    let revision = ready["reference"]["revision"].as_u64().unwrap();
    let path = f.path(&format!(
        "/memory/{memory}/read?revision={revision}&offset=1&length=1"
    ));
    let (status, body) = f.request(Method::GET, &path, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["text"], "🙂");
    assert_eq!(body["length"], 1);
    assert_eq!(body["total_length"], 4);
    assert_eq!(body["next_offset"], 2);
    for query in ["length=12001", "offset=5", "role=main"] {
        let (status, _) = f
            .request(
                Method::GET,
                &f.path(&format!(
                    "/memory/{memory}/read?revision={revision}&{query}"
                )),
                None,
                None,
            )
            .await;
        assert!(status.is_client_error());
    }
    let after = f
        .store
        .read(f.project["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(after, before);
    assert_eq!(after["memory_read_receipts"], json!([]));
}

#[tokio::test]
async fn pmem_uses_is_scoped_readonly_and_excludes_private_execution_data() {
    let f = Fixture::new().await;
    f.request(
        Method::POST,
        &f.path("/material-imports"),
        Some(json!({"filename":"uses.txt","content":"Reference source","media_type":"text/plain"})),
        Some("import-uses"),
    )
    .await;
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let memory = page["items"][0]["memory_id"].as_str().unwrap();
    let revision = page["items"][0]["revision"].clone();
    f.store.mutate(f.project["id"].as_str().unwrap(),"fixture.uses",None,|s| {
        s["memory_reuses"]=json!([{"id":"reuse","reuse_id":"reuse","memory_id":memory,"revision":revision,"task_id":"task","host_status":"eligible","review_status":"pending","backend_prompt":"PRIVATE EXECUTION SENTINEL","conditions_mapping":[]}]);Ok(Value::Null)
    }).await.unwrap();
    let before = f
        .store
        .read(f.project["id"].as_str().unwrap())
        .await
        .unwrap();
    let (status, uses) = f
        .request(
            Method::GET,
            &f.path(&format!("/memory/{memory}/uses")),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(uses["reuses"][0]["task_id"], "task");
    assert_eq!(uses["reuses"][0]["review_status"], "pending");
    assert!(!uses.to_string().contains("PRIVATE EXECUTION SENTINEL"));
    assert_eq!(
        f.store
            .read(f.project["id"].as_str().unwrap())
            .await
            .unwrap(),
        before
    );
    let (status, _) = f
        .request(
            Method::GET,
            &f.path("/memory/foreign-memory/uses"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pmem_change_conflict_duplicate_key_project_scope_and_safe_events() {
    let f = Fixture::new().await;
    f.request(Method::POST,&f.path("/material-imports"),Some(json!({"filename":"changes.txt","content":"Original material","media_type":"text/plain"})),Some("import-changes")).await;
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let memory = page["items"][0]["memory_id"].as_str().unwrap();
    let reference = json!({"memory_id":memory,"revision":page["items"][0]["revision"]});
    let input = json!({"reference":reference,"expected_catalog_revision":page["catalog_revision"],"reason":"PRIVATE REASON SENTINEL","change":{"type":"annotate","text":"PRIVATE ANNOTATION SENTINEL"}});
    let path = f.path(&format!("/memory/{memory}/changes"));
    let (status, first) = f
        .request(Method::POST, &path, Some(input.clone()), Some("annotation"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!first.to_string().contains("PRIVATE"));
    let before = f
        .store
        .read(f.project["id"].as_str().unwrap())
        .await
        .unwrap();
    let (_, again) = f
        .request(Method::POST, &path, Some(input.clone()), Some("annotation"))
        .await;
    assert_eq!(again, first);
    assert_eq!(
        before,
        f.store
            .read(f.project["id"].as_str().unwrap())
            .await
            .unwrap()
    );
    let mut different = input.clone();
    different["reason"] = json!("Different payload");
    assert_eq!(
        f.request(Method::POST, &path, Some(different), Some("annotation"))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.request(
            Method::POST,
            &path,
            Some(input.clone()),
            Some("stale-directory")
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.request(
            Method::POST,
            &f.path("/memory/different/changes"),
            Some(input.clone()),
            Some("wrong-path")
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let other = f
        .store
        .create_project(json!({"problem":"Other"}), "other-change")
        .await
        .unwrap();
    let foreign = format!(
        "/api/v2/research/projects/{}/memory/{memory}/changes",
        other["id"].as_str().unwrap()
    );
    assert!(
        f.request(Method::POST, &foreign, Some(input.clone()), Some("foreign"))
            .await
            .0
            .is_client_error()
    );
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let withdraw = json!({"reference":reference,"expected_catalog_revision":page["catalog_revision"],"reason":"Withdraw source","change":{"type":"withdraw"}});
    assert_eq!(
        f.request(Method::POST, &path, Some(withdraw), Some("withdraw"))
            .await
            .0,
        StatusCode::OK
    );
    let (_, fresh) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    assert_eq!(fresh["items"][0]["lifecycle"], "withdrawn");
    let (_, events) = f
        .request(Method::GET, &f.path("/events?format=json"), None, None)
        .await;
    assert!(!events.to_string().contains("PRIVATE REASON SENTINEL"));
    assert!(!events.to_string().contains("PRIVATE ANNOTATION SENTINEL"));
    let unauthorized = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(header::HOST, "127.0.0.1:8890")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(input.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pmem_uses_rechecks_legacy_source_state_without_writing() {
    let f = Fixture::new().await;
    f.request(Method::POST,&f.path("/material-imports"),Some(json!({"filename":"legacy-uses.txt","content":"Legacy source","media_type":"text/plain"})),Some("legacy-uses")).await;
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let memory = page["items"][0]["memory_id"].as_str().unwrap();
    let mut legacy = f
        .store
        .read(f.project["id"].as_str().unwrap())
        .await
        .unwrap();
    legacy["artifacts"][0]["memory_validity"] = json!("withdrawn");
    legacy["memory_reuses"] = json!([{"id":"legacy-reuse","memory_id":memory,"revision":page["items"][0]["revision"],"host_status":"eligible","review_status":"accepted"}]);
    // Prepare an old persisted document, bypassing the new successful-write reconciliation hook.
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        f.temporary.path().join("state.sqlite").display()
    ))
    .await
    .unwrap();
    sqlx::query("UPDATE v2_projects SET document=? WHERE id=?")
        .bind(legacy.to_string())
        .bind(f.project["id"].as_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let (status, uses) = f
        .request(
            Method::GET,
            &f.path(&format!("/memory/{memory}/uses")),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(uses["reuses"][0]["host_status"], "stale");
    assert_eq!(uses["reuses"][0]["review_status"], "accepted");
    assert_eq!(
        f.store
            .read(f.project["id"].as_str().unwrap())
            .await
            .unwrap(),
        legacy
    );
}

#[tokio::test]
async fn pmem_user_pin_uses_runtime_task_contract_and_unpin_does_not_restore_source() {
    let f = Fixture::new().await;
    f.request(
        Method::POST,
        &f.path("/material-imports"),
        Some(
            json!({"filename":"pin.txt","content":"Unverified material","media_type":"text/plain"}),
        ),
        Some("pin-import"),
    )
    .await;
    f.store.mutate(f.project["id"].as_str().unwrap(),"fixture.actual_contract",None,|s| {
        s["tasks"]=json!([{"id":"task","state":"running"}]);
        s["task_contracts"]=json!([{"id":"contract","owner_kind":"task","owner_id":"task","revision":1,"content_hash":"runtime-contract"}]);Ok(Value::Null)
    }).await.unwrap();
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let memory = page["items"][0]["memory_id"].as_str().unwrap();
    let path = f.path(&format!("/memory/{memory}/changes"));
    let pin = json!({"reference":{"memory_id":memory,"revision":page["items"][0]["revision"]},"expected_catalog_revision":page["catalog_revision"],"reason":"Use in task","change":{"type":"pin","task_id":"task"}});
    assert_eq!(
        f.request(Method::POST, &path, Some(pin), Some("pin"))
            .await
            .0,
        StatusCode::OK
    );
    let (_, uses) = f
        .request(
            Method::GET,
            &f.path(&format!("/memory/{memory}/uses")),
            None,
            None,
        )
        .await;
    assert_eq!(uses["pins"][0]["status"], "active");
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    assert_eq!(page["items"][0]["assurance"], "unreviewed");
    let withdraw = json!({"reference":{"memory_id":memory,"revision":page["items"][0]["revision"]},"expected_catalog_revision":page["catalog_revision"],"reason":"Withdraw material","change":{"type":"withdraw"}});
    assert_eq!(
        f.request(Method::POST, &path, Some(withdraw), Some("withdraw-pinned"))
            .await
            .0,
        StatusCode::OK
    );
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let unpin = json!({"reference":{"memory_id":memory,"revision":page["items"][0]["revision"]},"expected_catalog_revision":page["catalog_revision"],"reason":"Remove binding","change":{"type":"unpin","task_id":"task"}});
    assert_eq!(
        f.request(Method::POST, &path, Some(unpin), Some("unpin"))
            .await
            .0,
        StatusCode::OK
    );
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    assert_eq!(page["items"][0]["lifecycle"], "withdrawn");
    assert_eq!(page["items"][0]["assurance"], "unreviewed");
    let mut bad = json!({"reference":{"memory_id":memory,"revision":page["items"][0]["revision"]},"expected_catalog_revision":page["catalog_revision"],"reason":"Do not grant privilege","change":{"type":"pin","task_id":"missing"}});
    assert!(
        f.request(Method::POST, &path, Some(bad.clone()), Some("bad-pin"))
            .await
            .0
            .is_client_error()
    );
    bad["role"] = json!("main");
    assert_eq!(
        f.request(Method::POST, &path, Some(bad), Some("spoof-role"))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn pmem_paired_evidence_cost() {
    for size in [256, 4096, 65536] {
        let report = paired_evidence_cost(size).await;
        assert_eq!(report["raw_bytes"], size);
        assert_eq!(report["verified_reads"], 3);
        if size == 65536 {
            assert!(report["indexed_bytes"].as_u64().unwrap() < 4096);
        }
        println!("MEMORY_PAIR {report}");
    }
}

// Development probe, independent of the sealed model evaluation. Both readers
// know the same material and offset. Count compact response bodies, not tokens.
async fn paired_evidence_cost(size: usize) -> Value {
    let f = Fixture::new().await;
    let gold = "RUN 37: seed=17; n=9; counterexample=2^9-1=511=7*73; primality rejected.";
    let prefix = "RUN 36: no result recorded. ".repeat(size / 28 + 1);
    let content = format!("{}{}", &prefix[..size - gold.len()], gold);
    let (status, import) = f
        .request(
            Method::POST,
            &f.path("/material-imports"),
            Some(json!({"filename":"runs.txt","content":content,"media_type":"text/plain"})),
            Some("pair-import"),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let artifact = import["artifact"]["id"].as_str().unwrap();
    let (status, original) = f
        .request(
            Method::GET,
            &f.path(&format!("/artifacts/{artifact}/content")),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let raw = original["raw"].as_str().unwrap();
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let entry = &page["items"][0];
    let id = entry["memory_id"].as_str().unwrap();
    let (status,ready)=f.request(Method::POST,&f.path(&format!("/memory/{id}/prepare")),Some(json!({"revision":entry["revision"],"expected_catalog_revision":page["catalog_revision"]})),Some("pair-ready")).await;
    assert_eq!(status, StatusCode::OK);
    let rev = &ready["reference"]["revision"];
    let mut verified = usize::from(raw.ends_with(gold));
    let mut metrics =
        json!({"raw_bytes":raw.len(),"setup_bytes":page.to_string().len()+ready.to_string().len()});
    for (label, mut offset, length) in [("indexed", size - 256, 256), ("scan", 0, 4096)] {
        let mut bytes = 0;
        let mut calls = 0;
        let mut text = String::new();
        loop {
            let (status, part) = f
                .request(
                    Method::GET,
                    &f.path(&format!(
                        "/memory/{id}/read?revision={rev}&offset={offset}&length={length}"
                    )),
                    None,
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(part["reference"], ready["reference"]);
            assert!(part["source_refs"].to_string().contains(artifact));
            bytes += part.to_string().len();
            calls += 1;
            text.push_str(part["text"].as_str().unwrap());
            let Some(next) = part["next_offset"].as_u64() else {
                break;
            };
            assert!(next > offset as u64);
            offset = usize::try_from(next).unwrap();
        }
        verified += usize::from(text.ends_with(gold));
        metrics[format!("{label}_bytes")] = json!(bytes);
        metrics[format!("{label}_calls")] = json!(calls);
        metrics[format!("{label}_chars")] = json!(text.chars().count());
    }
    metrics["verified_reads"] = json!(verified);
    metrics
}

#[tokio::test]
async fn pmem_paired_withdrawal_and_reasoning_resume() {
    let f = Fixture::new().await;
    let project = f.project["id"].as_str().unwrap();
    let original = "Lemma L7: divide by x only for x != 0.";
    let (_, import) = f
        .request(
            Method::POST,
            &f.path("/material-imports"),
            Some(json!({"filename":"lemma.txt","content":original,"media_type":"text/plain"})),
            Some("source"),
        )
        .await;
    let artifact = import["artifact"]["id"].as_str().unwrap();
    let (_, page) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    let entry = &page["items"][0];
    assert_eq!(entry["lifecycle"], "active");
    let id = entry["memory_id"].as_str().unwrap();
    let first = f
        .store
        .append_event(project, "reasoning.delta", json!({"item_id":"i"}))
        .await
        .unwrap();
    let after = first["seq"].as_u64().unwrap();
    let withdraw = json!({"reference":{"memory_id":id,"revision":entry["revision"]},"expected_catalog_revision":page["catalog_revision"],"reason":"source withdrawn","change":{"type":"withdraw"}});
    assert_eq!(
        f.request(
            Method::POST,
            &f.path(&format!("/memory/{id}/changes")),
            Some(withdraw),
            Some("withdraw-lemma")
        )
        .await
        .0,
        StatusCode::OK
    );
    let last = f
        .store
        .append_event(project, "reasoning.completed", json!({"item_id":"i"}))
        .await
        .unwrap();
    let (_, snapshot) = f
        .request(Method::GET, &f.path("/snapshot"), None, None)
        .await;
    assert_eq!(snapshot["event_cursor"], last["seq"]);
    let (_, json_page) = f
        .request(
            Method::GET,
            &f.path(&format!("/events?format=json&after={after}")),
            None,
            None,
        )
        .await;
    assert_eq!(json_page["event_cursor"], last["seq"]);
    let (_, sse) = f
        .request(
            Method::GET,
            &f.path(&format!("/events?once=true&after={after}")),
            None,
            None,
        )
        .await;
    let ids: Vec<_> = sse["raw"]
        .as_str()
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("id: "))
        .map(|id| id.parse::<u64>().unwrap())
        .collect();
    assert_eq!(
        ids,
        (after + 1..=last["seq"].as_u64().unwrap()).collect::<Vec<_>>()
    );
    let reopened = V2Store::connect(
        &f.temporary.path().join("state.sqlite"),
        &f.temporary.path().join("data"),
    )
    .await
    .unwrap();
    let state = reopened.read(project).await.unwrap();
    assert_eq!(state["event_cursor"], last["seq"]);
    assert_eq!(
        state["memory_read_receipts"].as_array().map_or(0, Vec::len),
        0
    );
    let (_, raw) = f
        .request(
            Method::GET,
            &f.path(&format!("/artifacts/{artifact}/content")),
            None,
            None,
        )
        .await;
    assert_eq!(raw["raw"], original);
    let (_, current) = f.request(Method::GET, &f.path("/memory"), None, None).await;
    assert_eq!(current["items"][0]["memory_id"], id);
    assert_eq!(current["items"][0]["lifecycle"], "withdrawn");
    let (_, history) = f
        .request(
            Method::GET,
            &f.path(&format!("/memory/{id}/versions")),
            None,
            None,
        )
        .await;
    assert!(
        history["versions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["revision"] == entry["revision"])
    );
}
