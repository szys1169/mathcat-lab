use super::*;
use research_worker_runtime::research_v2::{TurnError, TurnOutput};

const AT: &str = "2026-12-03T00:00:00Z";

pub(super) fn contract_fixture() -> Value {
    json!({"id":"p","problem":"Prove the original theorem","problem_version":1,"revision":1,"workspace_path":"fixture","runs":[{"id":"r","state":"running","started_at":AT,"deadline_at":null,"control_epoch":1,"limits":{},"revision":1}],"sessions":[{"id":"main","run_id":"r","role":"main","state":"idle","control_epoch":1,"revision":1},{"id":"partner","run_id":"r","role":"partner","focus":"old target","state":"idle","control_epoch":1,"revision":1}],"tasks":[{"id":"old","run_id":"r","owner_session_id":"partner","state":"queued","task_epoch":1,"focus":"old target","revision":1}],"facts":[],"usage":[]})
}

#[test]
fn harness_contract_revision_changes_only_on_semantics() {
    let mut state = contract_fixture();
    let first = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    assert_eq!(first["task_contract"]["revision"], 1);
    state["revision"] = json!(99);
    push(
        &mut state,
        "nodes",
        json!({"id":"unrelated","body":"progress"}),
    );
    let next = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    assert_eq!(first["task_contract"], next["task_contract"]);
    state["tasks"][0]["focus"] = json!("changed target");
    state["sessions"][1]["focus"] = json!("changed target");
    let changed = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    assert_eq!(changed["task_contract"]["id"], first["task_contract"]["id"]);
    assert_eq!(changed["task_contract"]["revision"], 2);
    assert_ne!(
        changed["task_contract"]["content_hash"],
        first["task_contract"]["content_hash"]
    );
    assert!(!lab::execution_valid(&state, "partner", &first));
}

#[test]
fn harness_pending_assignment_preserves_current_result() {
    let mut state = contract_fixture();
    let first = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    assert!(first["task_contract"].is_object());
    let route = state["sessions"][1]["route_id"].clone();
    push(
        &mut state,
        "pending_assignments",
        json!({"id":"pending","run_id":"r","partner_session_id":"partner","focus":"new target","route_id":route,"state":"pending","revision":1}),
    );
    state["sessions"][1]["pending_assignment_id"] = json!("pending");
    assert!(lab::execution_valid(&state, "partner", &first));
    let next = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    assert_eq!(next["task_contract"]["revision"], 2);
    assert_eq!(next["task_contract"]["objective"], "new target");
    assert!(!lab::execution_valid(&state, "partner", &first));
    let artifact = json!({"execution_capture":first});
    assert!(validate_action_capture(&state, "r", "partner", 1, &artifact).is_err());
    assert_eq!(state["tasks"][0]["state"], "superseded");
}

#[test]
fn harness_completed_call_is_not_verified_goal() {
    let mut state = contract_fixture();
    let capture = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    assert_eq!(
        capture["task_contract"]["expected_output"],
        "proof_or_obstruction"
    );
    state["tasks"][0]["state"] = json!("completed");
    push(
        &mut state,
        "usage",
        json!({"id":"call","state":"succeeded"}),
    );
    refresh_result_states(&mut state);
    assert_eq!(state["result_state"], "unresolved");
    assert_eq!((array(&state, "facts")).len(), 0);
}

#[test]
fn harness_contract_rejects_problem_and_control_changes() {
    let mut state = contract_fixture();
    let capture = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    let original = state.clone();
    state["problem_version"] = json!(2);
    assert!(!lab::execution_valid(&state, "partner", &capture));
    state = original.clone();
    state["runs"][0]["control_epoch"] = json!(2);
    assert!(!lab::execution_valid(&state, "partner", &capture));
    state = original;
    state["tasks"][0]["state"] = json!("cancelled");
    assert!(!lab::execution_valid(&state, "partner", &capture));
}

#[test]
fn harness_contract_whiteboard_partner_is_bound_before_dispatch() {
    let mut state = contract_fixture();
    let task = whiteboard24::execute_organization(
        &mut state,
        "r",
        "main",
        &json!({"type":"request_partner","focus":"new lemma"}),
        &None,
    )
    .unwrap();
    assert!(task["task_contract_ref"].is_object());
    let sid = task["owner_session_id"].as_str().unwrap();
    let contract = task_contracts::ensure_session_contract(&mut state, sid).unwrap();
    assert_eq!(contract["revision"], 1);
    assert_eq!(contract["owner_id"], task["id"]);
}

#[test]
fn harness_contract_reviewer_keeps_frozen_dependency_revision() {
    let mut state = contract_fixture();
    state["facts"] = json!([{"id":"f","revision":3}]);
    push(
        &mut state,
        "reviews",
        json!({"id":"review","reviewer_session_id":"reviewer"}),
    );
    push(
        &mut state,
        "sessions",
        json!({"id":"reviewer","run_id":"r","role":"reviewer","review_id":"review","control_epoch":1,"candidate_snapshot":{"claim":"frozen","dependency_ids":["f"],"declared_premises":[{"kind":"fact","ref_id":"f","revision":2}]}}),
    );
    let c = task_contracts::ensure_session_contract(&mut state, "reviewer").unwrap();
    assert_eq!(
        c["input_refs"],
        json!([{"kind":"fact","id":"f","revision":2}])
    );
    state["facts"][0]["revision"] = json!(4);
    assert_eq!(
        task_contracts::ensure_session_contract(&mut state, "reviewer").unwrap(),
        c
    );
    state["sessions"][2]["candidate_snapshot"]["declared_premises"] = json!([]);
    let unpinned = task_contracts::ensure_session_contract(&mut state, "reviewer").unwrap();
    state["facts"][0]["revision"] = json!(5);
    assert_eq!(
        task_contracts::ensure_session_contract(&mut state, "reviewer").unwrap(),
        unpinned
    );
}

#[test]
fn harness_contract_all_roles_and_pinned_inputs() {
    let mut state = contract_fixture();
    push(
        &mut state,
        "facts",
        json!({"id":"f","revision":3,"claim":"known lemma"}),
    );
    state["tasks"][0]["input_refs"] = json!([{"kind":"fact","id":"f","revision":3}]);
    let capture = lab::prepare_turn_at(&mut state, "r", "partner", AT).unwrap();
    assert_eq!(
        capture["task_contract"]["input_refs"],
        json!([{"kind":"fact","id":"f","revision":3}])
    );
    assert_eq!(capture["task_contract"]["assumption_refs"], json!([]));
    for (role, expected) in [
        ("main", "proof_or_obstruction"),
        ("reviewer", "verification_report"),
        ("advisor", "advice"),
        ("memory", "sourced_memory_entries"),
        ("display", "display_summary"),
    ] {
        let sid = format!("test-{role}");
        let mut s = json!({"id":sid,"role":role,"run_id":"r","control_epoch":1});
        if role == "reviewer" {
            s["review_id"] = json!("rev");
            s["candidate_snapshot"] =
                json!({"claim":"frozen claim","dependency_ids":["f"],"snapshot_hash":"proof-v1"});
            push(
                &mut state,
                "reviews",
                json!({"id":"rev","reviewer_session_id":sid}),
            );
        } else if role != "main" {
            let job = format!("job-{role}");
            s["background_job_id"] = json!(job);
            push(
                &mut state,
                "background_jobs",
                json!({"id":job,"session_id":sid,"source_refs":["f","missing-source"],"source_snapshot":[{"collection":"facts","source":{"id":"f","revision":3}}]}),
            );
        }
        push(&mut state, "sessions", s);
        let c = task_contracts::ensure_session_contract(&mut state, &sid).unwrap();
        assert_eq!(c["expected_output"], expected);
        if role == "memory" || role == "advisor" || role == "display" {
            assert_eq!(c["input_refs"][0]["revision"], 3);
            assert_eq!(c["unavailable_input_refs"], json!(["missing-source"]));
            state["facts"][0]["revision"] = json!(4);
        }
        task_contracts::validate_contract(&state, &c).unwrap();
        let history = state["task_contracts"].clone();
        assert_eq!(
            task_contracts::ensure_session_contract(&mut state, &sid).unwrap(),
            c
        );
        assert_eq!(state["task_contracts"], history);
        let mut forged = c.clone();
        forged["objective"] = json!("forged");
        assert!(task_contracts::validate_contract(&state, &forged).is_err());
    }
    assert!(!lab::execution_valid(&state, "main", &capture));
    state["tasks"][0]["input_refs"][0]["revision"] = json!(2);
    assert_eq!(
        task_contracts::ensure_session_contract(&mut state, "partner")
            .unwrap_err()
            .code,
        "CONTRACT_REFERENCE_STALE"
    );
}

struct BlockingBackend {
    started: mpsc::UnboundedSender<String>,
}

#[async_trait::async_trait]
impl V2Backend for BlockingBackend {
    async fn preflight(&self) -> Result<Value, TurnError> {
        Ok(json!({"adapter":"fake"}))
    }

    async fn run_turn(
        &self,
        request: TurnRequest,
        _events: mpsc::Sender<Value>,
        cancel: CancellationToken,
    ) -> Result<TurnOutput, TurnError> {
        self.started.send(request.binding.session_id).unwrap();
        cancel.cancelled().await;
        Err(TurnError::new("CANCELLED", "test shutdown"))
    }
}

#[tokio::test]
async fn harness_baseline_single_inflight() {
    let temp = tempfile::tempdir().unwrap();
    let store = V2Store::connect(&temp.path().join("state.sqlite"), &temp.path().join("data"))
        .await
        .unwrap();
    let (started, mut calls) = mpsc::unbounded_channel();
    let service = V2Service::with_backend(
        store,
        V2Config::default(),
        Arc::new(BlockingBackend { started }),
    );
    let mut projects = Vec::new();
    for key in ["first", "second"] {
        let p = service
            .store
            .create_project(json!({"problem":"Prove a lemma"}), key)
            .await
            .unwrap();
        let id = p["id"].as_str().unwrap().to_owned();
        let run = service
            .start_run(
                &id,
                json!({"start_authorized":true,"duration_seconds":60}),
                key,
            )
            .await
            .unwrap();
        let repeated = service
            .start_run(
                &id,
                json!({"start_authorized":true,"duration_seconds":60}),
                key,
            )
            .await
            .unwrap();
        assert_eq!(run["id"], repeated["id"]);
        projects.push(id);
    }
    let first = tokio::time::timeout(Duration::from_secs(5), calls.recv())
        .await
        .unwrap()
        .unwrap();
    // A second independent session starts while the first is still blocked.
    let second = tokio::time::timeout(Duration::from_secs(5), calls.recv())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(first, second);
    // Several coordinator ticks must not dispatch either active session again.
    assert!(
        tokio::time::timeout(Duration::from_millis(650), calls.recv())
            .await
            .is_err()
    );
    for project in projects {
        let state = service.store.read(&project).await.unwrap();
        assert_eq!(array(&state, "usage").len(), 1);
        assert_eq!(state["sessions"][0]["state"], "active");
        assert!(state["sessions"][0]["context_delivery"].is_null());
        assert!(state["usage"][0]["input_manifest_id"].is_string());
    }
    service.shutdown().await.unwrap();
}
