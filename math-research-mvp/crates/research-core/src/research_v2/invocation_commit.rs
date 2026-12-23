//! Recoverable, host-owned output processing. No model calls are made here.
use super::{
    V2Result, V2Service, Value, action_policy, array, collaboration23, digest, entity, entity_mut,
    err, evidence22, id, invocation_actions, invocation_materials, json, lab, loop_control, now,
    push, revision, role_context, run_live, validate_action_capture, whiteboard24,
};

/// Preserve invalid items at their original indices as non-executable evidence.
pub(super) fn freeze_control(raw: &Value) -> Value {
    if !raw.is_object()
        || (!raw["actions"].is_null() && !raw["actions"].is_array())
        || array(raw, "actions").len() > 64
    {
        return json!({"actions":[],"protocol_error":"控制对象需要最多64项 actions 数组","invalid_control":raw});
    }
    let mut control = raw.clone();
    if let Some(actions) = control["actions"].as_array_mut() {
        for item in actions {
            match action_policy::canonical_control(&json!({"actions":[item.clone()]})) {
                Ok(value) => *item = value["actions"][0].clone(),
                Err(e) => {
                    *item = json!({"type":"invalid_control_action","original_action":item.clone(),"protocol_error":e.message});
                }
            }
        }
    }
    control
}

#[allow(clippy::similar_names)] // Persisted protocol uses the term stale alongside state.
pub(super) fn apply_saved_output(state: &mut Value, envelope: &Value) -> V2Result<Value> {
    let key = envelope["id"]
        .as_str()
        .ok_or_else(|| err("INVALID_OUTPUT", "缺少调用ID"))?;
    let saved = entity(state, "invocation_records", key)
        .cloned()
        .ok_or_else(|| err("OUTPUT_NOT_SAVED", "输出尚未保存"))?;
    if saved["payload"] != envelope["payload"]
        || saved["payload_sha256"] != digest(&saved["payload"].to_string())
    {
        return Err(err("ACTION_PAYLOAD_CONFLICT", "保存输出被改写"));
    }
    if matches!(saved["status"].as_str(), Some("committed" | "stale")) {
        return Ok(saved["result"].clone());
    }
    if saved["status"] != "output_saved" {
        return Err(err("OUTPUT_NOT_SAVED", "调用没有完整输出"));
    }
    let p = &saved["payload"];
    let output = &p["output"];
    let control = &p["control"];
    let sid = p["session_id"].as_str().unwrap_or_default();
    let run = p["run_id"].as_str().unwrap_or_default();
    let epoch = p["epoch"].as_u64().unwrap_or(0);
    let identities = action_policy::bind_output(state, sid, output, control)?;
    let mut error = validate_action_capture(state, run, sid, epoch, output).err();
    if error.is_none()
        && entity(state, "sessions", sid).is_some_and(|s| {
            s["current_invocation_id"].is_string() && s["current_invocation_id"] != key
        })
    {
        error = Some(err("STALE_INVOCATION", "调用已被新的执行取代"));
    }
    let stale = error.is_some();
    if error.is_none() && !control["protocol_error"].is_null() {
        error = Some(err("CONTROL_INVALID", "模型输出控制协议无效"));
    }
    let mut metadata = control.clone();
    metadata["actions"] = json!([]);
    if error.is_none() {
        error = action_policy::authorize_control(state, sid, &metadata).err();
    }
    if !stale && p["actions_only"] != true {
        record_output(state, p, key)?;
    }
    let base = state.clone();
    let mut errors = Vec::new();
    let mut deferred = Vec::new();
    let mut cancel = Vec::new();
    let mut finish = Value::Null;
    let gated = entity(state, "runs", run).is_some_and(|r| r["mode"] == "collaborative")
        && entity(state, "sessions", sid).is_some_and(|s| s["role"] == "main");
    for (index, action) in array(control, "actions").iter().enumerate() {
        let receipt_id = identities["actions"][index]["id"].as_str().unwrap();
        if action_policy::find_receipt(state, sid, output, index, action, receipt_id)?
            .is_some_and(|r| r["status"] == "applied")
        {
            continue;
        }
        if error.is_none() && gated && whiteboard24::organization(action) {
            continue;
        }
        let before = state.clone();
        let mut trial = state.clone();
        let result = if let Some(e) = &error {
            Err(err(&e.code, &e.message))
        } else {
            validate_base_refs(&base, action)
                .and_then(|()| invocation_actions::apply_one(&mut trial, p, action, index))
        };
        let (status, value, failure) = match result {
            Ok(v) if v["ready"] == false => {
                *state = trial;
                let code = if v["blocked"] == true {
                    "PREMISE_MATERIAL_BLOCKED"
                } else {
                    "PREMISE_READ_REQUIRED"
                };
                deferred.push(json!({"code":code,"message":v.to_string()}));
                ("deferred", v, Some(json!({"code":code})))
            }
            Ok(v) => {
                *state = trial;
                if v["finish_requested"].is_string() {
                    finish = v.clone();
                }
                if let Some(ids) = v["cancel_session_ids"].as_array() {
                    cancel.extend(ids.iter().cloned());
                }
                ("applied", v, None)
            }
            Err(e) => {
                let failure = json!({"code":e.code,"message":e.message});
                errors.push(failure.clone());
                ("rejected", Value::Null, Some(failure))
            }
        };
        let receipt = json!({"id":receipt_id,"invocation_id":key,"run_id":run,"session_id":sid,"request_hash":digest(&action.to_string()),"action":action,"output_artifact_id":output["id"],"status":status,"error":failure,"result":value,"source_command_ids":action["source_command_ids"].as_array().cloned().unwrap_or_default(),"result_refs":if status=="applied"{json!(collaboration23::result_refs(&before,state,&value))}else{json!([])},"created_at":now()});
        if let Ok(old) = entity_mut(state, "action_receipts", receipt_id) {
            *old = receipt;
        } else {
            push(state, "action_receipts", receipt);
        }
    }
    let has_organization = gated
        && array(control, "actions")
            .iter()
            .any(whiteboard24::organization);
    let mut organization_staged = false;
    if error.is_none() && has_organization {
        let mut trial = state.clone();
        match whiteboard24::stage(
            &mut trial,
            run,
            sid,
            control,
            output,
            &p["model"].as_str().map(str::to_owned),
        ) {
            Ok(staged) => {
                *state = trial;
                organization_staged = staged;
            }
            Err(e) => {
                let failure = json!({"code":e.code,"message":e.message});
                errors.push(failure.clone());
                for (index, action) in array(control, "actions")
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| whiteboard24::organization(a))
                {
                    push(
                        state,
                        "action_receipts",
                        json!({"id":identities["actions"][index]["id"],"invocation_id":key,"session_id":sid,"run_id":run,"action":action,"request_hash":digest(&action.to_string()),"output_artifact_id":output["id"],"status":"rejected","error":failure,"created_at":now()}),
                    );
                }
            }
        }
    }
    if error.is_none() && !errors.is_empty() {
        error = Some(err("ACTION_REJECTED", serde_json::to_string(&errors)?));
    }
    if error.is_none() && !deferred.is_empty() {
        let code = if deferred
            .iter()
            .any(|v| v["code"] == "PREMISE_MATERIAL_BLOCKED")
        {
            "PREMISE_MATERIAL_BLOCKED"
        } else {
            "PREMISE_READ_REQUIRED"
        };
        error = Some(err(code, serde_json::to_string(&deferred)?));
    }
    if let Some(u) = state["usage"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .find(|u| u["id"] == key)
    {
        u["state"] = json!("succeeded");
        u["ended_at"] = json!(now());
        for field in [
            "input_tokens",
            "output_tokens",
            "cached_input_tokens",
            "reasoning_artifact_id",
            "reasoning_sha256",
            "reasoning_segments",
            "tool_trace_entries",
            "reasoning_truncated",
        ] {
            if let Some(value) = p["backend_receipt"].get(field) {
                u[field] = value.clone();
            } else if field.ends_with("_tokens") {
                u[field] = Value::Null;
            }
        }
    }
    if p["actions_only"] != true {
        if stale {
            super::memory_delivery::confirm_historical_memory_delivery(
                state,
                key,
                &p["backend_receipt"],
            );
        } else {
            super::memory_delivery::confirm_memory_delivery(state, key)?;
        }
    }
    if !stale && p["actions_only"] != true {
        if error.is_none() {
            let mut phase = state.clone();
            let completion = (|| -> V2Result<Value> {
                if p["prepared"]["session"]["role"] == "reviewer" {
                    invocation_actions::apply_review(&mut phase, p, &p["review_control"])
                } else {
                    if !control["checkpoint"].is_null() {
                        lab::checkpoint_at(
                            &mut phase,
                            sid,
                            &control["checkpoint"],
                            output,
                            &now(),
                        )?;
                    }
                    if !organization_staged
                        && let Some(r) =
                            entity(&phase, "runs", run).filter(|r| r["state"] == "running")
                    {
                        let _ = r;
                        whiteboard24::stage(
                            &mut phase,
                            run,
                            sid,
                            control,
                            output,
                            &p["model"].as_str().map(str::to_owned),
                        )?;
                    }
                    lab::after_turn_at(&mut phase, run, sid, control, output, &now())
                }
            })();
            match completion {
                Ok(v) => {
                    *state = phase;
                    if let Some(ids) = v["cancel_session_ids"].as_array() {
                        cancel.extend(ids.iter().cloned());
                    }
                    if let Err(e) = whiteboard24::after_turn(state, run, sid) {
                        error = Some(e);
                    }
                }
                Err(e) => error = Some(e),
            }
        }
        if let Some(e) = &error {
            lab::fail_turn_at(state, sid, &e.code, &now())?;
            let failure = loop_control::postprocess_committed_failure(
                state,
                sid,
                &e.code,
                &e.message,
                organization_staged,
            )?;
            if failure["fault"] == true && failure["main"] == true {
                let r = entity_mut(state, "runs", run)?;
                r["state"] = json!("stopping");
                r["requested_stop_reason"] = json!("environment_error");
            }
            if organization_staged {
                whiteboard24::after_turn(state, run, sid)?;
            }
        } else {
            let previous =
                entity(state, "sessions", sid).map_or(Value::Null, |s| s["last_error"].clone());
            loop_control::complete_turn(state, sid, &previous, output)?;
        }
        let s = entity_mut(state, "sessions", sid)?;
        s["invocation_in_flight"] = json!(false);
        if error.is_none() {
            s["control_failures"] = json!(0);
        }
        evidence22::notify_withdrawals(state);
    } else if !stale && error.is_none() {
        let mut trial = state.clone();
        match whiteboard24::stage(
            &mut trial,
            run,
            sid,
            control,
            output,
            &p["model"].as_str().map(str::to_owned),
        ) {
            Ok(_) => *state = trial,
            Err(e) => error = Some(e),
        }
    }
    if stale && entity(state, "sessions", sid).is_some_and(|s| s["current_invocation_id"] == key) {
        entity_mut(state, "sessions", sid)?["invocation_in_flight"] = json!(false);
        if !super::project_control::settle_interrupted(state, sid)? {
            lab::fail_turn_at(state, sid, "CANCELLED", &now())?;
            loop_control::fail_review(state, sid, "CANCELLED");
        }
    }
    let cancel_targets:Vec<Value>=cancel.iter().filter_map(|v|v.as_str()).filter_map(|sid|entity(state,"sessions",sid)).map(|s|json!({"session_id":s["id"],"invocation_id":s["current_invocation_id"],"control_epoch":s["control_epoch"]})).collect();
    let receipt = &p["backend_receipt"];
    if p["actions_only"] != true
        && !entity(state, "usage", key).is_some_and(|usage| usage["dispatch_started"] == false)
        && let Some(artifact_id) = receipt["reasoning_artifact_id"].as_str()
    {
        let artifact = entity(state, "artifacts", artifact_id)
            .filter(|artifact| artifact["sha256"] == receipt["reasoning_sha256"])
            .ok_or_else(|| err("ARTIFACT_NOT_FOUND", "推理产物引用无法验证。"))?;
        let trace = json!({
            "invocation_id":key, "run_id":run, "session_id":sid, "role":p["prepared"]["session"]["role"],
            "artifact_id":artifact_id, "sha256":artifact["sha256"],"segments":receipt["reasoning_segments"],
            "tool_entries":receipt["tool_trace_entries"],"truncated":receipt["reasoning_truncated"],
            "created_at":output["created_at"], "stale":stale
        });
        push(state, "reasoning_traces", trace);
    }
    let result = json!({"invocation_id":key,"stale":stale,"cancel_session_ids":cancel,"cancel_targets":cancel_targets,"finish":finish,"error":error.as_ref().map(|e|json!({"code":e.code,"message":e.message}))});
    let record = entity_mut(state, "invocation_records", key)?;
    record["status"] = json!(if stale { "stale" } else { "committed" });
    record["result"] = result.clone();
    record["committed_at"] = json!(now());
    Ok(result)
}

fn validate_base_refs(state: &Value, action: &Value) -> V2Result<()> {
    for input in array(action, "proposed_dependency_refs") {
        super::proof_tree23::resolve_ref(state, input)?;
    }
    for field in ["math_node_ref", "parent_goal_ref", "from", "to"] {
        if action[field].is_object() {
            super::proof_tree23::resolve_ref(state, &action[field])?;
        }
    }
    for goal in array(action, "goal_refs") {
        if goal["ref"].is_object() {
            super::proof_tree23::resolve_ref(state, &goal["ref"])?;
        }
    }
    for field in [
        "dependency_ids",
        "dependencies",
        "source_artifact_ids",
        "context_refs",
        "premise_ids",
        "goal_refs",
        "declared_premises",
    ] {
        for r in array(action, field) {
            let Some(key) = r
                .as_str()
                .or_else(|| r["ref_id"].as_str())
                .or_else(|| r["id"].as_str())
            else {
                continue;
            };
            if ![
                "facts",
                "artifacts",
                "nodes",
                "candidates",
                "reviews",
                "statements",
            ]
            .iter()
            .any(|c| entity(state, c, key).is_some())
            {
                return Err(err(
                    "MATERIAL_MISSING",
                    format!("前提 {key} 必须在本批动作之前存在；不能引用临时对象"),
                ));
            }
        }
    }
    Ok(())
}

fn record_output(state: &mut Value, p: &Value, key: &str) -> V2Result<()> {
    super::scheduler::confirm_supplied(state, p["session_id"].as_str().unwrap_or_default(), key);
    let prepared = &p["prepared"];
    let sid = p["session_id"].as_str().unwrap_or_default();
    let run = p["run_id"].as_str().unwrap_or_default();
    let output = &p["output"];
    evidence22::record_supplied(state, prepared, key);
    role_context::record_delivery(
        state,
        prepared,
        p["backend_receipt"]["native_session_id"].as_str(),
    )?;
    let s = entity_mut(state, "sessions", sid)?;
    s["native_session_id"] = p["backend_receipt"]["native_session_id"].clone();
    s["last_output_artifact_id"] = output["id"].clone();
    s["turns_completed"] = json!(s["turns_completed"].as_u64().unwrap_or(0) + 1);
    loop_control::mark_memories_supplied(s, prepared);
    super::memory_delivery::settle_session_after_output(state, sid)?;
    let role = prepared["session"]["role"].as_str().unwrap_or_default();
    for task in state["tasks"].as_array_mut().into_iter().flatten() {
        if task["owner_session_id"] == sid && task["state"] == "running" {
            task["state"] = json!(if role == "partner" {
                "queued"
            } else {
                "completed"
            });
            revision(task);
        }
    }
    if !array(state, "memories")
        .iter()
        .any(|m| m["invocation_id"] == key)
    {
        let body = p["backend_receipt"]["text"].clone();
        let version = prepared["session"]["problem_version"].clone();
        push(
            state,
            "nodes",
            json!({"id":id(),"invocation_id":key,"node_type":"note","title":"研究进展","body":body,"body_artifact_id":output["id"],"problem_version":version,"work_state":"done","assurance":"unreviewed","validity":"current","revision":1,"author":sid,"created_at":now()}),
        );
        push(
            state,
            "memories",
            json!({"id":id(),"invocation_id":key,"run_id":run,"session_id":sid,"problem_version":version,"kind":prepared["session"]["role"],"text":body,"artifact_id":output["id"],"created_at":now()}),
        );
        if prepared["session"]["role"] == "partner" {
            push(
                state,
                "messages",
                json!({"id":id(),"invocation_id":key,"run_id":run,"sender_session_id":sid,"target_role":"main","kind":"partner_output_ready","priority":"normal","state":"queued","body":{"text":body,"artifact_id":output["id"],"task_id":prepared["lab"]["task_id"],"assignment_epoch":prepared["lab"]["assignment_epoch"]},"evidence_refs":[output["id"]],"trust":"unreviewed","problem_version":version,"created_at":now()}),
            );
        }
    }
    Ok(())
}

pub(super) async fn recover_saved_outputs(service: &V2Service, project: &str) -> V2Result<()> {
    let state = service.store.read(project).await?;
    for e in super::array(&state, "invocation_records") {
        if (e["status"] == "output_saved"
            || (e["status"] == "committed" && e["effects_done"] != true))
            && let Err(error) = commit(service, project, e).await
        {
            // Keep the saved evidence intact, isolate the affected run and
            // allow startup/recovery of independent projects to continue.
            service
                .store
                .mutate(project, "invocation.recovery_blocked", None, |s| {
                    entity_mut(
                        s,
                        "invocation_records",
                        e["id"].as_str().unwrap_or_default(),
                    )?["recovery_error"] = json!({"code":error.code,"message":error.message});
                    if let Ok(run) = entity_mut(
                        s,
                        "runs",
                        e["payload"]["run_id"].as_str().unwrap_or_default(),
                    ) {
                        if matches!(run["state"].as_str(), Some("running" | "waiting_human")) {
                            run["state"] = json!("pausing");
                        }
                        run["recovery_warning"] =
                            json!("已保存输出的本地提交尚未完成；请修复材料或存储错误后恢复。");
                    }
                    Ok(json!({"invocation_id":e["id"],"code":error.code}))
                })
                .await?;
        }
    }
    Ok(())
}

pub(super) async fn save(
    service: &V2Service,
    project: &str,
    key: &str,
    p: Value,
) -> V2Result<Value> {
    let e = json!({"id":key,"status":"output_saved","payload_sha256":digest(&p.to_string()),"payload":p});
    service
        .store
        .mutate(project, "invocation.output_saved", None, |s| {
            if let Some(old) = entity(s, "invocation_records", key) {
                if old["payload_sha256"] != e["payload_sha256"] {
                    return Err(err("ACTION_PAYLOAD_CONFLICT", "调用已有不同保存输出"));
                }
                return Ok(json!({"invocation_id":key,"status":old["status"]}));
            }
            action_policy::bind_output(
                s,
                e["payload"]["session_id"].as_str().unwrap_or_default(),
                &e["payload"]["output"],
                &e["payload"]["control"],
            )?;
            push(s, "invocation_records", e.clone());
            if let Ok(u) = entity_mut(s, "usage", key) {
                u["state"] = json!("output_saved");
            }
            Ok(json!({"invocation_id":key,"status":"output_saved"}))
        })
        .await?;
    let state = service.store.read(project).await?;
    entity(&state, "invocation_records", key)
        .cloned()
        .ok_or_else(|| err("OUTPUT_NOT_SAVED", "保存输出不存在"))
}

pub(super) async fn commit(service: &V2Service, project: &str, e: &Value) -> V2Result<Value> {
    let state = service.store.read(project).await?;
    if let Some(saved) = entity(
        &state,
        "invocation_records",
        e["id"].as_str().unwrap_or_default(),
    ) && matches!(saved["status"].as_str(), Some("committed" | "stale"))
        && (saved["effects_done"] == true || saved["status"] == "stale")
    {
        if saved["payload"] != e["payload"] {
            return Err(err("ACTION_PAYLOAD_CONFLICT", "保存输出被改写"));
        }
        return Ok(saved["result"].clone());
    }
    invocation_materials::verify(service, project, &e["payload"]).await?;
    // Capture token handles before committing the cancellation request. Never
    // look up tokens by session ID after commit: that slot may hold a new call.
    let tokens = service.turns.lock().await.clone();
    let first_commit = entity(
        &state,
        "invocation_records",
        e["id"].as_str().unwrap_or_default(),
    )
    .is_some_and(|v| v["status"] == "output_saved");
    let result = service
        .store
        .mutate(project, "invocation.committed", None, |s| {
            apply_saved_output(s, e)
        })
        .await?;
    if first_commit {
        for target in array(&result, "cancel_targets") {
            let sid = target["session_id"].as_str().unwrap_or_default();
            if entity(&state, "sessions", sid)
                .is_some_and(|s| s["current_invocation_id"] == target["invocation_id"])
                && let Some(token) = tokens.get(sid)
            {
                token.cancel();
            }
        }
    }
    if result["stale"] != true {
        finish_effects(service, project, e, &result).await?;
    }
    Ok(result)
}

async fn finish_effects(
    service: &V2Service,
    project: &str,
    e: &Value,
    result: &Value,
) -> V2Result<()> {
    let current = service.store.read(project).await?;
    if entity(
        &current,
        "invocation_records",
        e["id"].as_str().unwrap_or_default(),
    )
    .is_some_and(|r| r["effects_done"] == true)
    {
        return Ok(());
    }
    let p = &e["payload"];
    let run = p["run_id"].as_str().unwrap_or_default();
    let sid = p["session_id"].as_str().unwrap_or_default();
    if p["prepared"]["session"]["role"] == "reviewer"
        && p["review_control"]["review"]["verdict"] == "accepted"
        && result["error"].is_null()
        && entity(&current, "runs", run).is_some_and(|r| {
            matches!(r["state"].as_str(), Some("pausing" | "paused"))
                && r["control_epoch"] == p["epoch"]
                && super::remaining(r) > 0
        })
    {
        return Err(err(
            "OUTPUT_EFFECTS_PENDING",
            "事实准入等待运行恢复，不能将待重试步骤标为完成",
        ));
    }
    if p["actions_only"] != true
        && p["prepared"]["session"]["role"] == "reviewer"
        && result["error"].is_null()
        && entity(&current, "runs", run).is_some_and(run_live)
    {
        service
            .finish_review(project, run, sid, &p["review_control"], &p["output"])
            .await?;
    }
    if result["finish"]["finish_requested"].is_string()
        && entity(&current, "runs", run).is_some_and(run_live)
    {
        service
            .finish(
                project,
                run,
                "unresolved",
                result["finish"]["summary"].as_str().map(str::to_owned),
            )
            .await?;
    }
    for m in array(p, "materials") {
        if let Some(a) = m["proof_artifact"]["id"].as_str() {
            service
                .store
                .export_artifact(project, a, "研究记录", &format!("候选证明-{a}.md"))
                .await?;
        }
    }
    if p["control"]["checkpoint"].is_object() {
        let artifact = p["output"]["id"].as_str().unwrap_or_default();
        service
            .store
            .export_artifact(
                project,
                artifact,
                "研究记录",
                &format!("交接草稿-{artifact}.md"),
            )
            .await?;
    }
    service
        .store
        .mutate(project, "invocation.effects_completed", None, |s| {
            entity_mut(
                s,
                "invocation_records",
                e["id"].as_str().unwrap_or_default(),
            )?["effects_done"] = json!(true);
            Ok(Value::Null)
        })
        .await?;
    Ok(())
}

#[cfg(test)]
#[path = "invocation_commit_tests.rs"]
mod tests;
