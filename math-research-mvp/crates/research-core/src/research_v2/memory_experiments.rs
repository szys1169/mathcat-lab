//! Host preparation and transactional experiment registration.
use super::{V2Result, V2Service, Value, err, json};
use research_domain::project_memory::{ArtifactRef, ExperimentSubmission, FieldProvenance};

pub async fn prepare_experiment(
    service: &V2Service,
    project: &str,
    submission: &ExperimentSubmission,
) -> V2Result<Value> {
    let mut references: Vec<ArtifactRef> = vec![submission.program_ref.clone()];
    references.extend(submission.input_refs.clone());
    references.extend(submission.result_refs.clone());
    references.extend(submission.verification_refs.clone());
    for field in [
        &submission.parameters,
        &submission.seeds,
        &submission.environment,
        &submission.command,
        &submission.exit_code,
        &submission.started_at,
        &submission.ended_at,
    ] {
        if matches!(
            field.provenance,
            FieldProvenance::HostObserved | FieldProvenance::UserSupplied
        ) {
            return Err(err(
                "MEMORY_PROVENANCE_FORGED",
                "Model submission cannot claim host or user provenance.",
            ));
        }
        if field.value.is_none() {
            if field.provenance != FieldProvenance::Unknown
                || field
                    .unknown_reason
                    .as_ref()
                    .is_none_or(|reason| reason.trim().is_empty())
            {
                return Err(err(
                    "MEMORY_UNKNOWN_REASON_REQUIRED",
                    "Unknown fields require null, unknown provenance and a reason.",
                ));
            }
        } else if field.provenance == FieldProvenance::Unknown {
            return Err(err(
                "MEMORY_PROVENANCE_INVALID",
                "An unknown field cannot contain a claimed known value.",
            ));
        }
        references.extend(field.evidence_refs.clone());
    }
    let state = service.store.read(project).await?;
    let mut frozen_artifacts = Vec::new();
    for reference in &references {
        let imported = super::array(&state, "artifacts")
            .iter()
            .any(|a| a["id"] == reference.id && a["source_type"] == "user_import");
        let business = ["nodes", "facts", "proof_checkpoints", "memory_entries"]
            .iter()
            .any(|collection| {
                super::array(&state, collection).iter().any(|record| {
                    ["artifact_id", "body_artifact_id", "proof_artifact_id"]
                        .iter()
                        .any(|key| record[*key] == reference.id)
                        || super::array(record, "draft_artifact_refs")
                            .iter()
                            .any(|a| a["id"] == reference.id || a["artifact_id"] == reference.id)
                })
            });
        if !imported && !business {
            return Err(err(
                "MEMORY_SOURCE_FORBIDDEN",
                "Experiment references must be allowed business artifacts, not private host inputs.",
            ));
        }
        let (actual, bytes) = service.store.read_artifact(project, &reference.id).await?;
        let text = String::from_utf8(bytes).ok();
        frozen_artifacts.push(json!({"id":reference.id,"sha256":actual["sha256"],"text":text,"unavailable_reason":if text.is_none(){Some("Exact UTF-8 extraction is required before reuse.")}else{None}}));
        if actual["sha256"] != reference.sha256 {
            return Err(err(
                "MEMORY_EXPERIMENT_HASH_MISMATCH",
                "Experiment artifact hash does not match.",
            ));
        }
    }
    Ok(
        json!({"project_id":project,"submission":submission,"artifact_refs":references,"frozen_artifacts":frozen_artifacts,"execution_observed":false,"assurance":"unreviewed"}),
    )
}

use research_domain::project_memory::{MemoryKind, MemoryRef, SourceRef};
use research_storage::project_memory::{initialize, register_source};

pub fn apply_experiment(
    state: &mut Value,
    capture: &Value,
    prepared: &Value,
    action_id: &str,
) -> V2Result<MemoryRef> {
    let run = capture["run_id"].as_str().unwrap_or_default();
    let sid = capture["session_id"].as_str().unwrap_or_default();
    let epoch = capture["epoch"].as_u64().unwrap_or(0);
    let output = &capture["output"];
    super::validate_action_capture(state, run, sid, epoch, output)?;
    super::action_policy::authorize_session_action(
        state,
        sid,
        &json!({"type":"register_experiment"}),
    )?;
    if prepared["project_id"] != state["id"]
        || prepared["execution_observed"] != false
        || prepared["assurance"] != "unreviewed"
    {
        return Err(err(
            "MEMORY_EXPERIMENT_PREPARATION_INVALID",
            "Experiment requires host-prepared, unverified evidence.",
        ));
    }
    let submission: ExperimentSubmission = serde_json::from_value(prepared["submission"].clone())?;
    let invocation = output["invocation_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            err(
                "INVALID_INVOCATION",
                "Experiment needs a host invocation ID.",
            )
        })?;
    let prepared_hash = super::digest(&prepared.to_string());
    initialize(state)?;
    let existing = super::array(state, "memory_experiments")
        .iter()
        .find(|r| r["action_id"] == action_id)
        .cloned();
    let record = if let Some(existing) = existing {
        if existing["prepared_sha256"] != prepared_hash
            || existing["invocation_id"] != invocation
            || existing["session_id"] != sid
        {
            return Err(err(
                "ACTION_PAYLOAD_CONFLICT",
                "Experiment action identity was reused with different evidence.",
            ));
        }
        existing
    } else {
        let task =
            super::entity(state, "sessions", sid).map_or(Value::Null, |s| s["task_id"].clone());
        let program_name = super::array(state, "artifacts")
            .iter()
            .find(|a| a["id"] == submission.program_ref.id)
            .and_then(|a| a["name"].as_str())
            .unwrap_or("registered program");
        let record = json!({"id":format!("experiment_{}",super::digest(action_id)),"revision":1,"action_id":action_id,"prepared_sha256":prepared_hash,"title":format!("Experiment: {program_name}"),"task_id":task,"task_unknown_reason":if task.is_null(){Some("No task identifier was present in the host capture.")}else{None},"run_id":run,"session_id":sid,"invocation_id":invocation,"problem_version":state["problem_version"],"submission":submission,"frozen_artifacts":prepared["frozen_artifacts"],"execution_observed":false,"assurance":"unreviewed","created_at":super::now()});
        super::push(state, "memory_experiments", record.clone());
        record
    };
    let source = SourceRef {
        project_id: state["id"].as_str().unwrap_or_default().into(),
        collection: "memory_experiments".into(),
        source_id: record["id"].as_str().unwrap_or_default().into(),
        source_revision: Some(1),
        content_hash: Some(super::digest(&record.to_string())),
        unavailable_reason: None,
    };
    register_source(state, &source, MemoryKind::Experiment)
}
