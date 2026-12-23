use super::*;
use crate::research_v2::{
    V2Config, V2Store, array, entity, entity_mut, harness_tests::contract_fixture, json, lab,
};
use research_worker_runtime::research_v2::{TurnError, TurnOutput, TurnRequest, V2Backend};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct NoModel(AtomicUsize);
#[async_trait::async_trait]
impl V2Backend for NoModel {
    async fn preflight(&self) -> Result<Value, TurnError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(TurnError::new("UNEXPECTED_MODEL", "no model"))
    }
    async fn run_turn(
        &self,
        _r: TurnRequest,
        _e: tokio::sync::mpsc::Sender<Value>,
        _c: tokio_util::sync::CancellationToken,
    ) -> Result<TurnOutput, TurnError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(TurnError::new("UNEXPECTED_MODEL", "no model"))
    }
}
async fn fixture() -> (tempfile::TempDir, V2Service, String, Value, Arc<NoModel>) {
    fixture_control(json!({"actions":[{"type":"send_feedback","summary":"progress","evidence_refs":[]}],"partner_continuation":{"decision":"wait","reason":"await instruction"}}),"partner").await
}
async fn fixture_control(
    control: Value,
    sid: &str,
) -> (tempfile::TempDir, V2Service, String, Value, Arc<NoModel>) {
    let control = freeze_control(&control);
    let dir = tempfile::tempdir().unwrap();
    let store = V2Store::connect(&dir.path().join("s.sqlite"), &dir.path().join("data"))
        .await
        .unwrap();
    let p = store
        .create_project(json!({"problem":"fixture"}), "p")
        .await
        .unwrap();
    let pid = p["id"].as_str().unwrap().to_owned();
    let capture = store
        .mutate(&pid, "fixture", None, |s| {
            let f = contract_fixture();
            for k in ["runs", "sessions", "tasks"] {
                s[k] = f[k].clone();
            }
            for session in s["sessions"].as_array_mut().unwrap() {
                session["problem_version"] = json!(1);
            }
            let capture = lab::prepare_turn_at(s, "r", sid, "2026-12-03T00:00:00Z")?;
            let session = entity_mut(s, "sessions", sid)?;
            session["current_invocation_id"] = json!("call");
            session["invocation_in_flight"] = json!(true);
            Ok(capture)
        })
        .await
        .unwrap();
    let output = store
        .put_artifact(&pid, "out.md", b"research result", "text/markdown")
        .await
        .unwrap();
    let control_artifact = store
        .put_artifact(
            &pid,
            "control.json",
            control.to_string().as_bytes(),
            "application/json",
        )
        .await
        .unwrap();
    let mut artifact = output.clone();
    artifact["execution_capture"] = capture.clone();
    artifact["invocation_id"] = json!("call");
    artifact["control_artifact_id"] = control_artifact["id"].clone();
    artifact["control_sha256"] = control_artifact["sha256"].clone();
    let state = store.read(&pid).await.unwrap();
    let mut payload = json!({"run_id":"r","session_id":sid,"epoch":1,"output":artifact,"control":control,"model":null,"backend_receipt":{"text":"research result","native_session_id":"native","input_tokens":10,"output_tokens":2},"prepared":{"session":entity(&state,"sessions",sid),"run":state["runs"][0],"lab":capture,"statement_supply":[],"statement_unavailable":[],"memories":[]}});
    store
        .mutate(&pid, "fixture.saved", None, |s| {
            s["usage"] = json!([{"id":"call","session_id":sid,"run_id":"r","state":"running"}]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let backend = Arc::new(NoModel(AtomicUsize::new(0)));
    let service = V2Service::with_backend(store, V2Config::default(), backend.clone());
    tokio::fs::write(dir.path().join("proof.md"), "original frozen proof")
        .await
        .unwrap();
    let workspace = tokio::fs::canonicalize(dir.path()).await.unwrap();
    invocation_materials::prepare(&service, &pid, &mut payload, &workspace)
        .await
        .unwrap();
    let e = save(&service, &pid, "call", payload).await.unwrap();
    (dir, service, pid, e, backend)
}

#[tokio::test]
async fn harness_recover_after_output_saved() {
    let (_dir, service, pid, _e, backend) = fixture().await;
    service
        .store
        .mutate(&pid, "limit.fixture", None, |s| {
            s["runs"][0]["limits"]["max_invocations"] = json!(1);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    service.recover().await.unwrap();
    service.shutdown().await.unwrap();
    let s = service.store.read(&pid).await.unwrap();
    assert_eq!(s["invocation_records"][0]["status"], "committed");
    assert_eq!(s["action_receipts"][0]["status"], "applied");
    assert_eq!(s["usage"][0]["state"], "succeeded");
    assert_eq!(backend.0.load(Ordering::SeqCst), 0);
    let events = service.store.events(&pid, 0).await.unwrap();
    let saved = events
        .iter()
        .find(|e| e["type"] == "invocation.output_saved")
        .unwrap();
    assert_eq!(
        saved["payload"],
        json!({"invocation_id":"call","status":"output_saved"})
    );
}

#[tokio::test]
async fn harness_replay_candidate_and_partner_is_atomic() {
    let control = json!({"actions":[{"type":"request_partner","focus":"independent lemma"},{"type":"submit_candidate","claim":"fixture claim","proof":"full frozen proof","declared_premises":[]}]});
    let (_dir, service, pid, e, backend) = fixture_control(control, "main").await;
    let before = service.store.read(&pid).await.unwrap();
    let events = service.store.events(&pid, 0).await.unwrap();
    let failure = service
        .store
        .mutate(&pid, "invocation.committed", None, |s| {
            apply_saved_output(s, &e)?;
            Err::<Value, _>(err("CRASH_BEFORE_COMMIT", "simulated database rollback"))
        })
        .await
        .unwrap_err();
    assert_eq!(failure.code, "CRASH_BEFORE_COMMIT");
    assert_eq!(service.store.read(&pid).await.unwrap(), before);
    assert_eq!(service.store.events(&pid, 0).await.unwrap(), events);
    recover_saved_outputs(&service, &pid).await.unwrap();
    let committed = service.store.read(&pid).await.unwrap();
    assert!(
        committed["invocation_records"][0]["result"]["error"].is_null(),
        "{}",
        committed["invocation_records"]
    );
    assert_eq!(array(&committed, "candidates").len(), 1);
    assert_eq!(
        array(&committed, "sessions")
            .iter()
            .filter(|s| s["role"] == "partner")
            .count(),
        2
    );
    let committed_events = service.store.events(&pid, 0).await.unwrap();
    commit(&service, &pid, &e).await.unwrap();
    assert_eq!(service.store.read(&pid).await.unwrap(), committed);
    assert_eq!(
        service.store.events(&pid, 0).await.unwrap(),
        committed_events
    );
    assert_eq!(backend.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn harness_commit_keeps_independent_valid_actions() {
    let control = json!({"actions":[{"type":"record_finding","statement":"must roll back","goal_refs":[{"ref":{"kind":"node","id":"missing","revision":1},"relation":"covers"}]},{"type":"send_feedback","summary":"valid independent feedback","evidence_refs":[]},{"type":"record_relation","from":{"kind":"node","id":"batch-temp","revision":1},"to":{"kind":"node","id":"batch-temp","revision":1}}],"partner_continuation":{"decision":"wait","reason":"done"}});
    let (_dir, service, pid, e, _) = fixture_control(control, "partner").await;
    let result = commit(&service, &pid, &e).await.unwrap();
    assert_eq!(result["error"]["code"], "ACTION_REJECTED");
    let s = service.store.read(&pid).await.unwrap();
    assert_eq!(s["action_receipts"][0]["status"], "rejected");
    assert_eq!(s["action_receipts"][1]["status"], "applied");
    assert_eq!(s["action_receipts"][2]["status"], "rejected");
    assert!(
        !array(&s, "nodes")
            .iter()
            .any(|n| n["exact_statement"] == "must roll back")
    );
    assert_ne!(array(&s, "messages").len(), 0);
}

#[tokio::test]
async fn harness_saved_output_and_commit_history_are_immutable() {
    let (_dir, service, pid, e, _) = fixture().await;
    for operation in ["rewrite", "delete"] {
        let before = service.store.read(&pid).await.unwrap();
        assert!(
            service
                .store
                .mutate(&pid, "tamper", None, |s| {
                    if operation == "rewrite" {
                        s["invocation_records"][0]["payload"]["epoch"] = json!(99);
                    } else {
                        s["invocation_records"] = json!([]);
                    }
                    Ok(Value::Null)
                })
                .await
                .is_err()
        );
        assert_eq!(service.store.read(&pid).await.unwrap(), before);
    }
    commit(&service, &pid, &e).await.unwrap();
    assert!(
        service
            .store
            .mutate(&pid, "reopen", None, |s| {
                s["invocation_records"][0]["status"] = json!("output_saved");
                Ok(Value::Null)
            })
            .await
            .is_err()
    );
}
#[tokio::test]
async fn harness_replay_after_commit() {
    let (_dir, service, pid, e, _backend) = fixture().await;
    service
        .store
        .mutate(&pid, "invocation.committed", None, |s| {
            apply_saved_output(s, &e)
        })
        .await
        .unwrap();
    let before = service.store.read(&pid).await.unwrap();
    assert_ne!(array(&before, "memories").len(), 0);
    let events = service.store.events(&pid, 0).await.unwrap();
    service
        .store
        .mutate(&pid, "invocation.committed", None, |s| {
            apply_saved_output(s, &e)
        })
        .await
        .unwrap();
    assert_eq!(service.store.read(&pid).await.unwrap(), before);
    assert_eq!(service.store.events(&pid, 0).await.unwrap(), events);
}

#[tokio::test]
async fn harness_recover_reopens_store_without_reading_changed_draft() {
    let (dir,service,pid,e,backend)=fixture_control(json!({"actions":[{"type":"submit_candidate","claim":"fixture","proof_path":"proof.md","declared_premises":[]}],"partner_continuation":{"decision":"wait","reason":"review"}}),"partner").await;
    tokio::fs::write(dir.path().join("proof.md"), "changed after output_saved")
        .await
        .unwrap();
    let store = V2Store::connect(&dir.path().join("s.sqlite"), &dir.path().join("data"))
        .await
        .unwrap();
    let restarted = V2Service::with_backend(store, V2Config::default(), backend.clone());
    drop(service);
    recover_saved_outputs(&restarted, &pid).await.unwrap();
    let s = restarted.store.read(&pid).await.unwrap();
    assert!(
        s["invocation_records"][0]["result"]["error"].is_null(),
        "{}",
        s["invocation_records"]
    );
    let proof = s["candidates"][0]["proof_artifact_id"].as_str().unwrap();
    let (_, bytes) = restarted.store.read_artifact(&pid, proof).await.unwrap();
    assert_eq!(bytes, b"original frozen proof");
    assert_eq!(proof, e["payload"]["materials"][0]["proof_artifact"]["id"]);
    assert_eq!(backend.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn harness_recover_rejects_corrupt_frozen_artifact() {
    let (_dir, service, pid, e, _) = fixture().await;
    let before = service.store.read(&pid).await.unwrap();
    tokio::fs::write(e["payload"]["output"]["path"].as_str().unwrap(), b"corrupt")
        .await
        .unwrap();
    recover_saved_outputs(&service, &pid).await.unwrap();
    let after = service.store.read(&pid).await.unwrap();
    assert_eq!(after["invocation_records"][0]["status"], "output_saved");
    assert_eq!(
        after["invocation_records"][0]["recovery_error"]["code"],
        "ARTIFACT_CORRUPTED"
    );
    assert_eq!(after["runs"][0]["state"], "pausing");
    assert_eq!(after["candidates"], before["candidates"]);
}

#[tokio::test]
async fn harness_commit_mixed_organization_keeps_approval_receipts() {
    let (_dir,service,pid,e,_)=fixture_control(json!({"actions":[{"type":"request_partner","focus":"independent lemma"},{"type":"unknown_action"}]}),"main").await;
    service
        .store
        .mutate(&pid, "collaborative", None, |s| {
            s["runs"][0]["mode"] = json!("collaborative");
            Ok(Value::Null)
        })
        .await
        .unwrap();
    commit(&service, &pid, &e).await.unwrap();
    let s = service.store.read(&pid).await.unwrap();
    assert_eq!(array(&s, "action_receipts").len(), 2);
    assert!(
        array(&s, "action_receipts")
            .iter()
            .any(|r| r["status"] == "pending_approval"),
        "{}",
        s["action_receipts"]
    );
    assert_eq!(array(&s, "planning_proposals").len(), 1);
}

#[tokio::test]
async fn harness_commit_malformed_action_does_not_lose_valid_sibling() {
    let (_dir,service,pid,e,_)=fixture_control(json!({"actions":[{"summary":"missing type"},{"type":"send_feedback","summary":"valid","evidence_refs":[]}]}),"partner").await;
    commit(&service, &pid, &e).await.unwrap();
    let s = service.store.read(&pid).await.unwrap();
    assert_eq!(s["action_receipts"][0]["status"], "rejected");
    assert_eq!(s["action_receipts"][1]["status"], "applied");
    assert_eq!(s["usage"][0]["state"], "succeeded");
}

#[tokio::test]
async fn harness_commit_cannot_use_revision_created_in_same_batch() {
    let control = json!({"actions":[{"type":"record_finding","node_id":"known","expected_revision":1,"statement":"updated premise"},{"type":"record_finding","statement":"temporary dependent","proposed_dependency_refs":[{"kind":"node","id":"known","revision":2}]}]});
    let (_dir, service, pid, e, _) = fixture_control(control, "partner").await;
    service.store.mutate(&pid,"seed.node",None,|s|{push(s,"nodes",json!({"id":"known","author":"partner","revision":1,"problem_version":1,"assurance":"unreviewed","validity":"current","exact_statement":"original premise"}));Ok(Value::Null)}).await.unwrap();
    commit(&service, &pid, &e).await.unwrap();
    let s = service.store.read(&pid).await.unwrap();
    assert_eq!(s["action_receipts"][0]["status"], "applied");
    assert_eq!(s["action_receipts"][1]["status"], "rejected");
    assert_eq!(entity(&s, "nodes", "known").unwrap()["revision"], 2);
    assert!(
        !array(&s, "nodes")
            .iter()
            .any(|n| n["exact_statement"] == "temporary dependent")
    );
}

#[tokio::test]
async fn harness_stale_saved_output_settles_project_pause() {
    let (_dir, service, pid, e, _) = fixture().await;
    service
        .store
        .mutate(&pid, "pause", None, |s| {
            s["project_control"] = json!({"state":"pausing"});
            entity_mut(s, "sessions", "partner")?["state"] = json!("active");
            entity_mut(s, "sessions", "partner")?["inflight_message_ids"] = json!(["m"]);
            entity_mut(s, "tasks", "old")?["state"] = json!("running");
            push(s, "messages", json!({"id":"m","state":"delivered"}));
            Ok(Value::Null)
        })
        .await
        .unwrap();
    commit(&service, &pid, &e).await.unwrap();
    let s = service.store.read(&pid).await.unwrap();
    assert_eq!(s["invocation_records"][0]["status"], "stale");
    assert_eq!(
        entity(&s, "sessions", "partner").unwrap()["suspended_by_project"],
        true
    );
    assert_eq!(entity(&s, "tasks", "old").unwrap()["state"], "queued");
    assert_eq!(entity(&s, "messages", "m").unwrap()["state"], "queued");
}

#[tokio::test]
async fn harness_replay_does_not_cancel_new_partner_call() {
    let (_dir, service, pid, e, _) = fixture_control(
        json!({"actions":[{"type":"stop_partner","partner_session_id":"partner"}]}),
        "main",
    )
    .await;
    let old = tokio_util::sync::CancellationToken::new();
    service
        .turns
        .lock()
        .await
        .insert("partner".to_owned(), old.clone());
    commit(&service, &pid, &e).await.unwrap();
    assert!(old.is_cancelled());
    let new = tokio_util::sync::CancellationToken::new();
    service
        .turns
        .lock()
        .await
        .insert("partner".to_owned(), new.clone());
    commit(&service, &pid, &e).await.unwrap();
    assert!(!new.is_cancelled());
}

#[tokio::test]
async fn harness_fact_gate_io_failure_remains_retryable() {
    let (_dir,service,pid,e,_)=fixture_control(json!({"actions":[{"type":"submit_candidate","claim":"fixture","proof":"proof body","declared_premises":[]}]}),"main").await;
    commit(&service, &pid, &e).await.unwrap();
    let s = service.store.read(&pid).await.unwrap();
    let reviewer = array(&s, "sessions")
        .iter()
        .find(|v| v["role"] == "reviewer")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let proof = &e["payload"]["materials"][0]["proof_artifact"];
    tokio::fs::remove_file(proof["path"].as_str().unwrap())
        .await
        .unwrap();
    let output = service
        .store
        .put_artifact(&pid, "review.md", b"independent review", "text/markdown")
        .await
        .unwrap();
    let control = json!({"review":{"verdict":"accepted","goal_coverage":false,"issues":[],"report_validated":true,"engine":"rethlas-adapted/2.2.0"}});
    let failure = service
        .finish_review(&pid, "r", &reviewer, &control, &output)
        .await
        .unwrap_err();
    assert_eq!(failure.code, "FILE_ERROR");
    assert_eq!(
        (array(&service.store.read(&pid).await.unwrap(), "facts")).len(),
        0
    );
}
#[tokio::test]
async fn harness_output_persisted_but_stale() {
    let (_dir, service, pid, e, _backend) = fixture().await;
    service
        .store
        .mutate(&pid, "fixture.cancelled", None, |s| {
            entity_mut(s, "tasks", "old")?["state"] = json!("cancelled");
            Ok(Value::Null)
        })
        .await
        .unwrap();
    service
        .store
        .mutate(&pid, "invocation.committed", None, |s| {
            apply_saved_output(s, &e)
        })
        .await
        .unwrap();
    let s = service.store.read(&pid).await.unwrap();
    assert_eq!(s["invocation_records"][0]["status"], "stale");
    assert_eq!(s["action_receipts"][0]["status"], "rejected");
    assert_eq!((array(&s, "messages")).len(), 0);
    assert!(
        entity(
            &s,
            "artifacts",
            e["payload"]["output"]["id"].as_str().unwrap()
        )
        .is_some()
    );
}
#[tokio::test]
async fn harness_unknown_dispatch_never_auto_retries() {
    let (_dir, service, _pid, _e, backend) = fixture().await;
    let project = service
        .store
        .create_project(json!({"problem":"unknown"}), "unknown")
        .await
        .unwrap();
    let pid = project["id"].as_str().unwrap().to_owned();
    service
        .store
        .mutate(&pid, "fixture.unknown", None, |s| {
            s["usage"] = json!([{"id":"unknown","state":"unknown"}]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let before = service.store.read(&pid).await.unwrap();
    recover_saved_outputs(&service, &pid).await.unwrap();
    assert_eq!(service.store.read(&pid).await.unwrap(), before);
    assert_eq!(backend.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn harness_fault_matrix_before_output_does_not_reconstruct_model_calls() {
    for (phase, metering, dispatched) in [
        ("legacy_reserved", "reserved", false),
        ("prepared", "running", false),
        ("dispatching", "running", true),
    ] {
        let (_dir, service, original, _e, backend) = fixture().await;
        service
            .store
            .mutate(&original, "fixture.limit", None, |s| {
                s["runs"][0]["limits"]["max_invocations"] = json!(1);
                Ok(Value::Null)
            })
            .await
            .unwrap();
        let project = service
            .store
            .create_project(json!({"problem":"crash before output"}), phase)
            .await
            .unwrap();
        let pid = project["id"].as_str().unwrap();
        service.store.mutate(pid,"fixture.crash",None,|s|{let f=contract_fixture();for k in ["runs","sessions","tasks"]{s[k]=f[k].clone();}s["usage"]=json!([{"id":phase,"run_id":"r","session_id":"partner","state":metering,"dispatch_started":dispatched}]);Ok(Value::Null)}).await.unwrap();
        if phase != "legacy_reserved" {
            service
                .store
                .mutate(pid, "fixture.production_prepared", None, |s| {
                    lab::prepare_turn_at(s, "r", "partner", &now())?;
                    let session = entity_mut(s, "sessions", "partner")?;
                    session["state"] = json!("active");
                    session["invocation_in_flight"] = json!(true);
                    session["current_invocation_id"] = json!(phase);
                    entity_mut(s, "tasks", "old")?["state"] = json!("running");
                    if !dispatched {
                        s["usage"][0]
                            .as_object_mut()
                            .unwrap()
                            .remove("dispatch_started");
                    }
                    Ok(Value::Null)
                })
                .await
                .unwrap();
        }
        service.recover().await.unwrap();
        service.shutdown().await.unwrap();
        let s = service.store.read(pid).await.unwrap();
        assert_eq!(s["usage"][0]["state"], "unknown");
        assert_eq!(s["runs"][0]["outstanding_cancellation"], true);
        assert_eq!(array(&s, "invocation_records").len(), 0);
        assert_eq!(array(&s, "action_receipts").len(), 0);
        assert_eq!(backend.0.load(Ordering::SeqCst), 0);
        if phase != "legacy_reserved" {
            assert_eq!(entity(&s, "sessions", "partner").unwrap()["state"], "lost");
            assert_eq!(entity(&s, "tasks", "old").unwrap()["state"], "running");
        }
        assert_eq!(array(&s, "sessions").len(), 2);
        assert_eq!(array(&s, "tasks").len(), 1);
        assert_eq!(array(&s, "candidates").len(), 0);
    }
}
