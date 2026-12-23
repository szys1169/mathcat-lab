//! Explicit reuse records, frozen review packets and host-side reuse review results.
use super::{V2Result, Value, array, digest, entity, entity_mut, err, json, push};
use research_domain::project_memory::{
    BodyRef, MemoryRef, MemoryReuseRecord, ReusePurpose, ReuseSubmission,
};
use research_storage::project_memory::{
    check_reuse_purpose, history_snapshot, receipt_is_historical, validate_current_reference,
};

fn record_of(value: &Value) -> V2Result<MemoryReuseRecord> {
    serde_json::from_value(json!({
        "reuse_id": value["reuse_id"],
        "memory_id": value["memory_id"],
        "revision": value["revision"],
        "session_id": value["session_id"],
        "task_id": value["task_id"],
        "problem_version": value["problem_version"],
        "intended_use": value["intended_use"],
        "read_receipt_ids": value["read_receipt_ids"],
        "conditions_mapping": value["conditions_mapping"],
        "unresolved_conditions": value["unresolved_conditions"],
        "coverage": value["coverage"],
        "obligations": value["obligations"],
        "host_status": value["host_status"],
        "review_status": value["review_status"]
    }))
    .map_err(Into::into)
}

fn fully_covered(intervals: &[(usize, usize)], start: usize, end: usize) -> bool {
    let mut sorted = intervals.to_vec();
    sorted.sort_unstable();
    let mut reach = start;
    for (from, to) in sorted {
        if from > reach {
            break;
        }
        reach = reach.max(to);
        if reach >= end {
            return true;
        }
    }
    reach >= end
}

fn frozen_text(state: &Value, receipt: &Value) -> V2Result<Value> {
    let invocation = receipt["invocation_id"].as_str().unwrap_or_default();
    let request_id = receipt["request_id"].as_str().unwrap_or_default();
    let usage = entity(state, "usage", invocation)
        .ok_or_else(|| err("MEMORY_RECEIPT_MISSING", "Receipt has no host invocation."))?;
    let input = &usage["host_memory_input"];
    if usage["state"] != "succeeded"
        || usage["dispatch_started"] != true
        || usage["session_id"] != receipt["session_id"]
        || usage["run_id"] != receipt["run_id"]
        || receipt["origin"] != "host_frozen_input"
        || receipt["prepared_invocation_id"] != invocation
        || receipt["id"] != receipt["receipt_id"]
        || receipt["receipt_id"] != digest(&json!([invocation, request_id]).to_string())
        || !input.is_object()
        || usage["host_memory_input_hash"] != digest(&input.to_string())
        || receipt["generation"] != input["generation"]
    {
        return Err(err(
            "MEMORY_INPUT_CORRUPT",
            "Read receipt differs from its successful host invocation.",
        ));
    }
    let response = array(input, "responses")
        .iter()
        .find(|r| {
            r["request_id"] == request_id
                && r["status"] == "ok"
                && r["request"]["type"] == "read"
                && r["receipt_id"] == receipt["receipt_id"]
        })
        .ok_or_else(|| {
            err(
                "MEMORY_RECEIPT_MISSING",
                "Frozen input for this receipt is unavailable.",
            )
        })?;
    for field in [
        "reference",
        "body_hash",
        "source_refs",
        "offset",
        "length",
        "total_length",
    ] {
        if receipt[field] != response["result"][field] {
            return Err(err(
                "MEMORY_INPUT_CORRUPT",
                "Receipt metadata differs from the actual supplied slice.",
            ));
        }
    }
    let text = response["result"]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if response["slice_sha256"] != json!(digest(&text))
        || response["result"]["length"].as_u64() != Some(text.chars().count() as u64)
    {
        return Err(err(
            "MEMORY_INPUT_CORRUPT",
            "Frozen slice text does not match its host hash.",
        ));
    }
    Ok(json!({
        "receipt_id": receipt["receipt_id"],
        "offset": receipt["offset"],
        "length": receipt["length"],
        "text": text,
        "slice_sha256": digest(&text)
    }))
}

pub fn submit_reuse(
    state: &mut Value,
    capture: &Value,
    input: &ReuseSubmission,
    action_id: &str,
) -> V2Result<MemoryReuseRecord> {
    submit_reuse_prepared(state, capture, input, action_id, &Value::Null)
}

pub fn submit_reuse_prepared(
    state: &mut Value,
    capture: &Value,
    input: &ReuseSubmission,
    action_id: &str,
    prepared_basis: &Value,
) -> V2Result<MemoryReuseRecord> {
    let sid = capture["session_id"]
        .as_str()
        .ok_or_else(|| err("MEMORY_SCOPE_DENIED", "Host session required."))?
        .to_owned();
    let session = entity(state, "sessions", &sid)
        .ok_or_else(|| err("NOT_FOUND", "会话不存在"))?
        .clone();
    if !matches!(session["role"].as_str(), Some("main" | "partner")) {
        return Err(err("INVALID_ROLE", "只有主研究与伙伴会话可提交复用记录"));
    }
    let execution_current = {
        let run = entity(
            state,
            "runs",
            session["run_id"].as_str().unwrap_or_default(),
        )
        .ok_or_else(|| err("STALE_EXECUTION", "Run unavailable."))?;
        session["run_id"] == capture["run_id"]
            && run["control_epoch"] == capture["epoch"]
            && super::run_live(run)
    };
    if !execution_current {
        return Err(err(
            "STALE_EXECUTION",
            "Reuse submission belongs to an obsolete execution.",
        ));
    }
    if action_id.is_empty() {
        return Err(err(
            "IDEMPOTENCY_REQUIRED",
            "Host action identity required.",
        ));
    }
    let payload_hash = digest(&serde_json::to_string(input)?);
    let reuse_id = digest(&json!([sid, action_id]).to_string());
    if let Some(old) = array(state, "memory_reuses")
        .iter()
        .find(|r| r["reuse_id"] == reuse_id)
    {
        if old["payload_sha256"] != payload_hash {
            return Err(err("ACTION_PAYLOAD_CONFLICT", "Reuse replay differs."));
        }
        return record_of(old);
    }

    let current = super::memory_delivery::generation(state, &session);
    let version = validate_current_reference(state, &input.reference)?;
    check_reuse_purpose(input.intended_use, version.kind)?;
    let body_hash = match &version.body_ref {
        Some(BodyRef::Artifact { artifact, .. }) => artifact.sha256.clone(),
        _ => {
            return Err(err(
                "MEMORY_BODY_UNAVAILABLE",
                "Reuse requires an accurately frozen body.",
            ));
        }
    };
    if input.read_receipt_ids.is_empty() {
        return Err(err(
            "MEMORY_RECEIPT_REQUIRED",
            "Reuse requires supplied read receipts.",
        ));
    }

    let mut covered: Vec<(usize, usize)> = Vec::new();
    let mut total_length: Option<usize> = None;
    let mut frozen_original = Vec::new();
    for id in &input.read_receipt_ids {
        let receipt = array(state, "memory_read_receipts")
            .iter()
            .find(|r| r["receipt_id"] == *id || r["id"] == *id)
            .ok_or_else(|| {
                err(
                    "MEMORY_RECEIPT_MISSING",
                    "Referenced read receipt does not exist.",
                )
            })?
            .clone();
        if receipt["delivery_state"] != "supplied" {
            return Err(err(
                "MEMORY_RECEIPT_NOT_SUPPLIED",
                "Only a host-confirmed supplied read counts.",
            ));
        }
        if receipt_is_historical(state, &receipt) {
            return Err(err(
                "MEMORY_RECEIPT_STALE",
                "Receipt belongs to a superseded invocation.",
            ));
        }
        if receipt["session_id"] != sid {
            return Err(err(
                "MEMORY_RECEIPT_WRONG_SESSION",
                "A receipt from another session cannot support a reuse.",
            ));
        }
        for field in [
            "run_id",
            "session_id",
            "contract_ref",
            "problem_version",
            "session_control_epoch",
            "assignment_epoch",
            "run_control_epoch",
        ] {
            if receipt["generation"][field] != current[field] {
                return Err(err(
                    "MEMORY_RECEIPT_STALE",
                    "Receipt belongs to another contract or execution generation.",
                ));
            }
        }
        if receipt["native_session_id"] != session["native_session_id"] {
            return Err(err(
                "MEMORY_RECEIPT_STALE",
                "The native session was rebuilt; read again.",
            ));
        }
        if receipt["reference"] != json!(input.reference) {
            return Err(err(
                "MEMORY_RECEIPT_REFERENCE_MISMATCH",
                "Receipt covers another memory version.",
            ));
        }
        if receipt["body_hash"] != json!(body_hash) {
            return Err(err(
                "MEMORY_BODY_HASH_MISMATCH",
                "Receipt body hash differs from the current frozen body.",
            ));
        }
        let offset = usize::try_from(receipt["offset"].as_u64().unwrap_or(0)).map_err(|_| {
            err(
                "MEMORY_RECEIPT_INVALID",
                "Receipt offset exceeds this platform.",
            )
        })?;
        let length = usize::try_from(receipt["length"].as_u64().unwrap_or(0)).map_err(|_| {
            err(
                "MEMORY_RECEIPT_INVALID",
                "Receipt length exceeds this platform.",
            )
        })?;
        let total =
            usize::try_from(receipt["total_length"].as_u64().unwrap_or(0)).map_err(|_| {
                err(
                    "MEMORY_RECEIPT_INVALID",
                    "Receipt body length exceeds this platform.",
                )
            })?;
        if let Some(known) = total_length
            && known != total
        {
            return Err(err(
                "MEMORY_RECEIPT_INCONSISTENT",
                "Receipts disagree about the frozen body length.",
            ));
        }
        total_length = Some(total);
        if offset.checked_add(length).is_none_or(|end| end > total) {
            return Err(err(
                "MEMORY_RECEIPT_INVALID",
                "Receipt range exceeds the frozen body.",
            ));
        }
        covered.push((offset, offset + length));
        frozen_original.push(frozen_text(state, &receipt)?);
    }

    let total = total_length.unwrap_or(0);
    let mut missing = Vec::new();
    if input.required_ranges.is_empty() {
        missing.push(json!({"reason": "required_ranges_empty"}));
    }
    for range in &input.required_ranges {
        let end = range
            .offset
            .checked_add(range.length)
            .filter(|end| *end <= total && range.length > 0);
        if !end.is_some_and(|end| fully_covered(&covered, range.offset, end)) {
            missing.push(json!({
                "label": range.label,
                "offset": range.offset,
                "length": range.length
            }));
        }
    }
    let mut current_basis = Vec::new();
    for mapping in &input.conditions_mapping {
        if mapping.historical_condition.trim().is_empty() || mapping.current_basis.trim().is_empty()
        {
            return Err(err(
                "MEMORY_CONDITION_MAPPING_INVALID",
                "Each mapping needs a historical condition and a current basis.",
            ));
        }
        if mapping.references.is_empty() {
            return Err(err(
                "MEMORY_CONDITION_REFERENCE_REQUIRED",
                "Use current_problem or exact current source IDs for condition mappings.",
            ));
        }
        for reference in &mapping.references {
            if current_basis
                .iter()
                .any(|v: &Value| v["reference_id"] == *reference)
            {
                continue;
            }
            let mut basis =
                research_storage::project_memory::condition_basis_snapshot(state, reference)?;
            if !array(&basis, "artifact_refs").is_empty() {
                let prepared = prepared_basis
                    .as_array()
                    .and_then(|items| items.iter().find(|p| p["reference_id"] == *reference))
                    .ok_or_else(|| {
                        err(
                            "MEMORY_BASIS_PREPARATION_REQUIRED",
                            "Exact current artifact evidence requires host preparation.",
                        )
                    })?;
                if basis
                    .as_object()
                    .unwrap()
                    .iter()
                    .any(|(k, v)| prepared[k] != *v)
                {
                    return Err(err(
                        "MEMORY_CONDITION_BASIS_STALE",
                        "Current basis changed during preparation.",
                    ));
                }
                basis["frozen_artifacts"] = prepared["frozen_artifacts"].clone();
            }
            current_basis.push(basis);
        }
    }
    if input.intended_use == ReusePurpose::ProofPremise && input.conditions_mapping.is_empty() {
        missing.push(json!({"reason": "conditions_mapping_required"}));
    }
    if !input.unresolved_conditions.is_empty() {
        missing.push(json!({"reason": "unresolved_conditions"}));
    }

    let full_body = total > 0 && fully_covered(&covered, 0, total);
    let experiment_complete = version.source_refs.iter().any(|source| {
        source.collection == "memory_experiments"
            && research_storage::project_memory::resolve_source(state, source).is_ok_and(|r| {
                research_storage::project_memory::experiment_evidence_complete(state, &r)
            })
    });
    if input.intended_use == ReusePurpose::ExperimentReference
        && (!full_body || !experiment_complete)
    {
        missing.push(json!({"reason":"experiment_evidence_missing","message":"Read the complete record containing exact frozen attachments; a legacy reference-only record must be re-registered from its accurate originals."}));
    }
    let coverage_status = if input.intended_use == ReusePurpose::ExperimentReference
        && full_body
        && experiment_complete
    {
        "confirmed"
    } else {
        "unconfirmed"
    };
    let mut obligations = Vec::new();
    if coverage_status == "unconfirmed" {
        obligations.push(json!({
            "id": format!("{reuse_id}:coverage"),
            "kind": "review_coverage",
            "key": true,
            "detail": "The host cannot locate the required statement, assumptions or context inside this body; the reviewer must confirm coverage.",
            "resolved": false
        }));
    }
    for (index, condition) in input.unresolved_conditions.iter().enumerate() {
        obligations.push(json!({
            "id": format!("{reuse_id}:condition-{index}"),
            "kind": "resolve_condition",
            "key": true,
            "detail": condition,
            "resolved": false
        }));
    }
    let host_status = if missing.is_empty() {
        "eligible"
    } else {
        "blocked"
    };

    let record = json!({
        "id": reuse_id,
        "reuse_id": reuse_id,
        "memory_id": input.reference.memory_id,
        "revision": input.reference.revision,
        "reference": input.reference,
        "task_id": session["task_id"],
        "session_id": sid,
        "contract_ref": current["contract_ref"],
        "problem_version": state["problem_version"],
        "intended_use": input.intended_use,
        "read_receipt_ids": input.read_receipt_ids,
        "required_ranges": input.required_ranges,
        "covered_ranges": covered
            .iter()
            .map(|(from, to)| json!({"offset": from, "length": to - from}))
            .collect::<Vec<_>>(),
        "conditions_mapping": input.conditions_mapping,
        "current_basis": current_basis,
        "unresolved_conditions": input.unresolved_conditions,
        "coverage": {
            "status": coverage_status,
            "body_hash": body_hash,
            "total_length": total,
            "missing": missing,
            "full_body": full_body
        },
        "obligations": obligations,
        "frozen_original": frozen_original,
        "host_status": host_status,
        "review_status": "pending",
        "candidate_id": Value::Null,
        "review_id": Value::Null,
        "payload_sha256": payload_hash,
        "record_revision": 1,
        "created_at": super::now()
    });
    research_storage::project_memory::validate_condition_basis(state, &record)?;
    push(state, "memory_reuses", record.clone());
    record_of(&record)
}

/// Frozen original, condition mapping and current basis only. Author reasoning never enters.
pub fn build_reuse_review_packet(state: &Value, reuse_ids: &[String]) -> V2Result<Value> {
    let mut entries = Vec::new();
    for id in reuse_ids {
        let record = array(state, "memory_reuses")
            .iter()
            .find(|r| r["reuse_id"] == *id || r["id"] == *id)
            .ok_or_else(|| {
                err(
                    "MEMORY_REUSE_MISSING",
                    "Referenced reuse record does not exist.",
                )
            })?;
        let reference: MemoryRef = serde_json::from_value(record["reference"].clone())?;
        let history = history_snapshot(state, &reference.memory_id)?;
        let version = history
            .iter()
            .find(|v| v.revision == reference.revision)
            .ok_or_else(|| err("MEMORY_NOT_FOUND", "Memory version not found."))?;
        entries.push(json!({
            "reuse_id": record["reuse_id"],
            "reference": reference,
            "kind": version.kind,
            "lifecycle": version.lifecycle,
            "intended_use": record["intended_use"],
            "task_id": record["task_id"],
            "contract_ref": record["contract_ref"],
            "problem_version": record["problem_version"],
            "frozen_original": record["frozen_original"],
            "conditions_mapping": record["conditions_mapping"],
            "current_basis": record["current_basis"],
            "unresolved_conditions": record["unresolved_conditions"],
            "coverage": record["coverage"],
            "obligations": record["obligations"]
        }));
    }
    Ok(json!({
        "reuses": entries,
        "notice": "Frozen original text, condition mapping and current basis only. Author reasoning is deliberately excluded. Supply does not establish applicability."
    }))
}

/// Host status and mathematical review status stay separate; only an accepted review resolves obligations.
pub fn apply_reuse_review(
    state: &mut Value,
    candidate: &Value,
    review_id: &str,
    verdict: &str,
    report: &Value,
) -> V2Result<()> {
    for id in array(candidate, "memory_reuse_ids") {
        let Some(id) = id.as_str() else { continue };
        let record = entity_mut(state, "memory_reuses", id)?;
        if record["candidate_id"] != candidate["id"] {
            return Err(err(
                "MEMORY_REUSE_NOT_BOUND",
                "Review cannot mutate another candidate's reuse record.",
            ));
        }
        record["review_id"] = json!(review_id);
        record["review_status"] = json!(if verdict == "accepted" {
            "accepted"
        } else {
            "rejected"
        });
        for obligation in record["obligations"].as_array_mut().into_iter().flatten() {
            let resolved = array(report, "reuse_checks").iter().any(|check| {
                check["id"] == obligation["id"]
                    && check["resolved"] == true
                    && check["explanation"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty())
            });
            obligation["resolved"] = json!(resolved);
        }
        record["record_revision"] = json!(record["record_revision"].as_u64().unwrap_or(1) + 1);
    }
    Ok(())
}

pub async fn prepare_condition_basis(
    service: &super::V2Service,
    project: &str,
    input: &ReuseSubmission,
) -> V2Result<Value> {
    let state = service.store.read(project).await?;
    let mut entries = Vec::new();
    for mapping in &input.conditions_mapping {
        for id in &mapping.references {
            if entries.iter().any(|b: &Value| b["reference_id"] == *id) {
                continue;
            }
            let mut basis = research_storage::project_memory::condition_basis_snapshot(&state, id)?;
            let mut frozen = Vec::new();
            for artifact in array(&basis, "artifact_refs") {
                let (actual, bytes) = service
                    .store
                    .read_artifact(project, artifact["id"].as_str().unwrap_or_default())
                    .await?;
                if actual["sha256"] != artifact["sha256"] {
                    return Err(err(
                        "MEMORY_CONDITION_BASIS_STALE",
                        "Basis artifact hash changed.",
                    ));
                }
                let text = String::from_utf8(bytes).map_err(|_| {
                    err(
                        "MEMORY_TEXT_UNAVAILABLE",
                        "Current basis requires an exact UTF-8 extraction.",
                    )
                })?;
                frozen.push(json!({"id":artifact["id"],"sha256":artifact["sha256"],"text":text}));
            }
            basis["frozen_artifacts"] = json!(frozen);
            entries.push(basis);
        }
    }
    Ok(json!(entries))
}
