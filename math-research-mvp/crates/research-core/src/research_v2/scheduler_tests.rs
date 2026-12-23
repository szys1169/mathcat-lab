use super::*;
use crate::research_v2::{array, entity_mut, json, push};
const AT: &str = "2026-12-04T00:00:00Z";
#[tokio::test(start_paused = true)]
async fn harness_scheduler_waits_between_fallback_scans() {
    let (_sender, mut changes) = tokio::sync::watch::channel(0_u64);
    let cancel = tokio_util::sync::CancellationToken::new();
    let job = tokio::spawn(async move {
        for _ in 0..2 {
            wait_for_changes(&mut changes, &cancel, std::time::Duration::from_secs(5)).await;
        }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    tokio::task::yield_now().await;
    assert!(
        !job.is_finished(),
        "quiet project must not scan every 150ms"
    );
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(!job.is_finished());
    tokio::time::advance(std::time::Duration::from_secs(5)).await;
    job.await.unwrap();
}
fn time(seconds: i64) -> String {
    (chrono::DateTime::parse_from_rfc3339(AT).unwrap() + chrono::Duration::seconds(seconds))
        .to_rfc3339()
}
fn state() -> Value {
    json!({"problem_version":1,"runs":[{"id":"r","state":"running","control_epoch":1,"deadline_at":null,"limits":{}}],"sessions":[{"id":"m","run_id":"r","role":"main","state":"idle","phase":"research","turns_completed":1}],"messages":[],"memories":[],"tasks":[],"usage":[],"commands":[]})
}
fn feedback(s: &mut Value, id: &str, at: i64, priority: &str) {
    push(
        s,
        "messages",
        json!({"id":id,"run_id":"r","target_role":"main","state":"queued","priority":priority,"created_at":time(at)}),
    );
}
fn ready(s: &Value, at: i64) -> Value {
    plan_dispatch(s, "r", &HashSet::new(), &time(at))["ready_sessions"].clone()
}

#[test]
fn harness_scheduler_duplicate_and_lost_notifications() {
    let s = state();
    assert_eq!(ready(&s, 0), json!(["m"]));
    let owned = HashSet::from(["m".to_owned()]);
    for _ in 0..3 {
        assert_eq!(
            plan_dispatch(&s, "r", &owned, AT)["ready_sessions"],
            json!([])
        );
    }
    // No notification is necessary: the next fallback recomputes durable state.
    let mut waiting = s.clone();
    waiting["sessions"][0]["state"] = json!("waiting");
    assert_eq!(ready(&waiting, 0), json!([]));
    waiting["sessions"][0]["state"] = json!("idle");
    assert_eq!(ready(&waiting, 5), json!(["m"]));
}
#[test]
fn harness_scheduler_coalescing_no_starvation() {
    let mut s = state();
    feedback(&mut s, "first", 0, "normal");
    sync_batches(&mut s, "r", AT);
    assert_eq!(ready(&s, 0), json!([]));
    feedback(&mut s, "second", 1, "normal");
    sync_batches(&mut s, "r", &time(1));
    assert_eq!(ready(&s, 1), json!([]));
    assert_eq!(ready(&s, 2), json!(["m"]));
    assert_eq!(array(&s, "dispatch_batches").len(), 1);
    assert_eq!(
        s["dispatch_batches"][0]["message_ids"],
        json!(["first", "second"])
    );
    assert_eq!(s["messages"][0]["state"], "queued");
}
#[test]
fn harness_scheduler_critical_and_paused() {
    let mut s = state();
    feedback(&mut s, "ordinary", 0, "normal");
    sync_batches(&mut s, "r", AT);
    feedback(&mut s, "urgent", 0, "urgent");
    assert_eq!(ready(&s, 0), json!(["m"]));
    s["runs"][0]["state"] = json!("paused");
    assert_eq!(ready(&s, 0), json!([]));
    s["runs"][0]["state"] = json!("running");
    s["project_control"] = json!({"state":"paused"});
    assert_eq!(ready(&s, 0), json!([]));
}
#[test]
fn harness_scheduler_continuation_and_deadline() {
    let mut s = state();
    assert_eq!(ready(&s, 0), json!(["m"]));
    s["runs"][0]["deadline_at"] = json!(time(1));
    assert_eq!(
        plan_dispatch(&s, "r", &HashSet::new(), AT)["next_wake_at"],
        time(1)
    );
    s["runs"][0]["deadline_at"] = Value::Null;
    s["sessions"][0]["phase_started_at"] = json!(AT);
    s["runs"][0]["limits"]["research_soft_seconds"] = json!(3);
    assert_eq!(
        plan_dispatch(&s, "r", &HashSet::new(), AT)["next_wake_at"],
        time(3)
    );
    entity_mut(&mut s, "sessions", "m").unwrap()["state"] = json!("waiting");
    assert_eq!(ready(&s, 0), json!([]));
}
#[test]
fn harness_scheduler_quiet_project_has_two_fallback_ticks_in_ten_seconds() {
    let mut s = state();
    s["sessions"][0]["state"] = json!("waiting");
    for (at, wake) in [(0, 5), (5, 10), (10, 15)] {
        assert_eq!(
            plan_dispatch(&s, "r", &HashSet::new(), &time(at))["next_wake_at"],
            time(wake)
        );
    }
}

#[test]
fn harness_scheduler_ids_consumed_only_after_confirmed_supply() {
    let mut s = state();
    s["problem"] = json!("P");
    feedback(&mut s, "first", 0, "normal");
    sync_batches(&mut s, "r", AT);
    let capture = crate::research_v2::lab::prepare_turn_at(&mut s, "r", "m", &time(2)).unwrap();
    let p = json!({"session":s["sessions"][0],"lab":capture,"commands":[],"memories":[]});
    bind_delivery(&mut s, &p, "call");
    assert_eq!(s["messages"][0]["state"], "prepared");
    assert_eq!(s["dispatch_batches"][0]["state"], "prepared");
    confirm_supplied(&mut s, "m", "call");
    assert_eq!(s["messages"][0]["state"], "delivered");
    assert_eq!(s["dispatch_batches"][0]["state"], "supplied");
}

#[test]
fn harness_scheduler_single_default_channel_keeps_history_queryable() {
    let mut p = json!({"lab":{"message_ids":["output-ready","human-message"],"messages":[{"id":"output-ready","body":{"artifact_id":"artifact"}},{"id":"human-message","command_id":"human"}]},"commands":[{"id":"human","payload":{"text":"instruction"}}],"memories":[{"id":"memory-copy","artifact_id":"artifact","text":"original result"},{"id":"other","text":"distinct history"}]});
    deduplicate_input(&mut p);
    assert_eq!(array(&p["lab"], "messages").len(), 1);
    assert_eq!(array(&p, "memories").len(), 1);
    assert_eq!(p["memories"][0]["id"], "other");
    assert_eq!(
        p["lab"]["message_ids"],
        json!(["output-ready", "human-message"])
    );
    p["retrieval"] = json!([{"id":"copy","body_artifact_id":"artifact","body":"same original result"},{"id":"distinct","body":"other source"}]);
    deduplicate_input(&mut p);
    assert_eq!(p["deduplicated_memory_ids"], json!(["memory-copy"]));
    assert_eq!(array(&p, "retrieval").len(), 1);
}

#[test]
fn harness_scheduler_urgent_supply_does_not_consume_ordinary_batch() {
    let mut s = state();
    s["problem"] = json!("P");
    feedback(&mut s, "normal", 0, "normal");
    feedback(&mut s, "urgent", 0, "urgent");
    sync_batches(&mut s, "r", AT);
    let capture = crate::research_v2::lab::prepare_turn_at(&mut s, "r", "m", AT).unwrap();
    assert_eq!(capture["message_ids"], json!(["urgent"]));
    let p = json!({"session":s["sessions"][0],"lab":capture,"commands":[],"memories":[]});
    bind_delivery(&mut s, &p, "urgent-call");
    confirm_supplied(&mut s, "m", "urgent-call");
    assert_eq!(s["dispatch_batches"][0]["state"], "pending");
    assert_eq!(s["messages"][0]["state"], "queued");
}

#[test]
fn harness_scheduler_prepared_urgent_does_not_cancel_its_own_call() {
    let mut s = state();
    s["problem"] = json!("P");
    feedback(&mut s, "urgent", 0, "urgent");
    crate::research_v2::lab::prepare_turn_at(&mut s, "r", "m", AT).unwrap();
    s["sessions"][0]["invocation_in_flight"] = json!(true);
    s["sessions"][0]["pending_urgent"] = json!(true);
    let first = crate::research_v2::lab::tick_at(&mut s, "r", &None, AT).unwrap();
    assert_eq!(first["cancel_session_ids"], json!([]));
    confirm_supplied(&mut s, "m", "call");
    let confirmed = crate::research_v2::lab::tick_at(&mut s, "r", &None, AT).unwrap();
    assert_eq!(confirmed["cancel_session_ids"], json!([]));
    feedback(&mut s, "new-urgent", 1, "urgent");
    let new = crate::research_v2::lab::tick_at(&mut s, "r", &None, &time(1)).unwrap();
    assert_eq!(new["cancel_session_ids"], json!(["m"]));
}

#[test]
fn harness_scheduler_failed_attempt_preserves_prior_supply_receipt() {
    let mut s = state();
    s["problem"] = json!("P");
    feedback(&mut s, "first", 0, "normal");
    sync_batches(&mut s, "r", AT);
    let first = crate::research_v2::lab::prepare_turn_at(&mut s, "r", "m", &time(2)).unwrap();
    s["sessions"][0]["current_invocation_id"] = json!("first-call");
    let prepared = json!({"session":s["sessions"][0],"lab":first,"commands":[],"memories":[]});
    bind_delivery(&mut s, &prepared, "first-call");
    confirm_supplied(&mut s, "m", "first-call");
    let receipt = s["dispatch_batches"][0].clone();
    s["messages"][0]["state"] = json!("handled");
    s["sessions"][0]["current_invocation_id"] = json!("second-call");
    fail_delivery(&mut s, "m");
    assert_eq!(s["dispatch_batches"][0], receipt);
}

#[test]
fn harness_scheduler_keeps_deadline_crossed_during_scan() {
    let mut s = state();
    feedback(&mut s, "first", 0, "normal");
    sync_batches(&mut s, "r", AT);
    let first = plan_dispatch(&s, "r", &HashSet::new(), AT);
    let late = plan_dispatch(&s, "r", &HashSet::new(), &time(3));
    assert_eq!(
        wait_duration(
            &[first["next_wake_at"].clone(), late["next_wake_at"].clone()],
            &time(3)
        ),
        std::time::Duration::ZERO
    );
}
#[test]
fn harness_scheduler_reassignment_binds_new_generation() {
    let mut s = crate::research_v2::harness_tests::contract_fixture();
    s["problem_version"] = json!(1);
    crate::research_v2::lab::prepare_turn_at(&mut s, "r", "partner", AT).unwrap();
    push(
        &mut s,
        "messages",
        json!({"id":"feedback","run_id":"r","recipient_session_id":"partner","state":"queued","created_at":AT}),
    );
    sync_batches(&mut s, "r", AT);
    let route = s["sessions"][1]["route_id"].clone();
    push(
        &mut s,
        "pending_assignments",
        json!({"id":"new","run_id":"r","state":"pending","focus":"new target","route_id":route}),
    );
    s["sessions"][1]["pending_assignment_id"] = json!("new");
    let capture =
        crate::research_v2::lab::prepare_turn_at(&mut s, "r", "partner", &time(2)).unwrap();
    let prepared = json!({"session":s["sessions"][1],"lab":capture,"memories":[],"commands":[]});
    bind_delivery(&mut s, &prepared, "new-call");
    let supplied: Vec<_> = array(&s, "dispatch_batches")
        .iter()
        .filter(|b| b["state"] == "prepared")
        .collect();
    assert_ne!(supplied, [] as [&serde_json::Value; 0]);
    assert!(
        supplied
            .iter()
            .all(|b| b["assignment_epoch"] == prepared["lab"]["assignment_epoch"])
    );
}
#[test]
fn harness_scheduler_critical_review_completion_bypasses_window() {
    let mut s = state();
    feedback(&mut s, "ordinary", 0, "normal");
    sync_batches(&mut s, "r", AT);
    push(
        &mut s,
        "reviews",
        json!({"id":"critical","candidate_id":"candidate","priority":"critical_premise","state":"completed","artifact_id":"report"}),
    );
    push(
        &mut s,
        "messages",
        json!({"id":"completed","run_id":"r","target_role":"main","kind":"review_result","candidate_id":"candidate","artifact_id":"report","state":"queued","priority":"normal","created_at":AT}),
    );
    assert_eq!(ready(&s, 0), json!(["m"]));
}
#[test]
fn harness_scheduler_targeted_memory_without_run_id_is_batched() {
    let mut s = state();
    s["problem"] = json!("P");
    s["sessions"][0]["state"] = json!("waiting");
    s["sessions"][0]["phase"] = json!("waiting");
    push(
        &mut s,
        "memories",
        json!({"id":"withdrawal","recipient_session_id":"m","problem_version":1,"kind":"evidence_self_check","created_at":AT,"text":"check retracted premise"}),
    );
    crate::research_v2::lab::tick_at(&mut s, "r", &None, AT).unwrap();
    assert_eq!(array(&s, "dispatch_batches").len(), 1);
    assert_eq!(s["sessions"][0]["state"], "waiting");
    crate::research_v2::lab::tick_at(&mut s, "r", &None, &time(2)).unwrap();
    assert_eq!(s["sessions"][0]["state"], "idle");
}

#[test]
fn harness_scheduler_targeted_memory_wakes_only_affected_waiting_partner() {
    let mut s = state();
    s["problem"] = json!("P");
    s["sessions"] = json!([{"id":"p","run_id":"r","role":"partner","state":"waiting"},{"id":"other","run_id":"r","role":"partner","state":"waiting"}]);
    push(
        &mut s,
        "memories",
        json!({"id":"self-check","recipient_session_id":"p","problem_version":1,"created_at":AT}),
    );
    crate::research_v2::lab::tick_at(&mut s, "r", &None, AT).unwrap();
    assert_eq!(s["sessions"][0]["state"], "waiting");
    crate::research_v2::lab::tick_at(&mut s, "r", &None, &time(2)).unwrap();
    assert_eq!(s["sessions"][0]["state"], "idle");
    assert_eq!(s["sessions"][1]["state"], "waiting");
}
