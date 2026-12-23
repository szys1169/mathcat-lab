//! Pure action application, shared by normal commits and recovery.
use super::{execution_current, run_live};
use crate::research_v2::{
    V2Result, Value, action_policy, array, collaboration23, digest, enhancements, entity,
    entity_mut, err, evidence22, id, json, lab, now, proof_tree23, push, queue_review,
    refresh_result_states, revision, runtime_controls, validate_action_capture, whiteboard24,
};

pub(super) fn apply_one(
    state: &mut Value,
    p: &Value,
    action: &Value,
    index: usize,
) -> V2Result<Value> {
    let run = p["run_id"].as_str().unwrap_or_default();
    let sid = p["session_id"].as_str().unwrap_or_default();
    let epoch = p["epoch"].as_u64().unwrap_or(0);
    let output = &p["output"];
    validate_action_capture(state, run, sid, epoch, output)?;
    action_policy::authorize_session_action(state, sid, action)?;
    collaboration23::validate_source_commands(state, run, sid, action)?;
    let material = &p["materials"][index];
    if material["error"].is_object() {
        return Err(err(
            material["error"]["code"]
                .as_str()
                .unwrap_or("MATERIAL_MISSING"),
            material["error"]["message"]
                .as_str()
                .unwrap_or("输入文件冻结失败"),
        ));
    }
    if entity(state, "sessions", sid).is_some_and(|s| s["role"] == "main")
        && whiteboard24::organization(action)
    {
        return whiteboard24::execute_organization(
            state,
            run,
            sid,
            action,
            &p["model"].as_str().map(str::to_owned),
        );
    }
    if let Some(v) = crate::research_v2::problem24::apply_action(state, run, sid, action, output)? {
        return Ok(v);
    }
    if let Some(v) = lab::apply_action_at(
        state,
        run,
        sid,
        action,
        output,
        &p["model"].as_str().map(str::to_owned),
        &now(),
    )? {
        return Ok(v);
    }
    if let Some(v) = proof_tree23::apply_action(state, run, sid, action, output)? {
        return Ok(v);
    }
    if let Some(v) = evidence22::apply_action(state, run, sid, action)? {
        return Ok(v);
    }
    if let Some(v) = runtime_controls::feedback_action(state, run, sid, action)? {
        return Ok(v);
    }
    match action["type"].as_str().unwrap_or_default() {
        "record_finding" => proof_tree23::apply_frozen_finding(
            state,
            run,
            sid,
            &material["enriched"],
            &material["snapshot"],
        ),
        "submit_candidate" => submit_candidate(state, p, action, index),
        "message_partner" => enhancements::message_partner(state, action, sid, run),
        "continue_partner" | "close_partner" => {
            if action["type"] == "continue_partner" {
                lab::ensure_partner_capacity(state, run, Some(sid))?;
            }
            let s = entity_mut(state, "sessions", sid)?;
            s["state"] = json!(if action["type"] == "close_partner" {
                "closed"
            } else {
                "idle"
            });
            revision(s);
            Ok(s.clone())
        }
        "command_response" => collaboration23::command_response(state, run, sid, action, output),
        "wait_for_user" => collaboration23::register_question(state, run, sid, action, output),
        "finish" if action["reason"] == "unresolved" => {
            if entity(state, "sessions", sid).is_some_and(|s| s["role"] == "main")
                && entity(state, "runs", run)
                    .is_some_and(|r| r["limits"]["allow_early_unresolved"] == true)
            {
                Ok(json!({"finish_requested":"unresolved","summary":action["summary"]}))
            } else {
                push(
                    state,
                    "memories",
                    json!({"id":id(),"run_id":run,"kind":"continuation","text":"当前未解决不自动结束运行。保留卡点并继续有价值的数学工作。","problem_version":state["problem_version"],"created_at":now()}),
                );
                Ok(Value::Null)
            }
        }
        _ => Err(err(
            "CONTROL_INVALID",
            format!("未知控制动作：{}", action["type"]),
        )),
    }
}

fn submit_candidate(state: &mut Value, p: &Value, action: &Value, index: usize) -> V2Result<Value> {
    let run_id = p["run_id"].as_str().unwrap_or_default();
    let session_id = p["session_id"].as_str().unwrap_or_default();
    let epoch = p["epoch"].as_u64().unwrap_or(0);
    let artifact = &p["output"];
    let proof_artifact = &p["materials"][index]["proof_artifact"];

    validate_action_capture(state, run_id, session_id, epoch, artifact)?;
    let run = entity(state, "runs", run_id).ok_or_else(|| err("NOT_FOUND", "运行不存在"))?;
    if !run_live(run) || run["control_epoch"] != epoch {
        return Ok(Value::Null);
    }
    let premise_check = evidence22::submission_premises(state, action, session_id)?;
    if premise_check["ready"] != true {
        return Ok(premise_check);
    }
    let declared_premises = premise_check["declared_premises"].clone();
    let mathematical_scope = proof_tree23::candidate_metadata(state, action, session_id)?;
    let dependencies = action
        .get("dependency_ids")
        .or_else(|| action.get("dependencies"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    if dependencies
        .as_array()
        .is_none_or(|items| items.iter().any(|item| !item.is_string()))
    {
        return Err(err(
            "CONTROL_INVALID",
            "dependency_ids 必须是已有事实 ID 的字符串数组",
        ));
    }
    let sources = action
        .get("source_artifact_ids")
        .cloned()
        .unwrap_or_else(|| json!([]));
    if sources.as_array().is_none_or(|v| {
        v.iter()
            .any(|id| !id.is_string() || !array(state, "artifacts").iter().any(|a| a["id"] == *id))
    }) {
        return Err(err(
            "MATERIAL_MISSING",
            "引用材料必须是本项目已有artifact ID",
        ));
    }
    let claim = action["exact_statement"]
        .as_str()
        .or_else(|| action["claim"].as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| err("INVALID_CANDIDATE", "候选陈述不能为空"))?;
    let snapshot_hash=digest(&json!({"claim":claim,"proof":proof_artifact["sha256"],"problem_version":state["problem_version"],"dependency_ids":dependencies,"source_artifact_ids":sources,"declared_premises":declared_premises,"mathematical_scope":mathematical_scope}).to_string());
    if let Some(old) = array(state, "candidates")
        .iter()
        .find(|c| {
            c["run_id"] == run_id
                && c["control_epoch"] == epoch
                && c["snapshot_hash"] == snapshot_hash
                && c["author_session_id"] == session_id
        })
        .cloned()
    {
        let candidate = entity_mut(state, "candidates", old["id"].as_str().unwrap_or_default())?;
        if action["covers_goal"].is_boolean() {
            candidate["covers_goal"] = action["covers_goal"].clone();
        }
        if action["continue_while_reviewing"].is_boolean() {
            candidate["continue_while_reviewing"] = action["continue_while_reviewing"].clone();
        }
        revision(candidate);
        let candidate = candidate.clone();
        queue_review(
            state,
            &candidate,
            if old["covers_goal"] != true && candidate["covers_goal"] == true {
                "goal_coverage_update"
            } else {
                "candidate_resubmission"
            },
        )?;
        return Ok(candidate);
    }
    let candidate_id = id();
    let previous = if let Some(repair) = action["repair_of"].as_str() {
        let old = entity(state, "candidates", repair)
            .ok_or_else(|| err("INVALID_CANDIDATE", "repair_of 指向不存在的候选"))?;
        if old["run_id"] != run_id
            || old["author_session_id"] != session_id
            || old["problem_version"] != state["problem_version"]
        {
            return Err(err(
                "INVALID_CANDIDATE",
                "修订候选必须属于同一作者、题目版本和运行",
            ));
        }
        Some(old)
    } else {
        array(state, "candidates").iter().rev().find(|old| {
            old["run_id"] == run_id
                && old["author_session_id"] == session_id
                && old["problem_version"] == state["problem_version"]
                && old["claim"] == claim
        })
    };
    let lineage = previous.map_or_else(
        || json!(candidate_id),
        |old| old.get("lineage_id").unwrap_or(&old["id"]).clone(),
    );
    let route_id =
        entity(state, "sessions", session_id).map_or(Value::Null, |s| s["route_id"].clone());
    let candidate = json!({"id":candidate_id,"route_id":route_id,"lineage_id":lineage,"repair_of":previous.map(|old|old["id"].clone()),"run_id":run_id,"author_session_id":session_id,"problem_version":state["problem_version"],"control_epoch":epoch,"claim":claim,"exact_statement":claim,"math_node_ref":mathematical_scope["math_node_ref"],"goal_refs":mathematical_scope["goal_refs"],"problem_context":mathematical_scope["problem_context"],"declared_premises":declared_premises,"proof_artifact_id":proof_artifact["id"],"snapshot_hash":snapshot_hash,"status":"submitted","covers_goal":action["covers_goal"]==true,"continue_while_reviewing":action["continue_while_reviewing"]==true,"dependency_ids":dependencies,"source_artifact_ids":sources,"verification_engine":"rethlas-adapted/2.2.0","revision":1,"created_at":now()});
    push(state, "candidates", candidate.clone());
    proof_tree23::record_candidate(state, &candidate)?;
    queue_review(state, &candidate, "candidate_submission")?;
    Ok(candidate)
}

pub(super) fn apply_review(state: &mut Value, p: &Value, control: &Value) -> V2Result<Value> {
    let run_id = p["run_id"].as_str().unwrap_or_default();
    let session_id = p["session_id"].as_str().unwrap_or_default();
    let artifact = &p["output"];
    let receipt = &p["review_report_artifact"];

    action_policy::authorize_session_action(
        state,
        session_id,
        &json!({"type":"verification_report"}),
    )?;
    if !artifact["execution_capture"].is_null()
        && !lab::execution_valid(state, session_id, &artifact["execution_capture"])
    {
        return Ok(json!({"stale":true}));
    }
    let session = entity(state, "sessions", session_id)
        .cloned()
        .ok_or_else(|| err("NOT_FOUND", "审查会话不存在"))?;
    if !execution_current(
        state,
        run_id,
        session["control_epoch"].as_u64().unwrap_or(0),
        session_id,
        None,
    ) || session["problem_version"] != state["problem_version"]
    {
        return Ok(json!({"stale":true}));
    }
    let candidate_id = session["candidate_id"].as_str().unwrap_or_default();
    let report = control.get("review").cloned().unwrap_or(Value::Null);
    let verdict = report["verdict"]
        .as_str()
        .filter(|v| ["accepted", "changes_requested", "rejected", "inconclusive"].contains(v))
        .unwrap_or("inconclusive");
    let review_id = session["review_id"].as_str().unwrap_or_default();
    let review = entity_mut(state, "reviews", review_id)?;
    review["state"] = json!("completed");
    review["verdict"] = json!(verdict);
    review["issues"] = report
        .get("issues")
        .cloned()
        .unwrap_or_else(|| json!(["审查未提供完整结构化回执"]));
    review["goal_coverage"] = json!(
        report["goal_coverage"] == true && session["candidate_snapshot"]["covers_goal"] == true
    );
    review["artifact_id"] = artifact["id"].clone();
    review["report_artifact_id"] = receipt["id"].clone();
    review["report_validated"] = report["report_validated"].clone();
    review["engine"] = report["engine"].clone();
    review["raw_verification"] = control["raw_verification"].clone();
    revision(review);
    let candidate = entity_mut(state, "candidates", candidate_id)?;
    if verdict != "accepted" {
        candidate["status"] = json!(if verdict == "rejected" {
            "rejected"
        } else {
            "changes_requested"
        });
    }
    if matches!(verdict, "rejected" | "changes_requested") {
        enhancements::invalidate_candidate_facts(state, candidate_id);
        refresh_result_states(state);
    }
    let candidate = entity(state, "candidates", candidate_id)
        .cloned()
        .unwrap_or(Value::Null);
    let author_id = candidate["author_session_id"].as_str().unwrap_or_default();
    if let Ok(author) = entity_mut(state, "sessions", author_id) {
        author["pending_followup"] = json!(true);
        if author["state"] == "waiting" {
            author["state"] = json!("idle");
        }
    }
    push(
        state,
        "messages",
        json!({"id":id(),"run_id":run_id,"recipient_session_id":author_id,"target_role":if entity(state,"sessions",author_id).is_some_and(|s|s["role"]=="main"){json!("main")}else{Value::Null},"kind":"review_result","priority":"normal","state":"queued","candidate_id":candidate_id,"body":report,"artifact_id":artifact["id"],"problem_version":state["problem_version"],"created_at":now()}),
    );
    for waiting in state["sessions"].as_array_mut().into_iter().flatten() {
        if waiting["run_id"] == run_id
            && waiting["conditional_wait"] == true
            && waiting["state"] == "waiting"
        {
            waiting["state"] = json!("idle");
            waiting["conditional_wait"] = json!(false);
        }
    }
    evidence22::notify_withdrawals(state);
    Ok(
        json!({"candidate_id":candidate_id,"verdict":verdict,"goal_coverage":report["goal_coverage"]==true && session["candidate_snapshot"]["covers_goal"]==true}),
    )
}
