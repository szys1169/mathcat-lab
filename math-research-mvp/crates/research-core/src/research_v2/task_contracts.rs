//! Host-owned semantic contracts; progress and pending assignments do not rewrite history.
use super::{V2Result, Value, array, digest, entity, entity_mut, err, id, json, push};

fn owner_session<'a>(state: &'a Value, kind: &str, key: &str) -> V2Result<&'a Value> {
    let (collection, field) = match kind {
        "session" => {
            return entity(state, "sessions", key)
                .ok_or_else(|| err("CONTRACT_OWNER_MISSING", key));
        }
        "task" => ("tasks", "owner_session_id"),
        "review" => ("reviews", "reviewer_session_id"),
        "background_job" => ("background_jobs", "session_id"),
        _ => return Err(err("CONTRACT_OWNER_INVALID", kind)),
    };
    let sid = entity(state, collection, key)
        .and_then(|v| v[field].as_str())
        .ok_or_else(|| err("CONTRACT_OWNER_MISSING", key))?;
    owner_session(state, "session", sid)
}

fn refs(state: &Value, input: &Value) -> V2Result<Value> {
    if !input.is_null() && !input.is_array() {
        return Err(err("CONTRACT_REFERENCE_INVALID", "引用列表必须是数组"));
    }
    let mut result = Vec::new();
    for input in input.as_array().into_iter().flatten() {
        let key = input
            .as_str()
            .or_else(|| input["id"].as_str())
            .ok_or_else(|| err("CONTRACT_REFERENCE_INVALID", "缺少ID"))?;
        let resolved = [
            ("fact", "facts"),
            ("node", "nodes"),
            ("candidate", "candidates"),
            ("artifact", "artifacts"),
            ("source", "artifacts"),
            ("review", "reviews"),
            ("statement", "statements"),
            ("checkpoint", "proof_checkpoints"),
            ("assignment", "pending_assignments"),
            ("memory", "memories"),
            ("reuse", "memory_reuses"),
        ]
        .into_iter()
        .find_map(|(kind, collection)| {
            if input["kind"].as_str().is_some_and(|k| k != kind) {
                return None;
            }
            entity(state, collection, key).map(|v| (kind, v))
        })
        .ok_or_else(|| err("CONTRACT_REFERENCE_MISSING", key))?;
        let rev = resolved.1["revision"].as_u64().unwrap_or(1);
        if input["revision"].as_u64().is_some_and(|r| r != rev) {
            return Err(err("CONTRACT_REFERENCE_STALE", key));
        }
        let r = json!({"kind":resolved.0,"id":key,"revision":rev});
        if !result.contains(&r) {
            result.push(r);
        }
    }
    result.sort_by_key(Value::to_string);
    Ok(json!(result))
}

pub(super) fn ensure_contract(state: &mut Value, kind: &str, key: &str) -> V2Result<Value> {
    let s = owner_session(state, kind, key)?;
    let run = entity(state, "runs", s["run_id"].as_str().unwrap_or_default())
        .ok_or_else(|| err("CONTRACT_OWNER_MISSING", "运行不存在"))?;
    let collection = match kind {
        "task" => "tasks",
        "review" => "reviews",
        "background_job" => "background_jobs",
        _ => "sessions",
    };
    let owner = entity(state, collection, key).ok_or_else(|| err("CONTRACT_OWNER_MISSING", key))?;
    let role = s["role"].as_str().unwrap_or_default();
    let previous = array(state, "task_contracts")
        .iter()
        .rev()
        .find(|c| c["session_id"] == s["id"])
        .cloned();
    let expected = match role {
        "main" | "partner" => "proof_or_obstruction",
        "reviewer" => "verification_report",
        "advisor" => "advice",
        "memory" => "sourced_memory_entries",
        "display" => "display_summary",
        _ => return Err(err("CONTRACT_ROLE_INVALID", role)),
    };
    let objective = if role == "reviewer" {
        s["candidate_snapshot"]["claim"].as_str()
    } else {
        owner["focus"].as_str().or_else(|| s["focus"].as_str())
    }
    .unwrap_or("研究完整原题");
    let reviewer_input = if role == "reviewer" {
        let mut items = array(&s["candidate_snapshot"], "dependency_ids").to_vec();
        for id in array(&s["candidate_snapshot"], "memory_reuse_ids") {
            items.push(json!({"kind": "reuse", "id": id}));
        }
        json!(items)
    } else {
        Value::Null
    };
    let input = if kind == "background_job" {
        &owner["source_refs"]
    } else if role == "reviewer" {
        &reviewer_input
    } else if !owner["input_refs"].is_null() {
        &owner["input_refs"]
    } else {
        &s["assignment_context"]["context_refs"]
    };
    // Auxiliary jobs use their frozen source versions, not later project revisions.
    let mut frozen_sources = json!({});
    if kind == "background_job" {
        for item in array(owner, "source_snapshot") {
            if let Some(collection) = item["collection"].as_str() {
                push(&mut frozen_sources, collection, item["source"].clone());
            }
        }
    }
    let source_state: &Value = if kind == "background_job" {
        &frozen_sources
    } else {
        state
    };
    let mut missing = Vec::new();
    let frozen_review = previous.as_ref().filter(|c| {
        role == "reviewer" && c["snapshot_hash"] == digest(&s["candidate_snapshot"].to_string())
    });
    let inputs = if let Some(c) = frozen_review {
        missing = array(c, "unavailable_input_refs").to_vec();
        c["input_refs"].clone()
    } else if kind == "background_job" || role == "reviewer" {
        let mut inputs = Vec::new();
        for r in input.as_array().into_iter().flatten() {
            if role == "reviewer"
                && let Some(pin) = array(&s["candidate_snapshot"], "declared_premises")
                    .iter()
                    .find(|p| p["kind"] == "fact" && p["ref_id"] == *r && p["revision"].is_u64())
            {
                inputs.push(json!({"kind":"fact","id":r,"revision":pin["revision"]}));
                if r.as_str()
                    .and_then(|key| entity(state, "facts", key))
                    .is_none()
                {
                    missing.push(r.clone());
                }
                continue;
            }
            match refs(source_state, &json!([r])) {
                Ok(found) => inputs.extend(found.as_array().unwrap().iter().cloned()),
                Err(e) if e.code == "CONTRACT_REFERENCE_MISSING" => missing.push(r.clone()),
                Err(e) => return Err(e),
            }
        }
        inputs.sort_by_key(Value::to_string);
        inputs.dedup();
        json!(inputs)
    } else {
        refs(state, input)?
    };
    let content = json!({"owner_kind":kind,"owner_id":key,"session_id":s["id"],"run_id":run["id"],"role":role,"objective":objective,"problem_version":state["problem_version"],"problem_hash":digest(state["problem"].as_str().unwrap_or_default()),"assumption_refs":refs(state,&owner["assumption_refs"])?,"input_refs":inputs,"unavailable_input_refs":missing,"expected_output":expected,"control_epoch":run["control_epoch"],"session_control_epoch":s["control_epoch"],"assignment_epoch":s["assignment_epoch"],"task_epoch":if kind=="task"{owner["task_epoch"].clone()}else{Value::Null},"snapshot_hash":if role=="reviewer"{digest(&s["candidate_snapshot"].to_string())}else if kind=="background_job"{digest(&owner["source_snapshot"].to_string())}else{String::new()}});
    let hash = digest(&content.to_string());
    let contract = if let Some(old) = previous.as_ref().filter(|c| c["content_hash"] == hash) {
        old.clone()
    } else {
        let mut c = content;
        c["id"] = previous
            .as_ref()
            .map_or_else(|| json!(id()), |old| old["id"].clone());
        c["revision"] = json!(
            previous
                .as_ref()
                .and_then(|old| old["revision"].as_u64())
                .unwrap_or(0)
                + 1
        );
        c["content_hash"] = json!(hash);
        push(state, "task_contracts", c.clone());
        c
    };
    let reference = json!({"id":contract["id"],"revision":contract["revision"],"content_hash":contract["content_hash"]});
    entity_mut(state, "sessions", contract["session_id"].as_str().unwrap())?["task_contract_ref"] =
        reference.clone();
    entity_mut(state, collection, key)?["task_contract_ref"] = reference;
    Ok(contract)
}

pub(super) fn ensure_session_contract(state: &mut Value, sid: &str) -> V2Result<Value> {
    let s = entity(state, "sessions", sid).ok_or_else(|| err("CONTRACT_OWNER_MISSING", sid))?;
    let (kind, key) = if let Some(key) = s["review_id"].as_str() {
        ("review", key)
    } else if let Some(key) = s["background_job_id"].as_str() {
        ("background_job", key)
    } else if let Some(key) = s["task_id"].as_str() {
        ("task", key)
    } else {
        ("session", sid)
    };
    let key = key.to_owned();
    ensure_contract(state, kind, &key)
}

pub(super) fn validate_contract(state: &Value, c: &Value) -> V2Result<()> {
    let stored = array(state, "task_contracts")
        .iter()
        .rev()
        .find(|v| v["id"] == c["id"]);
    if stored != Some(c) {
        return Err(err("STALE_TASK_CONTRACT", "契约不是当前保存的版本"));
    }
    let s = owner_session(
        state,
        c["owner_kind"].as_str().unwrap_or_default(),
        c["owner_id"].as_str().unwrap_or_default(),
    )?;
    let run = entity(state, "runs", c["run_id"].as_str().unwrap_or_default());
    if s["id"] != c["session_id"]
        || s["role"] != c["role"]
        || state["problem_version"] != c["problem_version"]
        || run.is_none_or(|r| r["control_epoch"] != c["control_epoch"])
        || s["control_epoch"] != c["session_control_epoch"]
        || s["assignment_epoch"] != c["assignment_epoch"]
        || (c["owner_kind"] == "task"
            && (s["task_id"] != c["owner_id"]
                || entity(state, "tasks", c["owner_id"].as_str().unwrap_or_default()).is_none_or(
                    |t| {
                        t["task_epoch"] != c["task_epoch"]
                            || matches!(
                                t["state"].as_str(),
                                Some("cancelled" | "superseded" | "paused")
                            )
                    },
                )))
    {
        return Err(err("STALE_TASK_CONTRACT", "任务、题目或执行代际已改变"));
    }
    Ok(())
}
