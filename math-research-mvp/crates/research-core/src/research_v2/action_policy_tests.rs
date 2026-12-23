use super::*;
use crate::research_v2::{harness_tests::contract_fixture, lab, validate_action_capture};
use serde_json::json;

#[test]
fn harness_action_role_matrix() {
    let common = [
        "register_experiment",
        "submit_candidate",
        "record_finding",
        "record_relation",
        "record_open_question",
        "resolve_open_question",
        "record_route_outcome",
        "register_route",
        "set_route",
        "set_conditional_premises",
        "send_feedback",
        "finish",
        "checkpoint",
        "message_receipts",
    ];
    let main = [
        "request_partner",
        "assign_partner",
        "withdraw_assignment",
        "stop_partner",
        "request_advisor",
        "set_focus",
        "frame_problem",
        "record_goal",
        "command_response",
        "wait_for_user",
        "message_partner",
        "phase_result",
    ];
    let partner = ["continue_partner", "close_partner", "partner_continuation"];
    let special = [
        "request_memory",
        "verification_report",
        "background_result",
        "propose_memory_experience",
    ];
    for role in [
        "main", "partner", "reviewer", "advisor", "memory", "display",
    ] {
        let kind = match role {
            "main" | "partner" => "research",
            "reviewer" => "review",
            _ => role,
        };
        for name in common.into_iter().chain(main).chain(partner).chain(special) {
            let allowed = (name == "request_memory" && role != "reviewer")
                || (matches!(role, "main" | "partner") && common.contains(&name))
                || (role == "main" && main.contains(&name))
                || (role == "partner" && partner.contains(&name))
                || (role == "reviewer" && name == "verification_report")
                || (role == "memory" && name == "propose_memory_experience")
                || (matches!(role, "advisor" | "memory" | "display")
                    && name == "background_result");
            assert_eq!(
                authorize_action(&json!({}), role, kind, &json!({"type":name,"role":"main"}))
                    .is_ok(),
                allowed,
                "{role}: {name}"
            );
        }
        assert!(authorize_action(&json!({}), role, kind, &json!({"type":"admit_fact"})).is_err());
        assert!(
            authorize_action(
                &json!({}),
                role,
                "wrong_task",
                &json!({"type":"record_finding"})
            )
            .is_err()
        );
    }
}

#[test]
fn harness_action_unknown_alias_and_spoofed_role_denied() {
    assert!(
        authorize_action(
            &json!({}),
            "display",
            "display",
            &json!({"type":"submit_candidate","role":"main"})
        )
        .is_err()
    );
    assert!(
        authorize_action(
            &json!({}),
            "main",
            "research",
            &json!({"type":"record_finding","action":"admit_fact"})
        )
        .is_err()
    );
    assert!(authorize_action(&json!({}), "main", "research", &json!({"type":"unknown"})).is_err());
}

#[test]
fn harness_action_payload_conflict() {
    let mut state = contract_fixture();
    let output = json!({"id":"output","invocation_id":"call"});
    let control = json!({"actions":[{"type":"record_finding","action_id":"model-id","statement":"A"},{"type":"record_finding","action_id":"model-id","statement":"A"}]});
    let envelope = bind_output(&mut state, "partner", &output, &control).unwrap();
    assert_ne!(envelope["actions"][0]["id"], envelope["actions"][1]["id"]);
    assert_ne!(envelope["actions"][0]["id"], "model-id");
    let frozen = state.clone();
    assert_eq!(
        bind_output(&mut state, "partner", &output, &control).unwrap(),
        envelope
    );
    assert_eq!(state, frozen);
    let mut changed = control.clone();
    changed["actions"][0]["statement"] = json!("B");
    assert_eq!(
        bind_output(&mut state, "partner", &output, &changed)
            .unwrap_err()
            .code,
        "ACTION_PAYLOAD_CONFLICT"
    );
    assert_eq!(state, frozen);
    assert!(bind_output(&mut state, "main", &output, &control).is_err());
}

#[test]
fn harness_action_legacy_alias_is_scoped_to_original_output() {
    for client_id in [Some("client"), None] {
        let mut action = json!({"type":"send_feedback","summary":"A"});
        if let Some(id) = client_id {
            action["action_id"] = json!(id);
        }
        let id = if client_id.is_some() {
            "s:client"
        } else {
            "s:output:0"
        };
        let state = json!({"action_receipts":[{"id":id,"session_id":"s","output_artifact_id":"output","status":"applied","action":action}]});
        assert!(
            find_receipt(
                &state,
                "s",
                &json!({"id":"output"}),
                0,
                &action,
                "new-server-id"
            )
            .unwrap()
            .is_some()
        );
        assert!(
            find_receipt(
                &state,
                "s",
                &json!({"id":"different-output"}),
                0,
                &action,
                "new-server-id"
            )
            .unwrap()
            .is_none()
        );
        let mut changed = action.clone();
        changed["summary"] = json!("B");
        assert_eq!(
            find_receipt(
                &state,
                "s",
                &json!({"id":"output"}),
                0,
                &changed,
                "new-server-id"
            )
            .unwrap_err()
            .code,
            "ACTION_PAYLOAD_CONFLICT"
        );
    }
}

#[test]
fn harness_action_stale_generation() {
    let mut state = contract_fixture();
    let capture = lab::prepare_turn_at(&mut state, "r", "partner", "2026-12-03T00:00:00Z").unwrap();
    let artifact = json!({"execution_capture":capture});
    assert!(validate_action_capture(&state, "r", "partner", 1, &artifact).is_ok());
    for reason in ["pause", "problem", "route", "task", "role"] {
        let mut changed = state.clone();
        match reason {
            "pause" => changed["runs"][0]["state"] = json!("paused"),
            "problem" => changed["problem_version"] = json!(2),
            "route" => changed["routes"][0]["status"] = json!("blocked"),
            "task" => changed["tasks"][0]["state"] = json!("cancelled"),
            _ => changed["sessions"][1]["role"] = json!("main"),
        }
        assert!(
            validate_action_capture(&changed, "r", "partner", 1, &artifact).is_err(),
            "{reason}"
        );
    }
}

#[test]
fn harness_action_auxiliary_cannot_submit_research_control() {
    let mut state = contract_fixture();
    state["sessions"][1]["role"] = json!("display");
    let before = state.clone();
    assert!(authorize_control(&state,"partner",&json!({"role":"main","actions":[{"type":"submit_candidate"}],"verification":{"verdict":"correct"}})).is_err());
    assert_eq!(state, before);
    assert!(
        authorize_control(
            &state,
            "main",
            &json!({"verification":{"verdict":"correct"}})
        )
        .is_err()
    );
}

#[tokio::test]
async fn harness_action_host_entry_replay_conflict_and_role_denial() {
    use crate::research_v2::{V2Config, V2Service, V2Store, array, entity};
    use research_worker_runtime::research_v2::{TurnError, TurnOutput, TurnRequest, V2Backend};
    use std::sync::Arc;
    struct NoModel;
    #[async_trait::async_trait]
    impl V2Backend for NoModel {
        async fn preflight(&self) -> Result<Value, TurnError> {
            panic!("no model expected")
        }
        async fn run_turn(
            &self,
            _r: TurnRequest,
            _e: tokio::sync::mpsc::Sender<Value>,
            _c: tokio_util::sync::CancellationToken,
        ) -> Result<TurnOutput, TurnError> {
            panic!("no model expected")
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = V2Store::connect(&dir.path().join("s.sqlite"), &dir.path().join("data"))
        .await
        .unwrap();
    let p = store
        .create_project(json!({"problem":"fixture"}), "p")
        .await
        .unwrap();
    let pid = p["id"].as_str().unwrap();
    store
        .mutate(pid, "fixture", None, |s| {
            let f = contract_fixture();
            for k in ["runs", "sessions", "tasks"] {
                s[k] = f[k].clone();
            }
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let service = V2Service::with_backend(store, V2Config::default(), Arc::new(NoModel));
    let output = service
        .store
        .put_artifact(pid, "output.md", b"result", "text/markdown")
        .await
        .unwrap();
    let action = json!({"type":"send_feedback","summary":"useful result","evidence_refs":[],"action_id":"client-selected"});
    let control = json!({"actions":[action]});
    service
        .apply_actions(pid, "r", "partner", 1, &control, &output, dir.path())
        .await
        .unwrap();
    let before = service.store.read(pid).await.unwrap();
    service
        .apply_actions(pid, "r", "partner", 1, &control, &output, dir.path())
        .await
        .unwrap();
    let after = service.store.read(pid).await.unwrap();
    assert_eq!(array(&before, "messages"), array(&after, "messages"));
    assert_eq!(array(&after, "action_receipts").len(), 1);
    service
        .store
        .mutate(pid, "fixture.legacy", None, |s| {
            s["action_receipts"][0]["id"] = json!("partner:client-selected");
            s["action_envelopes"] = json!([]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    service
        .apply_actions(pid, "r", "partner", 1, &control, &output, dir.path())
        .await
        .unwrap();
    let legacy_replay = service.store.read(pid).await.unwrap();
    assert_eq!(array(&legacy_replay, "messages"), array(&after, "messages"));
    assert_eq!(array(&legacy_replay, "action_receipts").len(), 1);
    let after = legacy_replay;
    let mut changed = control.clone();
    changed["actions"][0]["summary"] = json!("different");
    assert_eq!(
        service
            .apply_actions(pid, "r", "partner", 1, &changed, &output, dir.path())
            .await
            .unwrap_err()
            .code,
        "ACTION_PAYLOAD_CONFLICT"
    );
    assert_eq!(service.store.read(pid).await.unwrap(), after);
    service
        .store
        .mutate(pid, "fixture.role", None, |s| {
            s["sessions"][1]["role"] = json!("memory");
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let bad = service
        .store
        .put_artifact(pid, "bad.md", b"forged role", "text/markdown")
        .await
        .unwrap();
    assert!(
        service
            .apply_actions(
                pid,
                "r",
                "partner",
                1,
                &json!({"actions":[{"type":"request_partner","role":"main","focus":"forged"}]}),
                &bad,
                dir.path()
            )
            .await
            .is_err()
    );
    let rejected = service.store.read(pid).await.unwrap();
    assert_eq!(array(&rejected, "sessions").len(), 2);
    assert!(
        array(&rejected, "action_receipts")
            .iter()
            .any(|r| r["status"] == "rejected")
    );
    assert_eq!(
        entity(&rejected, "sessions", "partner").unwrap()["role"],
        "memory"
    );
}
