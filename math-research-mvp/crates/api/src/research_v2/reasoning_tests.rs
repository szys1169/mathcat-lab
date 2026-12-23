use super::*;

#[tokio::test]
async fn reasoning_index_is_authenticated_scoped_and_paginated() {
    let f = Fixture::new().await;
    let project = f.project["id"].as_str().unwrap();
    f.store
        .mutate(project, "fixture.traces", None, |snapshot| {
            let rows: Vec<_> = (0..202).map(|i| json!({
            "invocation_id":format!("call-{i}"),"run_id":"run-a","session_id":"session-a",
            "role":"main","artifact_id":format!("artifact-{i}"),"sha256":"digest",
            "segments":1,"tool_entries":0,"truncated":false,"created_at":"2026-01-01T00:00:00Z",
            "host_memory_input":"private"
        })).collect();
            snapshot["reasoning_traces"] = json!(rows);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let unauthorized = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(f.path("/reasoning"))
                .header(header::HOST, "127.0.0.1:8890")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let (status, first) = f
        .request(
            Method::GET,
            &f.path("/reasoning?run_id=run-a&limit=999"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["items"].as_array().unwrap().len(), 200);
    assert_eq!(first["next_cursor"], "v2:200");
    assert!(first["items"][0].get("host_memory_input").is_none());
    let (status, next) = f
        .request(
            Method::GET,
            &f.path("/reasoning?session_id=session-a&cursor=v2:200"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(next["items"].as_array().unwrap().len(), 2);
    let (status, _) = f
        .request(Method::GET, &f.path("/reasoning?private=true"), None, None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let other = f
        .store
        .create_project(json!({"problem":"Other"}), "other")
        .await
        .unwrap();
    let (status, empty) = f
        .request(
            Method::GET,
            &format!(
                "/api/v2/research/projects/{}/reasoning",
                other["id"].as_str().unwrap()
            ),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["items"], json!([]));
}

#[tokio::test]
async fn reasoning_detail_reads_verified_artifact_and_legacy_events_in_scope() {
    let f = Fixture::new().await;
    let project = f.project["id"].as_str().unwrap();
    let body = json!({
        "invocation_id":"call","run_id":"run","session_id":"session","role":"main",
        "source":"provider_public_summary","segments":[{"item_id":"segment","text":"Public summary."}],
        "native_session_id":"private native session","host_memory_input":"private memory body"
    });
    let artifact = f
        .store
        .put_artifact(
            project,
            "output-reasoning-call.json",
            body.to_string().as_bytes(),
            "application/json",
        )
        .await
        .unwrap();
    f.store
        .mutate(project, "fixture.trace", None, |snapshot| {
            snapshot["reasoning_traces"] = json!([{
                "invocation_id":"call","artifact_id":artifact["id"],"sha256":artifact["sha256"],
                "run_id":"run","session_id":"session","role":"main"
            }]);
            snapshot["usage"] =
                json!([{"id":"legacy","run_id":"run","session_id":"session","state":"succeeded"}]);
            let payload = json!({"run_id":"run","session_id":"session"});
            let payload_sha256 = format!("{:x}", Sha256::digest(payload.to_string().as_bytes()));
            snapshot["invocation_records"] = json!([{"id":"call","status":"stale","payload":payload,"payload_sha256":payload_sha256}]);
            snapshot["memory_read_receipts"] = json!([{
                "id":"historic-read","receipt_id":"historic-read","prepared_invocation_id":"call",
                "delivery_state":"supplied","reference":{"memory_id":"original","revision":2}
            }]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    for (invocation, source) in [
        ("other", "provider_public_summary"),
        ("call", "unrelated"),
        ("call", "provider_public_summary"),
        ("legacy", "provider_public_summary"),
    ] {
        f.store.append_event(project, "activity.delta", json!({
            "invocation_id":invocation, "source":source,"message_id":"old-id","text":"Earlier summary.",
            "host_memory_input":"private memory body"
        })).await.unwrap();
    }
    let (status, value) = f
        .request(
            Method::GET,
            &f.path("/reasoning/call?include_events=true&include_memory_context=true"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["artifact"]["segments"][0]["text"], "Public summary.");
    assert_eq!(value["stale"], true);
    assert_eq!(value["index"]["stale"], true);
    assert_eq!(
        value["memory_context"]["receipts"][0]["historical_only"],
        true
    );
    let (status, index) = f
        .request(Method::GET, &f.path("/reasoning?run_id=run"), None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(index["items"][0]["stale"], true);
    assert_eq!(value["events"].as_array().unwrap().len(), 1);
    assert_eq!(value["events"][0]["payload"]["item_id"], "old-id");
    assert!(!value.to_string().contains("private"));
    let (status, missing) = f
        .request(
            Method::GET,
            &f.path("/reasoning/legacy?include_events=true"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"]["code"], "REASONING_UNAVAILABLE");
    assert!(missing["error"]["details"].get("events").is_none());
    assert!(!missing.to_string().contains("Earlier summary."));
    assert_eq!(missing["error"]["details"]["state"], "succeeded");
    let (status, foreign) = f
        .request(
            Method::GET,
            &f.path("/reasoning/other?include_events=true"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(foreign["error"]["details"]["events"].is_null());
    assert!(foreign["error"]["details"]["invocation_id"].is_null());
}

#[tokio::test]
async fn reasoning_unavailable_details_keep_restricted_status_without_events() {
    // Break caught: the 404 fallback copies event payloads into error.details.
    let f = Fixture::new().await;
    let project = f.project["id"].as_str().unwrap();
    f.store
        .mutate(project, "fixture.usage", None, |snapshot| {
            snapshot["usage"] =
                json!([{"id":"legacy","run_id":"run","session_id":"session","state":"succeeded"}]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    f.store
        .append_event(project, "activity.delta", json!({
            "invocation_id":"legacy","source":"unrelated","message_id":"old-id","text":"Earlier summary."
        }))
        .await
        .unwrap();
    let (status, value) = f
        .request(
            Method::GET,
            &f.path("/reasoning/legacy?include_events=true"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(value["error"]["code"], "REASONING_UNAVAILABLE");
    assert!(value["error"]["details"].get("events").is_none());
    assert!(!value.to_string().contains("Earlier summary."));
    assert_eq!(value["error"]["details"]["state"], "succeeded");
    assert_eq!(value["error"]["details"]["invocation_id"], "legacy");
}

#[tokio::test]
async fn reasoning_memory_context_joins_only_exact_cross_turn_receipts_and_reuses() {
    let f = Fixture::new().await;
    let project = f.project["id"].as_str().unwrap();
    let source = json!({"memory_id":"source","revision":2});
    f.store.mutate(project, "fixture.memory_attribution", None, |p| {
        p["usage"] = json!([
            {"id":"request-call","session_id":"s","state":"succeeded"},
            {"id":"supply-call","session_id":"s","state":"succeeded","host_memory_input":{"private":"frozen body sentinel"}},
            {"id":"reuse-call","session_id":"s","state":"succeeded"}
        ]);
        p["action_receipts"] = json!([
            {"id":"ask-action","invocation_id":"request-call","status":"applied",
             "action":{"type":"request_memory"},"result":{"request_id":"ask"}},
            {"id":"reuse-action","invocation_id":"reuse-call","status":"applied",
             "action":{"type":"submit_memory_reuse"},"result":{"reuse":{"reuse_id":"use"}}}
        ]);
        p["memory_requests"] = json!([{"id":"ask","state":"supplied","prepared_invocation_id":"supply-call",
            "request":{"type":"read","input":{"reference":source}}}]);
        p["memory_read_receipts"] = json!([
            {"id":"receipt","receipt_id":"receipt","request_id":"ask","reference":source,"prepared_invocation_id":"supply-call","delivery_state":"supplied"},
            {"id":"different","receipt_id":"different","reference":{"memory_id":"source","revision":1},
             "prepared_invocation_id":"other-call","delivery_state":"supplied"}
        ]);
        p["memory_reuses"] = json!([
            {"id":"use","reuse_id":"use","memory_id":"source","revision":2,"reference":source,
             "read_receipt_ids":["receipt"],"host_status":"eligible","review_status":"pending"},
            {"id":"other-use","reuse_id":"other-use","memory_id":"source","revision":1,
             "reference":{"memory_id":"source","revision":1},"read_receipt_ids":["different"]}
        ]);
        let mut ids = vec![json!("receipt")];
        ids.extend((1..105).map(|n|json!(format!("extra-{n}"))));
        p["memory_reuses"][0]["read_receipt_ids"]=json!(ids);
        Ok(Value::Null)
    }).await.unwrap();
    for call in ["request-call", "supply-call", "reuse-call"] {
        let (status, response) = f
            .request(
                Method::GET,
                &f.path(&format!("/reasoning/{call}?include_memory_context=true")),
                None,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let context = &response["error"]["details"]["memory_context"];
        assert_eq!(
            context["requests"][0]["request_invocation_id"],
            "request-call"
        );
        assert_eq!(
            context["receipts"][0]["supply_invocation_id"],
            "supply-call"
        );
        assert_eq!(context["reuses"][0]["reuse_invocation_id"], "reuse-call");
        assert_eq!(context["reuses"][0]["reference"], source);
        assert_eq!(context["reuses"].as_array().unwrap().len(), 1);
        assert_eq!(context["truncated"], true);
        assert_eq!(
            context["reuses"][0]["read_receipt_ids"]
                .as_array()
                .unwrap()
                .len(),
            100
        );
        assert_eq!(context["facts"], json!([]));
        assert!(!context.to_string().contains("frozen body sentinel"));
    }
}
