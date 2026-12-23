//! Host action permissions and immutable output identities.
use super::{V2Result, Value, array, digest, entity, err, json, push};

pub(super) fn action_type(action: &Value) -> V2Result<&str> {
    if action["type"].is_string()
        && action["action"].is_string()
        && action["type"] != action["action"]
    {
        return Err(err("CONTROL_INVALID", "type 与 action 别名冲突"));
    }
    action["type"]
        .as_str()
        .or_else(|| action["action"].as_str())
        .ok_or_else(|| err("CONTROL_INVALID", "动作缺少 type"))
}

pub(super) fn authorize_action(
    _state: &Value,
    role: &str,
    task_kind: &str,
    action: &Value,
) -> V2Result<()> {
    let kind = action_type(action)?;
    let expected = match role {
        "main" | "partner" => "research",
        "reviewer" => "review",
        "advisor" | "memory" | "display" => role,
        _ => return Err(err("INVALID_ROLE", "未知宿主角色")),
    };
    if task_kind != expected {
        return Err(err("INVALID_ROLE", "角色与任务类型不匹配"));
    }
    let allowed = match kind {
        "register_experiment"
        | "submit_memory_reuse"
        | "submit_candidate"
        | "record_finding"
        | "record_relation"
        | "record_open_question"
        | "resolve_open_question"
        | "record_route_outcome"
        | "register_route"
        | "set_route"
        | "set_conditional_premises"
        | "send_feedback"
        | "finish"
        | "checkpoint"
        | "message_receipts" => matches!(role, "main" | "partner"),
        "request_partner"
        | "assign_partner"
        | "withdraw_assignment"
        | "stop_partner"
        | "request_advisor"
        | "set_focus"
        | "frame_problem"
        | "record_goal"
        | "command_response"
        | "wait_for_user"
        | "message_partner"
        | "phase_result" => role == "main",
        "continue_partner" | "close_partner" | "partner_continuation" => role == "partner",
        "verification_report" => role == "reviewer",
        "request_memory" => matches!(role, "main" | "partner" | "advisor" | "memory" | "display"),
        "propose_memory_experience" => role == "memory",
        "background_result" => matches!(role, "advisor" | "memory" | "display"),
        _ => {
            return Err(err(
                "CONTROL_INVALID",
                format!("未知或禁止的模型动作：{kind}"),
            ));
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(err(
            if matches!(role, "advisor" | "memory" | "display") {
                "LAB_ROLE_FORBIDDEN"
            } else if matches!(kind, "record_goal" | "record_relation" | "record_finding") {
                "ROLE_DENIED"
            } else {
                "INVALID_ROLE"
            },
            format!("宿主角色 {role} 无权执行 {kind}"),
        ))
    }
}

pub(super) fn authorize_session_action(state: &Value, sid: &str, action: &Value) -> V2Result<()> {
    let s = entity(state, "sessions", sid).ok_or_else(|| err("NOT_FOUND", "会话不存在"))?;
    let role = s["role"].as_str().unwrap_or_default();
    let kind = match role {
        "main" | "partner" => s["task_id"]
            .as_str()
            .and_then(|id| entity(state, "tasks", id))
            .and_then(|t| t["kind"].as_str())
            .unwrap_or("research"),
        "reviewer" => "review",
        _ => role,
    };
    authorize_action(state, role, kind, action)
}

pub(super) fn authorize_control(state: &Value, sid: &str, control: &Value) -> V2Result<()> {
    for action in array(control, "actions") {
        authorize_session_action(state, sid, action)?;
    }
    for (field, kind) in [
        ("checkpoint", "checkpoint"),
        ("phase_result", "phase_result"),
        ("partner_continuation", "partner_continuation"),
        ("background_result", "background_result"),
        ("verification", "verification_report"),
        ("review", "verification_report"),
        ("raw_verification", "verification_report"),
    ] {
        if !control[field].is_null() {
            authorize_session_action(state, sid, &json!({"type":kind}))?;
        }
    }
    Ok(())
}

pub(super) fn canonical_control(control: &Value) -> V2Result<Value> {
    if !control.is_object()
        || (!control["actions"].is_null() && !control["actions"].is_array())
        || array(control, "actions").len() > 64
    {
        return Err(err("CONTROL_INVALID", "actions 必须是最多64项的数组"));
    }
    let mut normalized = control.clone();
    for a in normalized["actions"].as_array_mut().into_iter().flatten() {
        let kind = action_type(a)?.to_owned();
        a["type"] = json!(kind);
        a.as_object_mut().unwrap().remove("action");
    }
    Ok(normalized)
}

/// Frozen canonical JSON, not model-provided `action_id`, owns action identity.
pub(super) fn bind_output(
    state: &mut Value,
    sid: &str,
    artifact: &Value,
    control: &Value,
) -> V2Result<Value> {
    let control = canonical_control(control)?;
    let hash = digest(&control.to_string());
    if artifact["control_sha256"]
        .as_str()
        .is_some_and(|expected| expected != hash)
    {
        return Err(err("ACTION_PAYLOAD_CONFLICT", "控制内容与宿主冻结输出不符"));
    }
    let call = artifact["invocation_id"]
        .as_str()
        .or_else(|| artifact["id"].as_str())
        .ok_or_else(|| err("CONTROL_INVALID", "缺少宿主调用或产物标识"))?;
    if let Some(old) = entity(state, "action_envelopes", call) {
        if old["session_id"] != sid || old["control_sha256"] != hash {
            return Err(err("ACTION_PAYLOAD_CONFLICT", "同一调用已绑定其他动作内容"));
        }
        return Ok(old.clone());
    }
    let actions:Vec<Value>=array(&control,"actions").iter().enumerate().map(|(i,a)|json!({"id":digest(&json!([sid,call,hash,i]).to_string()),"index":i,"payload_sha256":digest(&a.to_string())})).collect();
    let envelope = json!({"id":call,"session_id":sid,"control_sha256":hash,"actions":actions,"output_artifact_id":artifact["id"],"control_artifact_id":artifact["control_artifact_id"]});
    push(state, "action_envelopes", envelope.clone());
    Ok(envelope)
}

/// Legacy aliases are accepted only for the same host session and original output.
pub(super) fn find_receipt<'a>(
    state: &'a Value,
    sid: &str,
    output: &Value,
    index: usize,
    action: &Value,
    server_id: &str,
) -> V2Result<Option<&'a Value>> {
    let legacy_id = format!(
        "{sid}:{}",
        action["action_id"].as_str().map_or_else(
            || format!("{}:{index}", output["id"].as_str().unwrap_or_default()),
            str::to_owned
        )
    );
    let found = entity(state, "action_receipts", server_id).or_else(|| {
        array(state, "action_receipts").iter().find(|r| {
            r["id"] == legacy_id
                && r["session_id"] == sid
                && r["output_artifact_id"] == output["id"]
        })
    });
    if let Some(r) = found {
        let matches = if r["action"].is_object() {
            let old = canonical_control(&json!({"actions":[r["action"]]}))?;
            old["actions"][0] == *action
        } else {
            r["request_hash"] == digest(&action.to_string())
        };
        if !matches {
            return Err(err(
                "ACTION_PAYLOAD_CONFLICT",
                "同一宿主动作身份对应不同内容",
            ));
        }
    }
    Ok(found)
}

#[cfg(test)]
#[path = "action_policy_tests.rs"]
mod tests;
