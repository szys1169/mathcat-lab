//! State-derived dispatch decisions; notifications carry no business authority.
use super::{
    Value, array, enhancements, entity, entity_mut, id, json, lab, loop_control, project_control,
    push, whiteboard24,
};
use chrono::{DateTime, Utc};
use std::collections::HashSet;
pub(super) const FALLBACK_SECONDS: i64 = 5;
pub(super) const COALESCE_SECONDS: i64 = 2;
pub(super) fn wait_duration(boundaries: &[Value], at: &str) -> std::time::Duration {
    boundaries
        .iter()
        .filter_map(instant)
        .min()
        .zip(parse(at))
        .map_or(
            std::time::Duration::from_secs(FALLBACK_SECONDS as u64),
            |(due, clock)| (due - clock).to_std().unwrap_or(std::time::Duration::ZERO),
        )
        .min(std::time::Duration::from_secs(FALLBACK_SECONDS as u64))
}
pub(super) const AUX_RETRY_SECONDS: u64 = 30;
pub(super) async fn wait_for_changes(
    changes: &mut tokio::sync::watch::Receiver<u64>,
    cancel: &tokio_util::sync::CancellationToken,
    delay: std::time::Duration,
) {
    let delay = delay.min(std::time::Duration::from_secs(FALLBACK_SECONDS as u64));
    tokio::select! {
        ()=cancel.cancelled()=>{},
        ()=tokio::time::sleep(delay)=>{},
        outcome=changes.changed()=>{if outcome.is_err(){tokio::select!{()=cancel.cancelled()=>{},()=tokio::time::sleep(delay)=>{}}}},
    }
}
fn parse(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|v| v.with_timezone(&Utc))
}
fn instant(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str().and_then(parse)
}
pub(super) fn critical(v: &Value) -> bool {
    matches!(v["priority"].as_str(), Some("urgent" | "critical"))
}
fn critical_event(state: &Value, v: &Value) -> bool {
    critical(v)
        || array(state, "reviews").iter().any(|r| {
            r["priority"] == "critical_premise"
                && r["state"] == "completed"
                && (v["review_id"] == r["id"]
                    || (v["kind"] == "review_result"
                        && v["candidate_id"] == r["candidate_id"]
                        && v["artifact_id"] == r["artifact_id"]))
        })
}
fn targeted_memory(s: &Value, m: &Value, state: &Value) -> bool {
    m["recipient_session_id"] == s["id"]
        && (m["run_id"].is_null() || m["run_id"] == s["run_id"])
        && (m["problem_version"].is_null() || m["problem_version"] == state["problem_version"])
        && !array(s, "seen_memory_ids").contains(&m["id"])
}
pub(super) fn has_targeted_memory(state: &Value, s: &Value, at: &str) -> bool {
    array(state, "memories").iter().any(|m| {
        targeted_memory(s, m, state)
            && event_ready(
                state,
                s["id"].as_str().unwrap_or_default(),
                "memories",
                &m["id"],
                at,
            )
    })
}
fn targets(v: &Value, s: &Value) -> bool {
    v["run_id"] == s["run_id"]
        && (v["target_session_id"] == s["id"]
            || v["recipient_session_id"] == s["id"]
            || v["target_role"] == s["role"])
}
fn live_command(state: &Value, m: &Value) -> bool {
    m["command_id"].as_str().is_none_or(|key| {
        entity(state, "commands", key)
            .is_some_and(|c| !matches!(c["status"].as_str(), Some("cancelled" | "superseded")))
    })
}
fn event(collection: &str, v: &Value) -> Value {
    json!({"collection":collection,"id":v["id"],"created_at":v["created_at"]})
}
fn events(state: &Value, s: &Value) -> Vec<Value> {
    let mut values = Vec::new();
    for m in array(state, "messages") {
        if targets(m, s)
            && !critical_event(state, m)
            && live_command(state, m)
            && matches!(
                m["state"].as_str().or_else(|| m["status"].as_str()),
                Some("queued" | "pending")
            )
        {
            values.push(event("messages", m));
        }
    }
    if s["role"] == "main" {
        for c in array(state, "commands") {
            if c["run_id"] == s["run_id"]
                && !critical(c)
                && matches!(c["status"].as_str(), Some("pending" | "queued"))
            {
                values.push(event("commands", c));
            }
        }
    }
    for m in array(state, "memories") {
        if targeted_memory(s, m, state) {
            values.push(event("memories", m));
        }
    }
    values.retain(|e| {
        !array(state, "dispatch_batches").iter().any(|b| {
            b["session_id"] == s["id"]
                && matches!(b["state"].as_str(), Some("prepared" | "supplied"))
                && b["invocation_id"] == s["current_invocation_id"]
                && array(b, "event_refs")
                    .iter()
                    .any(|r| r["collection"] == e["collection"] && r["id"] == e["id"])
                && s["invocation_in_flight"] == true
        })
    });
    values
}
fn same_generation(batch: &Value, state: &Value, s: &Value) -> bool {
    batch["problem_version"] == state["problem_version"]
        && batch["control_epoch"]
            == entity(state, "runs", s["run_id"].as_str().unwrap_or_default())
                .map_or(Value::Null, |r| r["control_epoch"].clone())
        && batch["assignment_epoch"] == s["assignment_epoch"]
        && batch["session_control_epoch"] == s["control_epoch"]
}
fn update_ids(batch: &mut Value) {
    for (collection, field) in [
        ("messages", "message_ids"),
        ("commands", "command_ids"),
        ("memories", "memory_ids"),
    ] {
        batch[field] = json!(
            array(batch, "event_refs")
                .iter()
                .filter(|e| e["collection"] == collection)
                .map(|e| e["id"].clone())
                .collect::<Vec<_>>()
        );
    }
}
pub(super) fn bind_delivery(state: &mut Value, prepared: &Value, invocation: &str) {
    let sid = &prepared["session"]["id"];
    let memory_ids: Vec<Value> = loop_control::selected_memories(prepared)
        .iter()
        .map(|m| m["id"].clone())
        .chain(array(prepared, "deduplicated_memory_ids").iter().cloned())
        .collect();
    let pending: Vec<Value> = array(state, "dispatch_batches")
        .iter()
        .filter(|b| {
            b["session_id"] == *sid
                && b["state"] == "pending"
                && same_generation(b, state, &prepared["session"])
        })
        .cloned()
        .collect();
    for batch in pending {
        let (supplied, remaining): (Vec<Value>, Vec<Value>) = array(&batch, "event_refs")
            .iter()
            .cloned()
            .partition(|e| match e["collection"].as_str() {
                Some("messages") => array(&prepared["lab"], "message_ids").contains(&e["id"]),
                Some("commands") => array(prepared, "commands")
                    .iter()
                    .any(|c| c["id"] == e["id"]),
                Some("memories") => memory_ids.contains(&e["id"]),
                _ => false,
            });
        if supplied.is_empty() {
            continue;
        }
        let mut claimed = batch.clone();
        claimed["event_refs"] = json!(supplied);
        claimed["state"] = json!("prepared");
        claimed["invocation_id"] = json!(invocation);
        update_ids(&mut claimed);
        if remaining.is_empty() {
            *entity_mut(
                state,
                "dispatch_batches",
                batch["id"].as_str().unwrap_or_default(),
            )
            .unwrap() = claimed;
        } else {
            let current = entity_mut(
                state,
                "dispatch_batches",
                batch["id"].as_str().unwrap_or_default(),
            )
            .unwrap();
            current["event_refs"] = json!(remaining);
            update_ids(current);
            claimed["id"] = json!(id());
            push(state, "dispatch_batches", claimed);
        }
    }
}
pub(super) fn confirm_supplied(state: &mut Value, sid: &str, invocation: &str) {
    for batch in state["dispatch_batches"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if batch["session_id"] == sid
            && batch["invocation_id"] == invocation
            && batch["state"] == "prepared"
        {
            batch["state"] = json!("supplied");
        }
    }
    let ids = entity(state, "sessions", sid)
        .map_or_else(Vec::new, |s| array(s, "inflight_message_ids").to_vec());
    for key in ids.iter().filter_map(Value::as_str) {
        if let Ok(m) = entity_mut(state, "messages", key)
            && m["state"] == "prepared"
        {
            m["state"] = json!("delivered");
        }
    }
}
pub(super) fn fail_delivery(state: &mut Value, sid: &str) {
    let invocation =
        entity(state, "sessions", sid).map_or(Value::Null, |s| s["current_invocation_id"].clone());
    for batch in state["dispatch_batches"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if batch["session_id"] == sid
            && invocation.is_string()
            && batch["invocation_id"] == invocation
            && matches!(batch["state"].as_str(), Some("prepared" | "supplied"))
        {
            if batch["state"] == "prepared" {
                batch["state"] = json!("interrupted");
            } else {
                batch["processing_interrupted"] = json!(true);
            }
        }
    }
}
pub(super) fn deduplicate_input(prepared: &mut Value) {
    let messages = array(&prepared["lab"], "messages").to_vec();
    let command_ids: Vec<Value> = array(prepared, "commands")
        .iter()
        .map(|c| c["id"].clone())
        .collect();
    let artifacts: Vec<Value> = messages
        .iter()
        .map(|m| m["body"]["artifact_id"].clone())
        .filter(Value::is_string)
        .collect();
    let mut omitted = array(prepared, "deduplicated_memory_ids").to_vec();
    if let Some(memories) = prepared["memories"].as_array_mut() {
        memories.retain(|m| {
            if artifacts.contains(&m["artifact_id"]) {
                omitted.push(m["id"].clone());
                false
            } else {
                true
            }
        });
    }
    prepared["deduplicated_memory_ids"] = json!(omitted);
    if let Some(records) = prepared["retrieval"].as_array_mut() {
        records.retain(|r| {
            !artifacts.contains(&r["artifact_id"]) && !artifacts.contains(&r["body_artifact_id"])
        });
    }
    if let Some(messages) = prepared["lab"]["messages"].as_array_mut() {
        messages.retain(|m| !command_ids.contains(&m["command_id"]));
    }
}
pub(super) fn memory_ready(
    state: &Value,
    sid: &str,
    memory: &Value,
    capture: &Value,
    at: &str,
) -> bool {
    if !event_ready(state, sid, "memories", &memory["id"], at) {
        return false;
    }
    let Some(session) = entity(state, "sessions", sid) else {
        return false;
    };
    !memory["artifact_id"].is_string()
        || !array(state, "messages").iter().any(|m| {
            targets(m, session)
                && m["body"]["artifact_id"] == memory["artifact_id"]
                && matches!(m["state"].as_str(), Some("queued" | "pending"))
                && !array(capture, "message_ids").contains(&m["id"])
        })
}
pub(super) fn sync_batches(state: &mut Value, run: &str, at: &str) -> bool {
    let before = state["dispatch_batches"].clone();
    let Some(clock) = parse(at) else {
        return false;
    };
    let sessions: Vec<Value> = array(state, "sessions")
        .iter()
        .filter(|s| {
            s["run_id"] == run
                && matches!(s["role"].as_str(), Some("main" | "partner"))
                && !matches!(s["state"].as_str(), Some("closed" | "lost" | "stopped"))
        })
        .cloned()
        .collect();
    for s in sessions {
        let refs = events(state, &s);
        let old = array(state, "dispatch_batches")
            .iter()
            .find(|b| b["session_id"] == s["id"] && b["state"] == "pending")
            .cloned();
        if let Some(b) = &old
            && (!same_generation(b, state, &s) || refs.is_empty())
            && let Ok(batch) = entity_mut(
                state,
                "dispatch_batches",
                b["id"].as_str().unwrap_or_default(),
            )
        {
            batch["state"] = json!("superseded");
        }
        if refs.is_empty() {
            continue;
        }
        if let Some(b) = old.filter(|b| same_generation(b, state, &s)) {
            let batch = entity_mut(
                state,
                "dispatch_batches",
                b["id"].as_str().unwrap_or_default(),
            )
            .unwrap();
            batch["event_refs"] = json!(refs);
            update_ids(batch);
            continue;
        }
        let first = refs
            .iter()
            .filter_map(|e| instant(&e["created_at"]))
            .min()
            .unwrap_or(clock)
            .min(clock);
        let control =
            entity(state, "runs", run).map_or(Value::Null, |r| r["control_epoch"].clone());
        let mut batch = json!({"id":id(),"run_id":run,"session_id":s["id"],"problem_version":state["problem_version"],"control_epoch":control,"assignment_epoch":s["assignment_epoch"],"session_control_epoch":s["control_epoch"],"state":"pending","first_event_at":first.to_rfc3339(),"due_at":(first+chrono::Duration::seconds(COALESCE_SECONDS)).to_rfc3339(),"event_refs":refs});
        update_ids(&mut batch);
        push(state, "dispatch_batches", batch);
    }
    state["dispatch_batches"] != before
}
fn critical_for(state: &Value, s: &Value) -> bool {
    s["pending_urgent"] == true
        || array(state, "messages").iter().any(|m| {
            targets(m, s)
                && critical_event(state, m)
                && live_command(state, m)
                && matches!(
                    m["state"].as_str().or_else(|| m["status"].as_str()),
                    Some("pending" | "queued" | "delivered")
                )
        })
        || (s["role"] == "main"
            && array(state, "commands").iter().any(|c| {
                c["run_id"] == s["run_id"]
                    && critical(c)
                    && matches!(c["status"].as_str(), Some("pending" | "queued"))
            }))
        || (s["role"] == "reviewer"
            && entity(
                state,
                "reviews",
                s["review_id"].as_str().unwrap_or_default(),
            )
            .is_some_and(|r| r["priority"] == "critical_premise"))
}
pub(super) fn ordinary_ready(state: &Value, s: &Value, at: &str) -> bool {
    if critical_for(state, s) {
        return true;
    }
    let Some(clock) = parse(at) else {
        return false;
    };
    !array(state, "dispatch_batches").iter().any(|b| {
        b["session_id"] == s["id"]
            && b["state"] == "pending"
            && same_generation(b, state, s)
            && instant(&b["due_at"]).is_some_and(|due| due > clock)
    })
}
pub(super) fn event_ready(
    state: &Value,
    sid: &str,
    collection: &str,
    key: &Value,
    at: &str,
) -> bool {
    if collection == "messages"
        && key
            .as_str()
            .and_then(|id| entity(state, "messages", id))
            .is_some_and(|m| critical_event(state, m))
    {
        return true;
    }
    let Some(s) = entity(state, "sessions", sid) else {
        return false;
    };
    !array(state, "dispatch_batches").iter().any(|b| {
        b["session_id"] == sid
            && b["state"] == "pending"
            && same_generation(b, state, s)
            && array(b, "event_refs")
                .iter()
                .any(|r| r["collection"] == collection && r["id"] == *key)
            && instant(&b["due_at"])
                .zip(parse(at))
                .is_some_and(|(due, clock)| due > clock)
    })
}
pub(super) fn plan_dispatch(
    state: &Value,
    run_id: &str,
    owned: &HashSet<String>,
    at: &str,
) -> Value {
    let clock = parse(at).unwrap_or_else(Utc::now);
    let mut next = clock + chrono::Duration::seconds(FALLBACK_SECONDS);
    let mut consider = |due: Option<DateTime<Utc>>| {
        if let Some(due) = due
            && due > clock
            && due < next
        {
            next = due;
        }
    };
    let Some(run) = entity(state, "runs", run_id) else {
        return json!({"ready_sessions":[],"next_wake_at":next.to_rfc3339()});
    };
    consider(instant(&run["deadline_at"]));
    if run["state"] == "running" && !project_control::blocked(state) {
        consider(instant(&run["advisor_next_due_at"]));
        for role in ["memory", "display"] {
            consider(instant(&run[format!("{role}_pending_since")]).map(|t| {
                t + chrono::Duration::seconds(
                    run["limits"][format!("{role}_interval_seconds")]
                        .as_i64()
                        .unwrap_or(if role == "memory" { 300 } else { 30 }),
                )
            }));
        }
        for b in array(state, "dispatch_batches")
            .iter()
            .filter(|b| b["run_id"] == run_id && b["state"] == "pending")
        {
            consider(instant(&b["due_at"]));
        }
        for s in array(state, "sessions").iter().filter(|s| {
            s["run_id"] == run_id && s["role"] == "main" && !whiteboard24::blocked(state, s)
        }) {
            let phase = if s["phase"] == "research" {
                "research"
            } else {
                "coordination"
            };
            for (kind, default) in [
                ("soft", if phase == "research" { 1200 } else { 120 }),
                ("hard", if phase == "research" { 1800 } else { 300 }),
            ] {
                consider(instant(&s["phase_started_at"]).map(|t| {
                    t + chrono::Duration::seconds(
                        run["limits"][format!("{phase}_{kind}_seconds")]
                            .as_i64()
                            .unwrap_or(default),
                    )
                }));
            }
        }
        for job in array(state, "background_jobs").iter().filter(|j| {
            j["run_id"] == run_id
                && j["state"] == "failed"
                && j["attempt"].as_u64().unwrap_or(1) < 2
        }) {
            consider(instant(&job["ended_at"]).map(|t| t + chrono::Duration::seconds(30)));
        }
    }
    let mut ready: Vec<&Value> = array(state, "sessions")
        .iter()
        .filter(|s| {
            s["run_id"] == run_id
                && run["state"] == "running"
                && !project_control::blocked(state)
                && super::remaining(run) > 0
                && s["state"] == "idle"
                && !owned.contains(s["id"].as_str().unwrap_or_default())
                && !whiteboard24::blocked(state, s)
                && matches!(
                    s["role"].as_str(),
                    Some("main" | "partner" | "reviewer" | "advisor" | "memory" | "display")
                )
                && ordinary_ready(state, s, at)
                && !loop_control::current_task(state, s).is_some_and(|t| {
                    matches!(
                        t["state"].as_str(),
                        Some("paused" | "cancelled" | "superseded")
                    ) || (t["state"] == "completed"
                        && !lab::completed_task_has_pending_assignment(state, s))
                })
                && !enhancements::awaiting_goal_review(state, s, owned)
        })
        .collect();
    ready.sort_by_key(|s| {
        if s["role"] == "reviewer" && critical_for(state, s) {
            0
        } else {
            match s["role"].as_str() {
                Some("main") => 1,
                Some("reviewer") => 2,
                Some("partner") => 3,
                _ => 4,
            }
        }
    });
    json!({"ready_sessions":ready.iter().map(|s|s["id"].clone()).collect::<Vec<_>>(),"next_wake_at":next.to_rfc3339()})
}
#[cfg(test)]
#[path = "scheduler_tests.rs"]
mod tests;
