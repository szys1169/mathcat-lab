//! Project-memory service facade and source-body preparation.
use super::{V2Result, V2Service, Value, err, json};
use research_storage::project_memory::{initialize, sync_sources};

impl V2Service {
    pub async fn initialize_project_memory(&self, project: &str, key: &str) -> V2Result<Value> {
        if key.trim().is_empty() || key.len() > 200 {
            return Err(err(
                "IDEMPOTENCY_REQUIRED",
                "A nonempty initialization key of at most 200 bytes is required.",
            ));
        }
        self.store
            .mutate(project, "memory.initialized", None, |state| {
                if let Some(receipt) = super::array(state, "memory_change_receipts")
                    .iter()
                    .find(|r| r["operation"] == "initialize" && r["key"] == key)
                {
                    return Ok(receipt["result"].clone());
                }
                let before = state.clone();
                initialize(state)?;
                let delta = sync_sources(&before, state)?;
                let result = json!({"initialized":true,"memory_ids":delta.affected_memory_ids});
                super::push(
                    state,
                    "memory_change_receipts",
                    json!({"operation":"initialize","key":key,"result":result}),
                );
                Ok(result)
            })
            .await
    }
}

use research_domain::project_memory::{ArtifactRef, MemoryRef, MemorySlice, ReadSpec};

use research_domain::project_memory::BodyRef;
use research_storage::project_memory::{bind_frozen_body, history_snapshot, resolve_source};

pub async fn freeze_memory_body(
    service: &V2Service,
    project: &str,
    reference: &MemoryRef,
) -> V2Result<ArtifactRef> {
    let state = service.store.read(project).await?;
    let history = history_snapshot(&state, &reference.memory_id)?;
    let version = history
        .iter()
        .find(|v| v.revision == reference.revision)
        .ok_or_else(|| err("MEMORY_NOT_FOUND", "Memory version not found."))?;
    if let Some(BodyRef::Artifact { artifact, .. }) = &version.body_ref {
        service.store.read_artifact(project, &artifact.id).await?;
        return Ok(artifact.clone());
    }
    let source = version
        .source_refs
        .first()
        .ok_or_else(|| err("MEMORY_SOURCE_MISSING", "Exact source required."))?;
    let record = resolve_source(&state, source)?;
    if record["original_body_available"].as_bool() == Some(false) {
        return Err(err(
            "MEMORY_BODY_UNAVAILABLE",
            "Only bibliographic metadata remains; the original body cannot be frozen.",
        ));
    }
    let (bytes, hash_backfilled) = if source.collection == "artifacts" {
        if record["sha256"].is_null() {
            let base = tokio::fs::canonicalize(
                service
                    .store
                    .data_root()
                    .join("projects")
                    .join(project)
                    .join(".mathcat/artifacts"),
            )
            .await?;
            let path = record["path"].as_str().ok_or_else(|| {
                err(
                    "MEMORY_BODY_UNAVAILABLE",
                    "Legacy body path is unavailable.",
                )
            })?;
            let path = tokio::fs::canonicalize(path).await?;
            if !base.starts_with(service.store.data_root()) || !path.starts_with(&base) {
                return Err(err(
                    "WORKSPACE_DENIED",
                    "Legacy body escaped its project artifact directory.",
                ));
            }
            (tokio::fs::read(path).await?, true)
        } else {
            let (_, bytes) = service
                .store
                .read_artifact(project, &source.source_id)
                .await?;
            (bytes, false)
        }
    } else {
        (serde_json::to_vec(&record)?, true)
    };
    std::str::from_utf8(&bytes).map_err(|_| {
        err(
            "MEMORY_TEXT_UNAVAILABLE",
            "Original body is not UTF-8 text.",
        )
    })?;
    let frozen = service
        .store
        .put_artifact(
            project,
            &format!(
                "memory-body-{}-v{}.txt",
                reference.memory_id, reference.revision
            ),
            &bytes,
            "text/plain",
        )
        .await?;
    let artifact = ArtifactRef {
        id: frozen["id"]
            .as_str()
            .ok_or_else(|| err("INVALID_STATE", "Artifact ID missing."))?
            .into(),
        sha256: frozen["sha256"]
            .as_str()
            .ok_or_else(|| err("INVALID_STATE", "Artifact hash missing."))?
            .into(),
    };
    service.store.mutate(project,"memory.body_frozen",None,|current| {
        let bound = bind_frozen_body(current,reference,&artifact,hash_backfilled)?;
        if bound!=*reference {
            for pin in current["memory_pins"].as_array_mut().into_iter().flatten() {
                if pin["status"]=="active" && pin["reference"]==json!(reference) {
                    if pin["requested_reference"].is_null() {pin["requested_reference"]=json!(reference);}
                    pin["body_binding_supersedes_reference"]=json!(reference);
                    pin["reference"]=json!(bound);pin["body_bound_at"]=json!(super::now());
                }
            }
        }
        Ok(json!({"reference":bound,"artifact_id":artifact.id,"hash_backfilled":hash_backfilled}))
    }).await?;
    Ok(artifact)
}

impl V2Service {
    pub async fn read_project_memory(
        &self,
        project: &str,
        spec: ReadSpec,
    ) -> V2Result<MemorySlice> {
        let state = self.store.read(project).await?;
        let history = history_snapshot(&state, &spec.reference.memory_id)?;
        let version = history
            .iter()
            .find(|v| v.revision == spec.reference.revision)
            .ok_or_else(|| err("MEMORY_NOT_FOUND", "Memory version not found."))?;
        let Some(BodyRef::Artifact {
            artifact,
            encoding,
            text_available,
            ..
        }) = &version.body_ref
        else {
            return Err(err(
                "MEMORY_BODY_UNAVAILABLE",
                "Body has not been accurately frozen; refresh after explicit freezing.",
            ));
        };
        if !text_available || encoding != "utf-8" {
            return Err(err(
                "MEMORY_TEXT_UNAVAILABLE",
                "No accurate UTF-8 representation is available.",
            ));
        }
        let (metadata, bytes) = self.store.read_artifact(project, &artifact.id).await?;
        if metadata["sha256"] != artifact.sha256 {
            return Err(err(
                "MEMORY_BODY_HASH_MISMATCH",
                "Frozen body reference does not match artifact.",
            ));
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| err("MEMORY_TEXT_UNAVAILABLE", "Frozen body is not UTF-8."))?;
        let total_length = text.chars().count();
        spec.validate(total_length)
            .map_err(|e| err(&e.code, e.message))?;
        let slice: String = text.chars().skip(spec.offset).take(spec.length).collect();
        let length = slice.chars().count();
        let end = spec.offset + length;
        Ok(MemorySlice {
            reference: spec.reference,
            body_hash: artifact.sha256.clone(),
            offset: spec.offset,
            length,
            total_length,
            next_offset: if end < total_length { Some(end) } else { None },
            text: slice,
            source_refs: version.source_refs.clone(),
            lifecycle: version.lifecycle,
        })
    }
}

use research_domain::project_memory::MemoryUserChange;
impl V2Service {
    pub async fn change_project_memory(
        &self,
        project: &str,
        change: MemoryUserChange,
        key: &str,
    ) -> V2Result<Value> {
        self.store
            .mutate(project, "memory.user_changed", None, |state| {
                let delta =
                    research_storage::project_memory::apply_user_change(state, &change, key)?;
                serde_json::to_value(delta).map_err(Into::into)
            })
            .await
    }
}

impl V2Service {
    pub async fn list_project_memory(
        &self,
        project: &str,
        filter: research_domain::project_memory::MemoryFilter,
    ) -> V2Result<research_domain::project_memory::MemoryPage> {
        research_storage::project_memory::list_snapshot(&self.store.read(project).await?, &filter)
    }
    pub async fn project_memory_history(
        &self,
        project: &str,
        memory_id: &str,
    ) -> V2Result<Vec<research_domain::project_memory::MemoryVersion>> {
        research_storage::project_memory::history_snapshot(
            &self.store.read(project).await?,
            memory_id,
        )
    }
}

impl V2Service {
    pub async fn project_memory_uses(&self, project: &str, memory_id: &str) -> V2Result<Value> {
        let mut state = self.store.read(project).await?;
        research_storage::project_memory::reconcile_dependencies(&mut state)?;
        research_storage::project_memory::history_snapshot(&state, memory_id)?;
        let select = |row: &Value, fields: &[&str]| -> Value {
            let mut result = json!({});
            for field in fields {
                if let Some(value) = row.get(*field) {
                    result[*field] = value.clone();
                }
            }
            result
        };
        let reuses: Vec<Value> = super::array(&state, "memory_reuses")
            .iter()
            .filter(|r| r["memory_id"] == memory_id || r["reference"]["memory_id"] == memory_id)
            .map(|r| {
                select(
                    r,
                    &[
                        "id",
                        "reuse_id",
                        "memory_id",
                        "revision",
                        "reference",
                        "task_id",
                        "contract_ref",
                        "problem_version",
                        "intended_use",
                        "read_receipt_ids",
                        "frozen_original",
                        "host_status",
                        "review_status",
                        "candidate_id",
                        "review_id",
                        "unresolved_conditions",
                        "coverage",
                        "obligations",
                    ],
                )
            })
            .collect();
        let pins: Vec<Value> = super::array(&state, "memory_pins")
            .iter()
            .filter(|p| p["reference"]["memory_id"] == memory_id)
            .map(|p| {
                select(
                    p,
                    &[
                        "id",
                        "reference",
                        "requested_reference",
                        "body_binding_supersedes_reference",
                        "task_id",
                        "contract_ref",
                        "problem_version",
                        "status",
                        "created_at",
                    ],
                )
            })
            .collect();
        Ok(json!({"reuses":reuses,"pins":pins}))
    }
}
