//! Synchronous project-memory invariants shared by storage and orchestration.
use crate::research_v2::{V2Error, V2Result};
use serde_json::{Value, json};

pub fn initialize(state: &mut Value) -> V2Result<bool> {
    if state
        .get("project_memory_schema_version")
        .is_some_and(|v| v.as_u64() != Some(1))
    {
        return Err(V2Error::new(
            "MEMORY_SCHEMA_UNSUPPORTED",
            "Unsupported project memory schema.",
        ));
    }
    if state
        .get("memory_catalog_revision")
        .is_some_and(|v| v.as_u64().is_none())
    {
        return Err(V2Error::new(
            "MEMORY_CATALOG_REVISION",
            "Invalid catalog revision.",
        ));
    }
    for name in [
        "project_memories",
        "memory_experiments",
        "memory_requests",
        "memory_read_receipts",
        "memory_reuses",
        "memory_pins",
        "memory_change_receipts",
    ] {
        if state.get(name).is_some_and(|v| !v.is_array()) {
            return Err(V2Error::new(
                "INVALID_STATE",
                "Memory collections must be arrays.",
            ));
        }
    }
    let original = state.clone();
    let fields = state
        .as_object_mut()
        .ok_or_else(|| V2Error::new("INVALID_STATE", "Project must be an object."))?;
    fields
        .entry("project_memory_schema_version")
        .or_insert(json!(1));
    fields.entry("memory_catalog_revision").or_insert(json!(0));
    for name in [
        "project_memories",
        "memory_experiments",
        "memory_requests",
        "memory_read_receipts",
        "memory_reuses",
        "memory_pins",
        "memory_change_receipts",
    ] {
        fields.entry(name).or_insert_with(|| json!([]));
    }
    Ok(*state != original)
}

/// Old content is immutable; lifecycle and annotations have audited change paths.
pub fn validate_update(before: &Value, after: &Value) -> V2Result<()> {
    guard_immutable_history(before, after)?;
    let mut identities = BTreeMap::new();
    let mut sequences: BTreeMap<String, Vec<MemoryVersion>> = BTreeMap::new();
    for version in self::versions(after)? {
        if version.project_id != after["id"].as_str().unwrap_or_default() {
            return Err(V2Error::new(
                "MEMORY_PROJECT_SCOPE",
                "Memory belongs to a different project.",
            ));
        }
        if version.memory_id.is_empty() || version.identity_key.is_empty() {
            return Err(V2Error::new(
                "MEMORY_INVALID_VERSION",
                "Memory identity is required.",
            ));
        }
        if let Some(other) =
            identities.insert(version.identity_key.clone(), version.memory_id.clone())
            && other != version.memory_id
        {
            return Err(V2Error::new(
                "MEMORY_INVALID_VERSION",
                "Source identity has multiple catalog IDs.",
            ));
        }
        sequences
            .entry(version.memory_id.clone())
            .or_default()
            .push(version);
    }
    for sequence in sequences.values_mut() {
        sequence.sort_by_key(|item| item.revision);
        let mut previous = None;
        for version in sequence {
            if version.revision != previous.unwrap_or(0) + 1
                || version.supersedes_revision != previous
            {
                return Err(V2Error::new(
                    "MEMORY_INVALID_VERSION",
                    "Versions must be unique, sequential and linked.",
                ));
            }
            previous = Some(version.revision);
        }
    }
    let mut expected = after.clone();
    advance_catalog_revision(before, &mut expected)?;
    if after["memory_catalog_revision"] != expected["memory_catalog_revision"] {
        return Err(V2Error::new(
            "MEMORY_CATALOG_REVISION",
            "Catalog revision must match the change.",
        ));
    }
    Ok(())
}

use research_domain::project_memory::{MemoryCursor, MemoryFilter, MemoryPage, MemoryVersion};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn versions(state: &Value) -> V2Result<Vec<MemoryVersion>> {
    match state.get("project_memories") {
        None => Ok(vec![]),
        Some(value) => serde_json::from_value(value.clone()).map_err(Into::into),
    }
}

fn filter_hash(filter: &MemoryFilter) -> V2Result<String> {
    let mut identity = filter.clone();
    identity.cursor = None;
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&identity)?)))
}

pub(crate) fn advance_catalog_revision(before: &Value, after: &mut Value) -> V2Result<()> {
    let previous = before["memory_catalog_revision"].as_u64().unwrap_or(0);
    let empty = json!([]);
    let changed = ["project_memories", "memory_pins"]
        .iter()
        .any(|name| before.get(*name).unwrap_or(&empty) != after.get(*name).unwrap_or(&empty));
    let next = previous
        .checked_add(u64::from(changed))
        .ok_or_else(|| V2Error::new("MEMORY_REVISION_OVERFLOW", "Catalog revision exhausted."))?;
    after["memory_catalog_revision"] = json!(next);
    Ok(())
}

pub fn list_snapshot(state: &Value, filter: &MemoryFilter) -> V2Result<MemoryPage> {
    if !(1..=50).contains(&filter.limit) {
        return Err(V2Error::new(
            "MEMORY_INVALID_LIMIT",
            "Page size must be between 1 and 50.",
        ));
    }
    let mut snapshot = state.clone();
    reconcile_dependencies(&mut snapshot)?;
    let state = &snapshot;
    let mut latest: BTreeMap<String, MemoryVersion> = BTreeMap::new();
    for version in versions(state)? {
        match latest.get(&version.memory_id) {
            Some(old) if old.revision >= version.revision => (),
            _ => {
                latest.insert(version.memory_id.clone(), version);
            }
        }
    }
    let catalog_revision = state["memory_catalog_revision"].as_u64().unwrap_or(0);
    let hash = filter_hash(filter)?;
    let mut items: Vec<_> = latest
        .into_values()
        .filter(|item| {
            (filter.kinds.is_empty() || filter.kinds.contains(&item.kind))
                && (filter.states.is_empty() || filter.states.contains(&item.lifecycle))
                && filter.tags.iter().all(|tag| item.tags.contains(tag))
        })
        .collect();
    items.sort_by(|a, b| (&a.created_at, &a.memory_id).cmp(&(&b.created_at, &b.memory_id)));
    if let Some(raw) = &filter.cursor {
        if raw.len() > 4096 {
            return Err(V2Error::new("MEMORY_CURSOR_INVALID", "Cursor is too long."));
        }
        let bytes = hex::decode(raw)
            .map_err(|_| V2Error::new("MEMORY_CURSOR_INVALID", "Invalid cursor."))?;
        let cursor: MemoryCursor = serde_json::from_slice(&bytes)?;
        if cursor.catalog_revision != catalog_revision {
            return Err(V2Error::new(
                "MEMORY_CURSOR_STALE",
                "Catalog changed; restart from the first page.",
            ));
        }
        if cursor.filter_hash != hash {
            return Err(V2Error::new(
                "MEMORY_CURSOR_FILTER_MISMATCH",
                "Cursor belongs to different filters.",
            ));
        }
        items.retain(|item| {
            (&item.created_at, &item.memory_id) > (&cursor.last_created_at, &cursor.last_memory_id)
        });
    }
    let limit = usize::from(filter.limit);
    let has_more = items.len() > limit;
    items.truncate(limit);
    let next_cursor = if has_more {
        items
            .last()
            .map(|last| {
                serde_json::to_vec(&MemoryCursor {
                    catalog_revision,
                    filter_hash: hash,
                    last_created_at: last.created_at.clone(),
                    last_memory_id: last.memory_id.clone(),
                })
                .map(hex::encode)
            })
            .transpose()?
    } else {
        None
    };
    Ok(MemoryPage {
        items,
        catalog_revision,
        next_cursor,
    })
}

pub fn history_snapshot(state: &Value, id: &str) -> V2Result<Vec<MemoryVersion>> {
    let mut snapshot = state.clone();
    reconcile_dependencies(&mut snapshot)?;
    let state = &snapshot;
    let mut history: Vec<_> = versions(state)?
        .into_iter()
        .filter(|v| v.memory_id == id)
        .collect();
    if history.is_empty() {
        return Err(V2Error::new(
            "MEMORY_NOT_FOUND",
            "Memory not found in this project.",
        ));
    }
    history.sort_by_key(|v| v.revision);
    Ok(history)
}

use research_domain::project_memory::{
    FieldProvenance, MemoryDelta, MemoryKind, MemoryLifecycle, MemoryRef, SourceRef,
};

fn source_rows<'a>(state: &'a Value, collection: &str) -> &'a [Value] {
    state[collection].as_array().map_or(&[], Vec::as_slice)
}

fn source_hash(record: &Value) -> V2Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(record)?)))
}

pub fn register_source(
    state: &mut Value,
    source: &SourceRef,
    kind: MemoryKind,
) -> V2Result<MemoryRef> {
    if source.project_id != state["id"].as_str().unwrap_or_default() {
        return Err(V2Error::new(
            "MEMORY_PROJECT_SCOPE",
            "Source belongs to another project.",
        ));
    }
    let record = source_rows(state, &source.collection)
        .iter()
        .find(|item| item["id"] == source.source_id)
        .cloned()
        .ok_or_else(|| V2Error::new("MEMORY_SOURCE_MISSING", "Source is not registered."))?;
    let allowed = match (source.collection.as_str(), kind) {
        ("artifacts", MemoryKind::Material) => record["source_type"] == "user_import",
        ("proof_checkpoints", MemoryKind::Working)
        | ("memory_entries", MemoryKind::Experience)
        | ("facts", MemoryKind::Conclusion)
        | ("memory_experiments", MemoryKind::Experiment) => true,
        _ => false,
    };
    if !allowed {
        return Err(V2Error::new(
            "MEMORY_SOURCE_FORBIDDEN",
            "Source is not an allowed business material.",
        ));
    }
    if source.content_hash.as_deref() != Some(&source_hash(&record)?)
        || source.source_revision != record["revision"].as_u64()
    {
        return Err(V2Error::new(
            "MEMORY_SOURCE_CHANGED",
            "Source changed before registration.",
        ));
    }
    let identity_key =
        serde_json::to_string(&(&source.project_id, &source.collection, &source.source_id))?;
    let memory_id = format!(
        "pmem_{}",
        hex::encode(Sha256::digest(identity_key.as_bytes()))
    );
    let latest = versions(state)?
        .into_iter()
        .filter(|v| v.memory_id == memory_id)
        .max_by_key(|v| v.revision);
    if let Some(current) = &latest
        && current.provenance.get("content") == Some(&FieldProvenance::UserSupplied)
        && current.source_refs.first().is_some_and(|original| {
            original.collection != source.collection || original.source_id != source.source_id
        })
    {
        return Ok(MemoryRef {
            memory_id,
            revision: current.revision,
        });
    }
    if let Some(current) = &latest
        && current.source_refs.first() == Some(source)
    {
        return Ok(MemoryRef {
            memory_id,
            revision: current.revision,
        });
    }
    let revision = latest.as_ref().map_or(1, |v| v.revision + 1);
    let title = ["title", "name", "summary", "claim", "proof_goal"]
        .iter()
        .find_map(|name| record[*name].as_str())
        .unwrap_or("Untitled memory")
        .chars()
        .take(120)
        .collect();
    let mut provenance = BTreeMap::new();
    provenance.insert("catalog_identity".into(), FieldProvenance::HostObserved);
    provenance.insert(
        "content".into(),
        if kind == MemoryKind::Material {
            FieldProvenance::UserSupplied
        } else {
            FieldProvenance::ModelReported
        },
    );
    let version = MemoryVersion {
        memory_id: memory_id.clone(),
        revision,
        project_id: source.project_id.clone(),
        kind,
        identity_key,
        title,
        tags: record["tags"].as_array().map_or_else(Vec::new, |values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        }),
        created_at: record["created_at"].as_str().unwrap_or_default().to_owned(),
        supersedes_revision: latest.as_ref().map(|v| v.revision),
        origin_problem_version: record["problem_version"].as_u64(),
        source_refs: vec![source.clone()],
        body_ref: None,
        assumption_refs: vec![],
        dependency_refs: vec![],
        provenance,
        lifecycle: MemoryLifecycle::Active,
        assurance: match kind {
            MemoryKind::Experience => json!("summary_only"),
            MemoryKind::Conclusion => record
                .get("assurance")
                .cloned()
                .unwrap_or_else(|| json!("unreviewed")),
            _ => json!("unreviewed"),
        },
        annotations: latest
            .as_ref()
            .map_or_else(Vec::new, |v| v.annotations.clone()),
    };
    let rows = state["project_memories"].as_array_mut().ok_or_else(|| {
        V2Error::new(
            "INVALID_STATE",
            "Initialize the catalog before registration.",
        )
    })?;
    if let Some(old) = &latest
        && let Some(previous) = rows
            .iter_mut()
            .find(|v| v["memory_id"] == memory_id && v["revision"] == old.revision)
    {
        previous["lifecycle"] = json!("superseded");
    }
    rows.push(serde_json::to_value(version)?);
    Ok(MemoryRef {
        memory_id,
        revision,
    })
}

pub fn sync_sources(_before: &Value, state: &mut Value) -> V2Result<MemoryDelta> {
    initialize(state)?;
    let mut delta = MemoryDelta::default();
    for (collection, kind) in [
        ("artifacts", MemoryKind::Material),
        ("proof_checkpoints", MemoryKind::Working),
        ("memory_entries", MemoryKind::Experience),
        ("facts", MemoryKind::Conclusion),
        ("memory_experiments", MemoryKind::Experiment),
    ] {
        let records: Vec<Value> = source_rows(state, collection)
            .iter()
            .filter(|record| collection != "artifacts" || record["source_type"] == "user_import")
            .cloned()
            .collect();
        for record in records {
            let source = SourceRef {
                project_id: state["id"].as_str().unwrap_or_default().to_owned(),
                collection: collection.into(),
                source_id: record["id"].as_str().unwrap_or_default().to_owned(),
                source_revision: record["revision"].as_u64(),
                content_hash: Some(source_hash(&record)?),
                unavailable_reason: None,
            };
            let count = source_rows(state, "project_memories").len();
            let reference = register_source(state, &source, kind)?;
            if source_rows(state, "project_memories").len() != count {
                delta.catalog_changed = true;
                delta.affected_memory_ids.push(reference.memory_id);
            }
        }
    }
    Ok(delta)
}

use research_domain::project_memory::{ArtifactRef, BodyRef};

pub fn resolve_source(state: &Value, source: &SourceRef) -> V2Result<Value> {
    if source.project_id != state["id"].as_str().unwrap_or_default() {
        return Err(V2Error::new(
            "MEMORY_PROJECT_SCOPE",
            "Source belongs to another project.",
        ));
    }
    let record = source_rows(state, &source.collection)
        .iter()
        .find(|r| r["id"] == source.source_id)
        .ok_or_else(|| V2Error::new("MEMORY_SOURCE_MISSING", "Original source is unavailable."))?;
    if source.source_revision != record["revision"].as_u64()
        || source.content_hash.as_deref() != Some(&source_hash(record)?)
    {
        return Err(V2Error::new(
            "MEMORY_SOURCE_CHANGED",
            "The exact historical source is no longer available.",
        ));
    }
    Ok(record.clone())
}

pub fn bind_frozen_body(
    state: &mut Value,
    reference: &MemoryRef,
    artifact: &ArtifactRef,
    hash_backfilled: bool,
) -> V2Result<MemoryRef> {
    let history = history_snapshot(state, &reference.memory_id)?;
    let original = history
        .iter()
        .find(|v| v.revision == reference.revision)
        .ok_or_else(|| V2Error::new("MEMORY_NOT_FOUND", "Version unavailable."))?;
    if original.source_refs.is_empty() {
        return Err(V2Error::new(
            "MEMORY_SOURCE_MISSING",
            "An exact source is required.",
        ));
    }
    for source in &original.source_refs {
        resolve_source(state, source)?;
    }
    let primary = &original.source_refs[0];
    let source = resolve_source(state, primary)?;
    let expected_hash = if primary.collection == "artifacts" {
        source["sha256"].as_str().map(str::to_owned)
    } else {
        Some(source_hash(&source)?)
    };
    if expected_hash.is_some_and(|expected| expected != artifact.sha256) {
        return Err(V2Error::new(
            "MEMORY_BODY_HASH_MISMATCH",
            "Artifact does not contain the selected source body.",
        ));
    }
    if primary.collection == "artifacts" && source["sha256"].is_null() && !hash_backfilled {
        return Err(V2Error::new(
            "MEMORY_BODY_HASH_MISMATCH",
            "A missing historical hash must be marked as backfilled.",
        ));
    }
    if !source_rows(state, "artifacts")
        .iter()
        .any(|a| a["id"] == artifact.id && a["sha256"] == artifact.sha256)
    {
        return Err(V2Error::new(
            "MEMORY_BODY_UNAVAILABLE",
            "Frozen artifact is not registered.",
        ));
    }
    for version in &history {
        if version.source_refs == original.source_refs
            && let Some(BodyRef::Artifact {
                artifact: existing, ..
            }) = &version.body_ref
        {
            if existing.sha256 != artifact.sha256 {
                return Err(V2Error::new(
                    "MEMORY_BODY_CONFLICT",
                    "A different body is already frozen for this source.",
                ));
            }
            return Ok(MemoryRef {
                memory_id: version.memory_id.clone(),
                revision: version.revision,
            });
        }
    }
    let latest = history
        .last()
        .ok_or_else(|| V2Error::new("MEMORY_NOT_FOUND", "Version unavailable."))?;
    let mut bound = original.clone();
    bound.revision = latest.revision + 1;
    bound.supersedes_revision = Some(latest.revision);
    bound.body_ref = Some(BodyRef::Artifact {
        artifact: artifact.clone(),
        encoding: "utf-8".into(),
        text_available: true,
        hash_backfilled,
    });
    let result = MemoryRef {
        memory_id: bound.memory_id.clone(),
        revision: bound.revision,
    };
    let rows = state["project_memories"]
        .as_array_mut()
        .ok_or_else(|| V2Error::new("INVALID_STATE", "Invalid memory collection."))?;
    if let Some(previous) = rows
        .iter_mut()
        .find(|r| r["memory_id"] == latest.memory_id && r["revision"] == latest.revision)
    {
        previous["lifecycle"] = json!("superseded");
    }
    rows.push(serde_json::to_value(bound)?);
    Ok(result)
}

fn lifecycle_rank(lifecycle: MemoryLifecycle) -> u8 {
    match lifecycle {
        MemoryLifecycle::Active => 0,
        MemoryLifecycle::Superseded => 1,
        MemoryLifecycle::NeedsRecheck => 2,
        MemoryLifecycle::Stale => 3,
        MemoryLifecycle::Withdrawn => 4,
    }
}

fn stronger(a: MemoryLifecycle, b: MemoryLifecycle) -> MemoryLifecycle {
    if lifecycle_rank(a) >= lifecycle_rank(b) {
        a
    } else {
        b
    }
}

fn source_lifecycle(record: &Value) -> MemoryLifecycle {
    let mut result = MemoryLifecycle::Active;
    for name in ["validity", "memory_validity", "lifecycle", "status"] {
        let status = match record[name].as_str() {
            Some("revoked" | "withdrawn") => MemoryLifecycle::Withdrawn,
            Some("stale" | "superseded") => MemoryLifecycle::Stale,
            Some("challenged" | "needs_recheck" | "rejected") => MemoryLifecycle::NeedsRecheck,
            _ => MemoryLifecycle::Active,
        };
        result = stronger(result, status);
    }
    result
}

fn contract_task_id(contract: &Value) -> Option<&str> {
    if contract["owner_kind"] == "task" {
        contract["owner_id"].as_str()
    } else if contract["owner_kind"].is_null() {
        contract["task_id"].as_str()
    } else {
        None
    }
}

pub fn reconcile_dependencies(state: &mut Value) -> V2Result<MemoryDelta> {
    let mut latest: BTreeMap<String, MemoryVersion> = BTreeMap::new();
    let all = versions(state)?;
    let mut source_map: BTreeMap<(String, String), String> = BTreeMap::new();
    for version in all {
        for source in &version.source_refs {
            source_map.insert(
                (source.collection.clone(), source.source_id.clone()),
                version.memory_id.clone(),
            );
        }
        if latest
            .get(&version.memory_id)
            .is_none_or(|old| old.revision < version.revision)
        {
            latest.insert(version.memory_id.clone(), version);
        }
    }
    let current_revisions: BTreeMap<_, _> = latest
        .iter()
        .map(|(id, v)| (id.clone(), v.revision))
        .collect();
    for version in latest.values_mut() {
        for source in &version.source_refs {
            let Some(record) = source_rows(state, &source.collection)
                .iter()
                .find(|r| r["id"] == source.source_id)
            else {
                version.lifecycle = stronger(version.lifecycle, MemoryLifecycle::NeedsRecheck);
                continue;
            };
            let direct = source_lifecycle(record);
            version.lifecycle = stronger(version.lifecycle, direct);
            if direct == MemoryLifecycle::Active && resolve_source(state, source).is_err() {
                version.lifecycle = stronger(version.lifecycle, MemoryLifecycle::NeedsRecheck);
            }
            let (additional, lifecycle) = additional_dependencies(
                state,
                record,
                &source.collection,
                &source_map,
                &current_revisions,
            );
            version.dependency_refs.extend(additional);
            version.lifecycle = stronger(version.lifecycle, lifecycle);
            for dependency in record["dependency_ids"].as_array().into_iter().flatten() {
                let dependency = dependency.as_str().unwrap_or_default();
                if source_rows(state, "facts")
                    .iter()
                    .find(|f| f["id"] == dependency)
                    .is_none_or(|f| source_lifecycle(f) != MemoryLifecycle::Active)
                {
                    version.lifecycle = stronger(version.lifecycle, MemoryLifecycle::Stale);
                }
                if let Some(memory) = source_map.get(&("facts".into(), dependency.into())) {
                    version.dependency_refs.push(MemoryRef {
                        memory_id: memory.clone(),
                        revision: current_revisions[memory],
                    });
                } else {
                    version.lifecycle = stronger(version.lifecycle, MemoryLifecycle::NeedsRecheck);
                }
            }
        }
    }
    let mut statuses: BTreeMap<String, MemoryLifecycle> = latest
        .iter()
        .map(|(id, v)| (id.clone(), v.lifecycle))
        .collect();
    let mut indegree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for (id, version) in &latest {
        let dependencies: std::collections::BTreeSet<_> = version
            .dependency_refs
            .iter()
            .map(|r| r.memory_id.clone())
            .collect();
        indegree.insert(id.clone(), dependencies.len());
        for dependency in dependencies {
            dependents.entry(dependency).or_default().insert(id.clone());
        }
    }
    let mut ready: std::collections::VecDeque<_> = indegree
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut visited = std::collections::BTreeSet::new();
    while let Some(id) = ready.pop_front() {
        if !visited.insert(id.clone()) {
            continue;
        }
        for dependent in dependents.get(&id).into_iter().flatten() {
            if let Some(count) = indegree.get_mut(dependent) {
                *count -= 1;
                if *count == 0 {
                    ready.push_back(dependent.clone());
                }
            }
        }
    }
    for id in latest.keys().filter(|id| !visited.contains(*id)) {
        statuses.insert(
            id.clone(),
            stronger(statuses[id], MemoryLifecycle::NeedsRecheck),
        );
    }
    loop {
        let mut changed = false;
        for (id, version) in &latest {
            let mut lifecycle = statuses[id];
            for dependency in &version.dependency_refs {
                let inherited = match statuses.get(&dependency.memory_id) {
                    Some(
                        MemoryLifecycle::Withdrawn
                        | MemoryLifecycle::Stale
                        | MemoryLifecycle::Superseded,
                    ) => MemoryLifecycle::Stale,
                    Some(MemoryLifecycle::NeedsRecheck) | None => MemoryLifecycle::NeedsRecheck,
                    _ => MemoryLifecycle::Active,
                };
                lifecycle = stronger(lifecycle, inherited);
            }
            if statuses[id] != lifecycle {
                statuses.insert(id.clone(), lifecycle);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut delta = MemoryDelta::default();
    for version in state
        .get_mut("project_memories")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let id = version["memory_id"].as_str().unwrap_or_default().to_owned();
        let original: MemoryLifecycle = serde_json::from_value(version["lifecycle"].clone())?;
        let current = stronger(original, statuses[&id]);
        if current != original {
            version["lifecycle"] = serde_json::to_value(current)?;
            delta.catalog_changed = true;
            delta.affected_memory_ids.push(id);
        }
    }
    for reuse in state
        .get_mut("memory_reuses")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if !reuse.is_object() {
            return Err(V2Error::new(
                "INVALID_STATE",
                "Reuse records must be objects.",
            ));
        }
        let memory = reuse["memory_id"]
            .as_str()
            .or_else(|| reuse["reference"]["memory_id"].as_str())
            .unwrap_or_default();
        let revision = reuse["revision"]
            .as_u64()
            .or_else(|| reuse["reference"]["revision"].as_u64());
        let invalid = latest
            .get(memory)
            .is_none_or(|current| revision != Some(current.revision))
            || statuses
                .get(memory)
                .is_some_and(|status| lifecycle_rank(*status) >= 2);
        if invalid && reuse["host_status"] != "stale" {
            reuse["host_status"] = json!("stale");
            delta.affected_reuse_ids.push(
                reuse["reuse_id"]
                    .as_str()
                    .or_else(|| reuse["id"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
    }
    let tasks: BTreeMap<String, bool> = source_rows(state, "tasks")
        .iter()
        .filter_map(|t| {
            t["id"].as_str().map(|id| {
                (
                    id.to_owned(),
                    !matches!(
                        t["state"].as_str(),
                        Some("cancelled" | "superseded" | "completed")
                    ),
                )
            })
        })
        .collect();
    let mut contracts: BTreeMap<String, Value> = BTreeMap::new();
    for contract in source_rows(state, "task_contracts") {
        let Some(task) = contract_task_id(contract) else {
            continue;
        };
        let task = task.to_owned();
        if contracts
            .get(&task)
            .is_none_or(|old| old["revision"].as_u64() <= contract["revision"].as_u64())
        {
            contracts.insert(task,json!({"id":contract["id"],"revision":contract["revision"],"content_hash":contract["content_hash"]}));
        }
    }
    let problem = state.get("problem_version").cloned();
    for pin in state
        .get_mut("memory_pins")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if !pin.is_object() {
            return Err(V2Error::new(
                "INVALID_STATE",
                "Task bindings must be objects.",
            ));
        }
        let memory = pin["reference"]["memory_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let task = pin["task_id"].as_str().unwrap_or_default();
        let valid = latest
            .get(&memory)
            .is_some_and(|v| pin["reference"]["revision"].as_u64() == Some(v.revision))
            && statuses.get(&memory) == Some(&MemoryLifecycle::Active)
            && tasks.get(task) == Some(&true)
            && contracts.get(task).is_some_and(|c| {
                *c == pin["contract_ref"]
                    && c["id"].as_str().is_some_and(|id| !id.is_empty())
                    && c["revision"].is_u64()
                    && c["content_hash"].as_str().is_some_and(|h| !h.is_empty())
            })
            && problem
                .as_ref()
                .is_none_or(|current| pin["problem_version"] == *current);
        if !valid && pin["status"] != "stale" {
            pin["status"] = json!("stale");
            delta.catalog_changed = true;
            delta.affected_memory_ids.push(memory);
        }
    }
    for fact in state
        .get_mut("facts")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let key = (
            "facts".to_owned(),
            fact["id"].as_str().unwrap_or_default().to_owned(),
        );
        if let Some(status) = source_map.get(&key).and_then(|id| statuses.get(id))
            && lifecycle_rank(*status) >= 2
            && fact["validity"] == "current"
        {
            fact["validity"] = json!(if *status == MemoryLifecycle::Withdrawn {
                "revoked"
            } else {
                "challenged"
            });
            fact["revision"] = json!(fact["revision"].as_u64().unwrap_or(0) + 1);
        }
    }
    delta.affected_memory_ids.sort();
    delta.affected_memory_ids.dedup();
    delta.affected_reuse_ids.sort();
    delta.affected_reuse_ids.dedup();
    Ok(delta)
}

use research_domain::project_memory::{MemoryChange, MemoryUserChange};

pub fn apply_user_change(
    state: &mut Value,
    change: &MemoryUserChange,
    key: &str,
) -> V2Result<MemoryDelta> {
    if key.trim().is_empty() || key.len() > 200 || change.reason.trim().is_empty() {
        return Err(V2Error::new(
            "MEMORY_INVALID_CHANGE",
            "A key and nonempty change reason are required.",
        ));
    }
    let payload_hash = hex::encode(Sha256::digest(serde_json::to_vec(change)?));
    if let Some(receipt) = source_rows(state, "memory_change_receipts")
        .iter()
        .find(|r| r["operation"] == "user_change" && r["key"] == key)
    {
        if receipt["payload_sha256"] != payload_hash {
            return Err(V2Error::new(
                "MEMORY_IDEMPOTENCY_CONFLICT",
                "Change key was reused with different content.",
            ));
        }
        return serde_json::from_value(receipt["result"].clone()).map_err(Into::into);
    }
    if state["memory_catalog_revision"].as_u64().unwrap_or(0) != change.expected_catalog_revision {
        return Err(V2Error::new(
            "MEMORY_CATALOG_CONFLICT",
            "The catalog changed; retain edits and reload.",
        ));
    }
    let history = history_snapshot(state, &change.reference.memory_id)?;
    let latest = history
        .last()
        .ok_or_else(|| V2Error::new("MEMORY_NOT_FOUND", "Memory not found."))?;
    if latest.revision != change.reference.revision {
        return Err(V2Error::new(
            "MEMORY_REVISION_CONFLICT",
            "The memory version changed.",
        ));
    }
    let change_id = format!(
        "mchange_{}",
        hex::encode(Sha256::digest(serde_json::to_vec(&(
            state["id"].clone(),
            key
        ))?))
    );
    let at = research_domain::research_v2::now();
    let before = state.clone();
    match &change.change {
        MemoryChange::Annotate { text } => {
            if text.trim().is_empty() || text.len() > 1024 * 1024 {
                return Err(V2Error::new(
                    "MEMORY_INVALID_CHANGE",
                    "Annotation must be nonempty and at most 1 MiB.",
                ));
            }
            let target = state["project_memories"]
                .as_array_mut()
                .and_then(|rows| {
                    rows.iter_mut().find(|v| {
                        v["memory_id"] == change.reference.memory_id
                            && v["revision"] == change.reference.revision
                    })
                })
                .ok_or_else(|| V2Error::new("MEMORY_NOT_FOUND", "Memory not found."))?;
            target["annotations"]
                .as_array_mut()
                .ok_or_else(|| V2Error::new("INVALID_STATE", "Annotations must be an array."))?
                .push(json!({"id":change_id,"text":text,"reason":change.reason,"created_at":at}));
        }
        MemoryChange::ReviseContent { text } => {
            if text.trim().is_empty() || text.len() > 1024 * 1024 {
                return Err(V2Error::new(
                    "MEMORY_INVALID_CHANGE",
                    "Revised content must be nonempty and at most 1 MiB.",
                ));
            }
            let candidate_id = format!("user-proposal-{change_id}");
            let run = source_rows(state, "runs")
                .iter()
                .find(|r| matches!(r["state"].as_str(), Some("running" | "waiting_human")));
            let proposal = json!({"id":candidate_id,"revision":1,"run_id":run.map(|r|r["id"].clone()),"control_epoch":run.map(|r|r["control_epoch"].clone()),"problem_version":state["problem_version"],"author_session_id":"user","source_type":"memory_user_revision","source_memory_ref":change.reference,"claim":text,"status":"draft","assurance":"unreviewed","assumptions_unknown_reason":"Revised conditions require independent review.","created_at":at});
            state
                .as_object_mut()
                .ok_or_else(|| V2Error::new("INVALID_STATE", "Project must be an object."))?
                .entry("candidates")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .ok_or_else(|| V2Error::new("INVALID_STATE", "Candidates must be an array."))?
                .push(proposal.clone());
            let mut revised = latest.clone();
            revised.revision = latest.revision.checked_add(1).ok_or_else(|| {
                V2Error::new("MEMORY_REVISION_OVERFLOW", "Memory revision exhausted.")
            })?;
            revised.supersedes_revision = Some(latest.revision);
            revised.kind = MemoryKind::Working;
            revised.title = format!("Revision: {}", latest.title)
                .chars()
                .take(120)
                .collect();
            revised.origin_problem_version = state["problem_version"].as_u64();
            revised.source_refs = vec![SourceRef {
                project_id: state["id"].as_str().unwrap_or_default().into(),
                collection: "candidates".into(),
                source_id: candidate_id,
                source_revision: Some(1),
                content_hash: Some(source_hash(&proposal)?),
                unavailable_reason: None,
            }];
            revised.body_ref = None;
            revised.assumption_refs.clear();
            revised.dependency_refs.clear();
            revised.assurance = json!("unreviewed");
            revised.provenance = BTreeMap::from([
                ("catalog_identity".into(), FieldProvenance::HostObserved),
                ("content".into(), FieldProvenance::UserSupplied),
            ]);
            revised.lifecycle = if lifecycle_rank(latest.lifecycle) >= 2 {
                latest.lifecycle
            } else {
                MemoryLifecycle::Active
            };
            for version in state["project_memories"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .filter(|v| {
                    v["memory_id"] == change.reference.memory_id && v["revision"] == latest.revision
                })
            {
                if lifecycle_rank(latest.lifecycle) < 2 {
                    version["lifecycle"] = json!("superseded");
                }
            }
            state["project_memories"]
                .as_array_mut()
                .ok_or_else(|| V2Error::new("INVALID_STATE", "Memory catalog must be an array."))?
                .push(serde_json::to_value(revised)?);
            for source in history.iter().flat_map(|v| &v.source_refs) {
                if let Some(record) = state
                    .get_mut(&source.collection)
                    .and_then(Value::as_array_mut)
                    .and_then(|rows| rows.iter_mut().find(|r| r["id"] == source.source_id))
                    && source_lifecycle(record) == MemoryLifecycle::Active
                {
                    let field = if source.collection == "facts" {
                        "validity"
                    } else {
                        "memory_validity"
                    };
                    record[field] = json!(if source.collection == "facts" {
                        "challenged"
                    } else {
                        "stale"
                    });
                    record["revision"] = json!(record["revision"].as_u64().unwrap_or(0) + 1);
                }
            }
        }
        MemoryChange::Withdraw | MemoryChange::MarkStale => {
            let withdrawn = matches!(change.change, MemoryChange::Withdraw);
            let lifecycle = if withdrawn {
                MemoryLifecycle::Withdrawn
            } else {
                MemoryLifecycle::Stale
            };
            for version in state["project_memories"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .filter(|v| v["memory_id"] == change.reference.memory_id)
            {
                let old: MemoryLifecycle = serde_json::from_value(version["lifecycle"].clone())?;
                version["lifecycle"] = serde_json::to_value(stronger(old, lifecycle))?;
            }
            for source in history.iter().flat_map(|v| &v.source_refs) {
                if source.project_id != state["id"].as_str().unwrap_or_default() {
                    return Err(V2Error::new(
                        "MEMORY_PROJECT_SCOPE",
                        "Source belongs to another project.",
                    ));
                }
                if let Some(record) = state
                    .get_mut(&source.collection)
                    .and_then(Value::as_array_mut)
                    .and_then(|rows| rows.iter_mut().find(|r| r["id"] == source.source_id))
                {
                    let field = if source.collection == "facts" {
                        "validity"
                    } else {
                        "memory_validity"
                    };
                    let flag = if withdrawn {
                        if source.collection == "facts" {
                            "revoked"
                        } else {
                            "withdrawn"
                        }
                    } else {
                        "stale"
                    };
                    if lifecycle_rank(source_lifecycle(record)) <= lifecycle_rank(lifecycle)
                        && record[field] != flag
                    {
                        let revision = record["revision"]
                            .as_u64()
                            .unwrap_or(0)
                            .checked_add(1)
                            .ok_or_else(|| {
                                V2Error::new(
                                    "MEMORY_REVISION_OVERFLOW",
                                    "Source revision exhausted.",
                                )
                            })?;
                        record[field] = json!(flag);
                        record["revision"] = json!(revision);
                    }
                }
            }
        }
        MemoryChange::Pin { task_id } => {
            validate_current_reference(state, &change.reference)?;
            let task = source_rows(state, "tasks")
                .iter()
                .find(|t| t["id"] == *task_id)
                .ok_or_else(|| {
                    V2Error::new(
                        "MEMORY_TASK_MISSING",
                        "Pin requires an existing project task.",
                    )
                })?;
            if matches!(
                task["state"].as_str(),
                Some("cancelled" | "superseded" | "completed")
            ) {
                return Err(V2Error::new(
                    "MEMORY_TASK_INACTIVE",
                    "Pin requires a current task.",
                ));
            }
            let contract = source_rows(state, "task_contracts")
                .iter()
                .filter(|c| contract_task_id(c) == Some(task_id.as_str()))
                .max_by_key(|c| c["revision"].as_u64())
                .ok_or_else(|| {
                    V2Error::new(
                        "MEMORY_CONTRACT_REQUIRED",
                        "Pin requires a current versioned task contract.",
                    )
                })?;
            let contract_ref = json!({"id":contract["id"],"revision":contract["revision"],"content_hash":contract["content_hash"]});
            let binding = json!({"id":change_id,"reference":change.reference,"task_id":task_id,"contract_ref":contract_ref,"problem_version":state["problem_version"],"status":"active","created_at":at});
            let pins = state["memory_pins"]
                .as_array_mut()
                .ok_or_else(|| V2Error::new("INVALID_STATE", "Pins must be an array."))?;
            pins.retain(|p| {
                !(p["reference"]["memory_id"] == change.reference.memory_id
                    && p["task_id"] == *task_id)
            });
            pins.push(binding);
        }
        MemoryChange::Unpin { task_id } => {
            state["memory_pins"]
                .as_array_mut()
                .ok_or_else(|| V2Error::new("INVALID_STATE", "Pins must be an array."))?
                .retain(|p| {
                    !(p["reference"]["memory_id"] == change.reference.memory_id
                        && p["task_id"] == *task_id)
                });
        }
    }
    let mut result = MemoryDelta {
        catalog_changed: true,
        affected_memory_ids: vec![change.reference.memory_id.clone()],
        affected_reuse_ids: vec![],
    };
    for _ in 0..2 {
        let synced = sync_sources(&before, state)?;
        result
            .affected_memory_ids
            .extend(synced.affected_memory_ids);
        let propagated = reconcile_dependencies(state)?;
        result
            .affected_memory_ids
            .extend(propagated.affected_memory_ids);
        result
            .affected_reuse_ids
            .extend(propagated.affected_reuse_ids);
    }
    result.catalog_changed = before["project_memories"] != state["project_memories"]
        || before["memory_pins"] != state["memory_pins"];
    result.affected_memory_ids.sort();
    result.affected_memory_ids.dedup();
    result.affected_reuse_ids.sort();
    result.affected_reuse_ids.dedup();
    state["memory_change_receipts"].as_array_mut().ok_or_else(||V2Error::new("INVALID_STATE","Change receipts must be an array."))?.push(json!({"id":change_id,"operation":"user_change","key":key,"payload_sha256":payload_hash,"target":change.reference,"reason":change.reason,"result":result,"created_at":at}));
    Ok(result)
}

pub fn validate_current_reference(state: &Value, reference: &MemoryRef) -> V2Result<MemoryVersion> {
    let mut current = state.clone();
    reconcile_dependencies(&mut current)?;
    let latest = versions(&current)?
        .into_iter()
        .filter(|v| v.memory_id == reference.memory_id)
        .max_by_key(|v| v.revision)
        .ok_or_else(|| V2Error::new("MEMORY_NOT_FOUND", "Memory not found in this project."))?;
    if latest.revision != reference.revision {
        return Err(V2Error::new(
            "MEMORY_REVISION_CONFLICT",
            "Use the current explicit memory version.",
        ));
    }
    if latest.lifecycle != MemoryLifecycle::Active {
        return Err(V2Error::new(
            "MEMORY_REFERENCE_INACTIVE",
            "Memory is withdrawn, stale or requires rechecking.",
        ));
    }
    if latest.source_refs.is_empty() {
        return Err(V2Error::new(
            "MEMORY_SOURCE_MISSING",
            "Memory lacks an exact source identity.",
        ));
    }
    for source in &latest.source_refs {
        resolve_source(state, source)?;
    }
    Ok(latest)
}

/// Reject raw history edits before any source derivation or typed deserialization.
pub(crate) fn guard_immutable_history(before: &Value, after: &Value) -> V2Result<()> {
    let versions = after["project_memories"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    for old in before["project_memories"].as_array().into_iter().flatten() {
        let Some(new) = versions
            .iter()
            .find(|new| new["memory_id"] == old["memory_id"] && new["revision"] == old["revision"])
        else {
            return Err(V2Error::new(
                "MEMORY_IMMUTABLE_HISTORY",
                "Memory versions cannot be deleted.",
            ));
        };
        let mut old_content = old.clone();
        let mut new_content = new.clone();
        for name in ["lifecycle", "annotations"] {
            if let Some(fields) = old_content.as_object_mut() {
                fields.remove(name);
            }
            if let Some(fields) = new_content.as_object_mut() {
                fields.remove(name);
            }
        }
        if old_content != new_content {
            return Err(V2Error::new(
                "MEMORY_IMMUTABLE_HISTORY",
                "Memory content cannot be rewritten.",
            ));
        }
    }
    Ok(())
}

fn additional_dependencies(
    state: &Value,
    record: &Value,
    collection: &str,
    source_map: &BTreeMap<(String, String), String>,
    revisions: &BTreeMap<String, u64>,
) -> (Vec<MemoryRef>, MemoryLifecycle) {
    let mut dependencies = Vec::new();
    let mut lifecycle = MemoryLifecycle::Active;
    if collection == "facts" {
        let candidate = source_rows(state, "candidates")
            .iter()
            .find(|c| c["id"] == record["candidate_id"]);
        if let Some(candidate) = candidate {
            for id in source_rows(candidate, "memory_reuse_ids") {
                if source_rows(state, "memory_reuses")
                    .iter()
                    .find(|r| r["reuse_id"] == *id)
                    .is_none_or(|r| validate_condition_basis(state, r).is_err())
                {
                    lifecycle = stronger(lifecycle, MemoryLifecycle::Stale);
                }
            }
        }
        let mut refs = source_rows(record, "memory_dependency_refs").to_vec();
        if refs.is_empty()
            && let Some(candidate) = candidate
        {
            for id in source_rows(candidate, "memory_reuse_ids") {
                if let Some(reuse) = source_rows(state, "memory_reuses")
                    .iter()
                    .find(|r| r["reuse_id"] == *id)
                {
                    refs.push(reuse["reference"].clone());
                } else {
                    lifecycle = stronger(lifecycle, MemoryLifecycle::NeedsRecheck);
                }
            }
        }
        for reference in refs {
            if let Ok(reference) = serde_json::from_value::<MemoryRef>(reference) {
                if revisions.get(&reference.memory_id) != Some(&reference.revision) {
                    lifecycle = stronger(lifecycle, MemoryLifecycle::Stale);
                }
                dependencies.push(reference);
            } else {
                lifecycle = stronger(lifecycle, MemoryLifecycle::NeedsRecheck);
            }
        }
    }
    if collection == "memory_experiments" {
        let Ok(submission) = serde_json::from_value::<
            research_domain::project_memory::ExperimentSubmission,
        >(record["submission"].clone()) else {
            return (dependencies, MemoryLifecycle::NeedsRecheck);
        };
        let mut artifacts = vec![submission.program_ref];
        artifacts.extend(submission.input_refs);
        artifacts.extend(submission.result_refs);
        artifacts.extend(submission.verification_refs);
        for field in [
            submission.parameters,
            submission.seeds,
            submission.environment,
            submission.command,
            submission.exit_code,
            submission.started_at,
            submission.ended_at,
        ] {
            artifacts.extend(field.evidence_refs);
        }
        for artifact in artifacts {
            let Some(current) = source_rows(state, "artifacts")
                .iter()
                .find(|a| a["id"] == artifact.id)
            else {
                lifecycle = stronger(lifecycle, MemoryLifecycle::NeedsRecheck);
                continue;
            };
            let status = source_lifecycle(current);
            if status != MemoryLifecycle::Active || current["sha256"] != artifact.sha256 {
                lifecycle = stronger(lifecycle, MemoryLifecycle::Stale);
            }
            if let Some(memory) = source_map.get(&("artifacts".into(), artifact.id)) {
                dependencies.push(MemoryRef {
                    memory_id: memory.clone(),
                    revision: revisions[memory],
                });
            }
        }
    }
    if collection == "memory_entries" {
        let exact = source_rows(record, "exact_sources");
        if exact.is_empty() {
            lifecycle = stronger(lifecycle, MemoryLifecycle::NeedsRecheck);
        }
        for frozen in exact {
            let source = &frozen["source"];
            let id = source["id"].as_str().unwrap_or_default();
            let mut found = Vec::new();
            for kind in [
                "nodes",
                "facts",
                "artifacts",
                "proof_checkpoints",
                "memory_entries",
                "memory_experiments",
                "candidates",
            ] {
                if let Some(current) = source_rows(state, kind).iter().find(|r| r["id"] == id) {
                    found.push((kind, current));
                }
            }
            if found.len() != 1 {
                lifecycle = stronger(lifecycle, MemoryLifecycle::NeedsRecheck);
                continue;
            }
            let (kind, current) = found[0];
            if source_lifecycle(current) != MemoryLifecycle::Active || current != source {
                lifecycle = stronger(lifecycle, MemoryLifecycle::Stale);
            }
            if let Some(memory) = source_map.get(&(kind.into(), id.into())) {
                dependencies.push(MemoryRef {
                    memory_id: memory.clone(),
                    revision: revisions[memory],
                });
            }
        }
    }
    (dependencies, lifecycle)
}

use research_domain::project_memory::ReusePurpose;

/// Purpose and memory kind must agree; a finite experiment never becomes a general premise.
pub fn check_reuse_purpose(purpose: ReusePurpose, kind: MemoryKind) -> V2Result<()> {
    let allowed = match purpose {
        ReusePurpose::ProofPremise => kind == MemoryKind::Conclusion,
        ReusePurpose::ExperimentReference => kind == MemoryKind::Experiment,
        ReusePurpose::MaterialReference => kind != MemoryKind::Experiment,
    };
    if allowed {
        return Ok(());
    }
    let (code, message) = match purpose {
        ReusePurpose::ProofPremise => (
            "MEMORY_ASSURANCE_INSUFFICIENT",
            "Only an admitted conclusion may be reused as a proof premise.",
        ),
        ReusePurpose::ExperimentReference => (
            "MEMORY_PURPOSE_MISMATCH",
            "An experiment reference requires an experiment record.",
        ),
        ReusePurpose::MaterialReference => (
            "MEMORY_PURPOSE_MISMATCH",
            "An experiment record is referenced as an experiment, not as material.",
        ),
    };
    Err(V2Error::new(code, message))
}

/// Host task pins are required even when the model omits all memory fields.
pub fn validate_candidate_memory_bindings(state: &Value, candidate: &Value) -> V2Result<()> {
    for field in ["memory_ids", "memory_reuse_ids"] {
        if candidate.get(field).is_some_and(|v| {
            v.as_array()
                .is_none_or(|a| a.iter().any(|v| !v.is_string()))
        }) {
            return Err(V2Error::new(
                "MEMORY_REUSE_INVALID",
                "Memory references must be string arrays.",
            ));
        }
    }
    let author = source_rows(state, "sessions")
        .iter()
        .find(|s| s["id"] == candidate["author_session_id"]);
    let task = author.map_or(&candidate["task_id"], |s| &s["task_id"]);
    let contract = author.map_or(
        &candidate["memory_contract_ref"],
        |s| &s["task_contract_ref"],
    );
    let declared = source_rows(candidate, "memory_reuse_ids");
    let covers = |reference: &Value| {
        declared.iter().any(|id| {
            source_rows(state, "memory_reuses")
                .iter()
                .any(|r| (r["reuse_id"] == *id || r["id"] == *id) && r["reference"] == *reference)
        })
    };
    for pin in source_rows(state, "memory_pins").iter().filter(|p| {
        p["status"] == "active" && p["task_id"] == *task && p["contract_ref"] == *contract
    }) {
        if !covers(&pin["reference"]) {
            return Err(V2Error::new(
                "MEMORY_REUSE_REQUIRED",
                "A host-pinned memory requires an explicit reuse record for this task.",
            ));
        }
    }
    for memory in source_rows(candidate, "memory_ids") {
        if !declared.iter().any(|id| {
            source_rows(state, "memory_reuses")
                .iter()
                .any(|r| (r["reuse_id"] == *id || r["id"] == *id) && r["memory_id"] == *memory)
        }) {
            return Err(V2Error::new(
                "MEMORY_REUSE_REQUIRED",
                "An explicitly referenced memory requires a reuse record.",
            ));
        }
    }
    Ok(())
}

/// Final admission re-check for explicit memory reuse. Pure state rule, callable without core or UI.
/// Historical receipts remain auditable, including records written before the flag existed.
#[must_use]
pub fn receipt_is_historical(state: &Value, receipt: &Value) -> bool {
    receipt["historical_only"] == true
        || receipt["prepared_invocation_id"]
            .as_str()
            .or_else(|| receipt["invocation_id"].as_str())
            .is_some_and(|id| {
                source_rows(state, "invocation_records")
                    .iter()
                    .any(|call| call["id"] == id && call["status"] == "stale")
            })
}

pub fn validate_reuse_for_admission(state: &Value, candidate: &Value) -> V2Result<()> {
    validate_candidate_memory_bindings(state, candidate)?;
    let declared = candidate["memory_reuse_ids"].as_array();
    if let Some(items) = declared
        && items.iter().any(|v| !v.is_string())
    {
        return Err(V2Error::new(
            "MEMORY_REUSE_INVALID",
            "Reuse references must be strings.",
        ));
    }
    for id in declared.into_iter().flatten() {
        let id = id.as_str().unwrap_or_default();
        let record = source_rows(state, "memory_reuses")
            .iter()
            .find(|r| r["reuse_id"] == id || r["id"] == id)
            .ok_or_else(|| {
                V2Error::new(
                    "MEMORY_REUSE_MISSING",
                    "Referenced reuse record does not exist.",
                )
            })?;
        if record["session_id"] != candidate["author_session_id"]
            || record["task_id"] != candidate["task_id"]
            || record["contract_ref"] != candidate["memory_contract_ref"]
        {
            return Err(V2Error::new(
                "MEMORY_REUSE_BINDING_MISMATCH",
                "Reuse belongs to another author or task contract.",
            ));
        }
        if let Some(author) = source_rows(state, "sessions")
            .iter()
            .find(|r| r["id"] == candidate["author_session_id"])
            && (author["task_id"] != candidate["task_id"]
                || author["task_contract_ref"] != candidate["memory_contract_ref"])
        {
            return Err(V2Error::new(
                "MEMORY_REUSE_BINDING_MISMATCH",
                "The author's task contract changed after submission.",
            ));
        }
        if record["problem_version"] != state["problem_version"] {
            return Err(V2Error::new(
                "MEMORY_REUSE_STALE_PROBLEM",
                "Reuse belongs to another question version; resubmit it under the current question.",
            ));
        }
        if record["candidate_id"] != candidate["id"] {
            return Err(V2Error::new(
                "MEMORY_REUSE_NOT_BOUND",
                "Reuse record is not bound to this candidate.",
            ));
        }
        if record["host_status"] != "eligible" {
            return Err(V2Error::new(
                "MEMORY_REUSE_NOT_ELIGIBLE",
                "Reuse record is blocked or stale.",
            ));
        }
        let receipt_ids = source_rows(record, "read_receipt_ids");
        if source_rows(state, "memory_read_receipts")
            .iter()
            .any(|receipt| {
                receipt_ids
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|id| receipt["receipt_id"] == id || receipt["id"] == id)
                    && receipt_is_historical(state, receipt)
            })
        {
            return Err(V2Error::new(
                "MEMORY_RECEIPT_STALE",
                "A superseded invocation cannot supply evidence for admission.",
            ));
        }
        if record["review_status"] != "accepted" {
            return Err(V2Error::new(
                "MEMORY_REUSE_REVIEW_REQUIRED",
                "Independent mathematical review of the reuse is required.",
            ));
        }
        let review_id = record["review_id"].as_str().unwrap_or_default();
        let reviewed = source_rows(state, "reviews").iter().any(|r| {
            r["id"] == review_id
                && r["candidate_id"] == candidate["id"]
                && r["snapshot_hash"] == candidate["snapshot_hash"]
                && r["state"] == "completed"
                && r["verdict"] == "accepted"
        });
        if !reviewed {
            return Err(V2Error::new(
                "MEMORY_REUSE_REVIEW_REQUIRED",
                "The reuse review does not match this candidate snapshot.",
            ));
        }
        let reference: MemoryRef = serde_json::from_value(record["reference"].clone())
            .map_err(|_| V2Error::new("MEMORY_REUSE_INVALID", "Reuse reference is malformed."))?;
        validate_condition_basis(state, record)?;
        let version = validate_current_reference(state, &reference)?;
        let purpose: ReusePurpose = serde_json::from_value(record["intended_use"].clone())
            .map_err(|_| V2Error::new("MEMORY_REUSE_INVALID", "Reuse purpose is malformed."))?;
        check_reuse_purpose(purpose, version.kind)?;
        if purpose == ReusePurpose::ExperimentReference
            && (!version.source_refs.iter().any(|source| {
                source.collection == "memory_experiments"
                    && resolve_source(state, source)
                        .is_ok_and(|r| experiment_evidence_complete(state, &r))
            }) || record["coverage"]["full_body"] != true
                || record["coverage"]["status"] != "confirmed")
        {
            return Err(V2Error::new(
                "MEMORY_EXPERIMENT_EVIDENCE_MISSING",
                "Experiment reuse needs actual supplied input/result/parameter evidence, not a reference manifest.",
            ));
        }

        for obligation in record["obligations"].as_array().into_iter().flatten() {
            if obligation["key"] == true && obligation["resolved"] != true {
                return Err(V2Error::new(
                    "MEMORY_REUSE_OBLIGATION_OPEN",
                    "A key reuse obligation is unresolved.",
                ));
            }
        }
    }
    let declared_ids: Vec<&str> = declared
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    for memory_id in candidate["memory_ids"].as_array().into_iter().flatten() {
        let covered = declared_ids.iter().any(|id| {
            source_rows(state, "memory_reuses").iter().any(|r| {
                (r["reuse_id"] == *id || r["id"] == *id)
                    && r["memory_id"] == *memory_id
                    && r["candidate_id"] == candidate["id"]
            })
        });
        if !covered {
            return Err(V2Error::new(
                "MEMORY_REUSE_REQUIRED",
                "An explicitly referenced memory requires a reuse record.",
            ));
        }
    }
    Ok(())
}

/// Resolve only project business evidence; never arbitrary private host artifacts.
pub fn condition_basis_snapshot(state: &Value, id: &str) -> V2Result<Value> {
    fn current_fact(
        state: &Value,
        id: &str,
        path: &mut std::collections::BTreeSet<String>,
    ) -> bool {
        if !path.insert(id.into()) {
            return false;
        }
        let valid = source_rows(state, "facts")
            .iter()
            .find(|f| f["id"] == id)
            .is_some_and(|f| {
                f["validity"] == "current"
                    && f["problem_version"] == state["problem_version"]
                    && source_rows(f, "dependency_ids")
                        .iter()
                        .all(|d| d.as_str().is_some_and(|id| current_fact(state, id, path)))
            });
        path.remove(id);
        valid
    }
    fn references(value: &Value, ids: &mut std::collections::BTreeSet<String>) {
        if let Some(object) = value.as_object() {
            for (k, v) in object {
                if matches!(
                    k.as_str(),
                    "artifact_id"
                        | "body_artifact_id"
                        | "proof_artifact_id"
                        | "source_artifact_id"
                        | "statement_artifact_id"
                ) && let Some(id) = v.as_str()
                {
                    ids.insert(id.into());
                }
                if matches!(
                    k.as_str(),
                    "program_ref"
                        | "input_refs"
                        | "result_refs"
                        | "verification_refs"
                        | "evidence_refs"
                        | "draft_artifact_refs"
                ) {
                    for item in v.as_array().map_or_else(|| vec![v], |a| a.iter().collect()) {
                        if let Some(id) = item["id"].as_str() {
                            ids.insert(id.into());
                        }
                    }
                }
                references(v, ids);
            }
        } else if let Some(items) = value.as_array() {
            for item in items {
                references(item, ids);
            }
        }
    }
    let (collection, source) = if id == "current_problem" {
        (
            "problem",
            json!({"problem":state["problem"],"problem_spec":state["problem_spec"],"problem_version":state["problem_version"]}),
        )
    } else {
        [
            "facts",
            "nodes",
            "statements",
            "proof_checkpoints",
            "memory_entries",
            "memory_experiments",
            "artifacts",
        ]
        .iter()
        .find_map(|c| {
            source_rows(state, c)
                .iter()
                .find(|r| r["id"] == id)
                .map(|r| (*c, r.clone()))
        })
        .ok_or_else(|| {
            V2Error::new(
                "MEMORY_CONDITION_REFERENCE_MISSING",
                "Current basis is not an allowed project source.",
            )
        })?
    };
    if source_lifecycle(&source) != MemoryLifecycle::Active
        || source["problem_version"]
            .as_u64()
            .is_some_and(|v| Some(v) != state["problem_version"].as_u64())
        || (collection == "facts"
            && !current_fact(state, id, &mut std::collections::BTreeSet::new()))
    {
        return Err(V2Error::new(
            "MEMORY_CONDITION_BASIS_STALE",
            "Current condition basis is no longer valid.",
        ));
    }
    let mut ids = std::collections::BTreeSet::new();
    if collection == "artifacts" {
        ids.insert(id.to_owned());
    }
    references(&source, &mut ids);
    let mut artifacts = Vec::new();
    for artifact_id in ids {
        let artifact = source_rows(state, "artifacts")
            .iter()
            .find(|a| a["id"] == artifact_id)
            .ok_or_else(|| {
                V2Error::new(
                    "MEMORY_CONDITION_REFERENCE_MISSING",
                    "Basis artifact is missing.",
                )
            })?;
        let public = artifact["source_type"] == "user_import"
            || [
                "facts",
                "nodes",
                "proof_checkpoints",
                "memory_entries",
                "memory_experiments",
            ]
            .iter()
            .any(|c| {
                source_rows(state, c).iter().any(|r| {
                    let mut refs = std::collections::BTreeSet::new();
                    references(r, &mut refs);
                    refs.contains(&artifact_id)
                })
            });
        if !public
            || source_lifecycle(artifact) != MemoryLifecycle::Active
            || !artifact["sha256"].is_string()
        {
            return Err(V2Error::new(
                "MEMORY_SOURCE_FORBIDDEN",
                "Current basis cannot use private or inactive host artifacts.",
            ));
        }
        artifacts.push(json!({"id":artifact["id"],"sha256":artifact["sha256"]}));
    }
    let text = if collection == "artifacts" {
        String::new()
    } else if collection == "problem" {
        source.to_string()
    } else {
        ["exact_statement", "claim", "text", "body"]
            .iter()
            .find_map(|k| source[*k].as_str())
            .map_or_else(|| source.to_string(), str::to_owned)
    };
    Ok(
        json!({"reference_id":id,"collection":collection,"source_sha256":source_hash(&source)?,"source_revision":source["revision"],"problem_version":state["problem_version"],"text":text,"assurance":source.get("assurance").cloned().unwrap_or(json!("unreviewed")),"artifact_refs":artifacts}),
    )
}

/// Check frozen current basis independently at admission and on every dependency reconciliation.
pub fn validate_condition_basis(state: &Value, reuse: &Value) -> V2Result<()> {
    if reuse["intended_use"] == "proof_premise"
        && source_rows(reuse, "conditions_mapping").is_empty()
    {
        return Err(V2Error::new(
            "MEMORY_CONDITION_REFERENCE_REQUIRED",
            "A proof-premise application needs exact current condition evidence.",
        ));
    }
    let mut required = std::collections::BTreeSet::new();
    for mapping in source_rows(reuse, "conditions_mapping") {
        if source_rows(mapping, "references").is_empty() {
            return Err(V2Error::new(
                "MEMORY_CONDITION_REFERENCE_REQUIRED",
                "Asserted condition mappings need exact current evidence IDs.",
            ));
        }
        for id in source_rows(mapping, "references") {
            required.insert(id.as_str().ok_or_else(|| {
                V2Error::new(
                    "MEMORY_CONDITION_REFERENCE_MISSING",
                    "Basis IDs must be strings.",
                )
            })?);
        }
    }
    let frozen = source_rows(reuse, "current_basis");
    if frozen.len() != required.len() {
        return Err(V2Error::new(
            "MEMORY_CONDITION_BASIS_STALE",
            "Frozen current basis is incomplete.",
        ));
    }
    for id in required {
        let saved = frozen
            .iter()
            .find(|b| b["reference_id"] == id)
            .ok_or_else(|| {
                V2Error::new(
                    "MEMORY_CONDITION_BASIS_STALE",
                    "Frozen current evidence is missing.",
                )
            })?;
        let fresh = condition_basis_snapshot(state, id)?;
        let Some(fresh_object) = fresh.as_object() else {
            return Err(V2Error::new(
                "MEMORY_CONDITION_BASIS_STALE",
                "Current condition evidence is unreadable.",
            ));
        };
        if fresh_object.iter().any(|(k, v)| saved[k] != *v) {
            return Err(V2Error::new(
                "MEMORY_CONDITION_BASIS_STALE",
                "Current condition evidence changed since freezing.",
            ));
        }
        for artifact in source_rows(saved, "artifact_refs") {
            if !source_rows(saved, "frozen_artifacts").iter().any(|body| {
                body["id"] == artifact["id"]
                    && body["sha256"] == artifact["sha256"]
                    && body["text"].as_str().is_some_and(|text| {
                        hex::encode(Sha256::digest(text.as_bytes())) == artifact["sha256"]
                    })
            }) {
                return Err(V2Error::new(
                    "MEMORY_CONDITION_BASIS_STALE",
                    "Exact condition artifact bytes were not frozen.",
                ));
            }
        }
    }
    Ok(())
}

/// A serialized experiment reference list is not delivery of its numerical evidence.
#[must_use]
pub fn experiment_evidence_complete(state: &Value, record: &Value) -> bool {
    let Ok(submission) = serde_json::from_value::<
        research_domain::project_memory::ExperimentSubmission,
    >(record["submission"].clone()) else {
        return false;
    };
    if submission.result_refs.is_empty() {
        return false;
    }
    let mut refs = vec![submission.program_ref];
    refs.extend(submission.input_refs);
    refs.extend(submission.result_refs);
    refs.extend(submission.verification_refs);
    for field in [
        submission.parameters,
        submission.seeds,
        submission.environment,
        submission.command,
        submission.exit_code,
        submission.started_at,
        submission.ended_at,
    ] {
        refs.extend(field.evidence_refs);
    }
    refs.iter().all(|reference| {
        source_rows(state, "artifacts").iter().any(|a| {
            a["id"] == reference.id
                && a["sha256"] == reference.sha256
                && source_lifecycle(a) == MemoryLifecycle::Active
        }) && source_rows(record, "frozen_artifacts").iter().any(|a| {
            a["id"] == reference.id
                && a["sha256"] == reference.sha256
                && a["text"].as_str().is_some_and(|text| {
                    hex::encode(Sha256::digest(text.as_bytes())) == reference.sha256
                })
        })
    })
}
