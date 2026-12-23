use crate::research_v2::{V2Error, V2Store};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

async fn legacy_store() -> (tempfile::TempDir, V2Store, Value) {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("state.sqlite");
    let store = V2Store::connect(&db, &temp.path().join("data"))
        .await
        .unwrap();
    let mut legacy = store
        .create_project(json!({"problem":"legacy memory fixture"}), "create")
        .await
        .unwrap();
    let fields = legacy.as_object_mut().unwrap();
    for name in [
        "project_memory_schema_version",
        "memory_catalog_revision",
        "project_memories",
        "memory_experiments",
        "memory_requests",
        "memory_read_receipts",
        "memory_reuses",
        "memory_pins",
        "memory_change_receipts",
    ] {
        fields.remove(name);
    }
    // Fixture construction only; all observations below use the public store API.
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db.display()))
        .await
        .unwrap();
    sqlx::query("UPDATE v2_projects SET document=? WHERE id=?")
        .bind(legacy.to_string())
        .bind(legacy["id"].as_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    (temp, store, legacy)
}

#[tokio::test]
async fn pmem_legacy_read_is_readonly() {
    let (temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    let events = store.events(id, 0).await.unwrap();
    assert_eq!(store.read(id).await.unwrap(), legacy);
    let reopened = V2Store::connect(&temp.path().join("state.sqlite"), &temp.path().join("data"))
        .await
        .unwrap();
    assert_eq!(reopened.read(id).await.unwrap(), legacy);
    assert_eq!(reopened.events(id, 0).await.unwrap(), events);
}

#[tokio::test]
async fn pmem_initialize_idempotent() {
    // Break caught: missing initialization, initializing failed writes, or repeated no-op revisions.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    assert!(
        store
            .mutate(id, "fixture.failure", None, |state| {
                state["title"] = json!("must roll back");
                Err(V2Error::new("INJECTED", "failed transaction"))
            })
            .await
            .is_err()
    );
    assert_eq!(store.read(id).await.unwrap(), legacy);
    store
        .mutate(id, "fixture.success", None, |_| Ok(Value::Null))
        .await
        .unwrap();
    let initialized = store.read(id).await.unwrap();
    assert_eq!(initialized["project_memory_schema_version"], 1);
    assert_eq!(initialized["memory_catalog_revision"], 0);
    assert_eq!(initialized["project_memories"], json!([]));
    store
        .mutate(id, "fixture.replay", None, |_| Ok(Value::Null))
        .await
        .unwrap();
    assert_eq!(store.read(id).await.unwrap(), initialized);
}

#[tokio::test]
async fn pmem_mutate_synchronizes_sources_once_per_change() {
    // Break caught: mutate runs sync_sources/reconcile_dependencies twice per commit.
    // Both passes are idempotent, so the observable contract is one version per source
    // and exactly one catalog revision advance for a single change.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    store
        .mutate(id, "fixture.material", None, |state| {
            state["artifacts"] = json!([
                {"id":"a1","name":"first material","source_type":"user_import","sha256":"00","created_at":"2026-12-11T00:00:00Z"},
                {"id":"a2","name":"second material","source_type":"user_import","sha256":"00","created_at":"2026-12-11T00:00:01Z"}
            ]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let snapshot = store.read(id).await.unwrap();
    assert_eq!(snapshot["memory_catalog_revision"], 1);
    let memories = snapshot["project_memories"].as_array().unwrap();
    assert_eq!(memories.len(), 2);
    assert!(memories.iter().all(|version| version["revision"] == 1));
    let mut sources: Vec<_> = memories
        .iter()
        .map(|version| version["source_refs"][0]["source_id"].as_str().unwrap())
        .collect();
    sources.sort_unstable();
    assert_eq!(sources, ["a1", "a2"]);
    store
        .mutate(id, "fixture.noop", None, |_| Ok(Value::Null))
        .await
        .unwrap();
    assert_eq!(store.read(id).await.unwrap(), snapshot);
}

#[tokio::test]
async fn pmem_versions_append_only() {
    // Break caught: a successful transaction can erase or rewrite a historical body.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    store
        .mutate(id, "fixture.initialize", None, |_| Ok(Value::Null))
        .await
        .unwrap();
    store
        .mutate(id, "fixture.register", None, |state| {
            state["project_memories"] = json!([{
                "memory_id":"m1", "revision":1, "project_id":id, "kind":"material",
                "identity_key":"material-source-1", "title":"原文", "tags":[],
                "created_at":"2026-12-10T00:00:00Z", "supersedes_revision":null,
                "origin_problem_version":1, "source_refs":[], "body_ref":null,
                "assumption_refs":[], "dependency_refs":[], "provenance":{},
                "lifecycle":"active", "assurance":"unreviewed", "annotations":[]
            }]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let before = store.read(id).await.unwrap();
    for delete in [false, true] {
        let error = store
            .mutate(id, "fixture.tamper", None, |state| {
                if delete {
                    state["project_memories"] = json!([]);
                } else {
                    state["project_memories"][0]["body_ref"] = json!({"text":"rewritten"});
                }
                Ok(Value::Null)
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, "MEMORY_IMMUTABLE_HISTORY");
        assert_eq!(store.read(id).await.unwrap(), before);
    }
}

fn memory_version(id: &str, revision: u64) -> Value {
    json!({"memory_id":id,"revision":revision,"project_id":"p1","kind":"material",
        "identity_key":format!("source-{id}"),"title":"中文目录","tags":["algebra"],
        "created_at":"2026-12-10T00:00:00Z","supersedes_revision":if revision > 1 { Some(revision-1) } else { None },
        "origin_problem_version":1,"source_refs":[],"body_ref":null,"assumption_refs":[],
        "dependency_refs":[],"provenance":{},"lifecycle":"active","assurance":"unreviewed","annotations":[]})
}

#[test]
fn pmem_stable_pagination_latest_versions_and_exact_filters() {
    use crate::project_memory::list_snapshot;
    use research_domain::project_memory::{MemoryFilter, MemoryKind};
    // Break caught: omitted pages, duplicate historical versions, or fuzzy/ignored filters.
    let mut entries: Vec<Value> = (0..23)
        .rev()
        .map(|n| memory_version(&format!("m{n:02}"), 1))
        .collect();
    let mut latest = memory_version("m00", 2);
    latest["title"] = json!("修订中文目录");
    entries.push(latest);
    let state = json!({"project_memories":entries,"memory_catalog_revision":4});
    let first = list_snapshot(&state, &MemoryFilter::default()).unwrap();
    assert_eq!(first.items.len(), 20);
    assert_eq!(first.catalog_revision, 4);
    assert_eq!(first.items[0].memory_id, "m00");
    assert_eq!(first.items[0].revision, 2);
    let second = list_snapshot(
        &state,
        &MemoryFilter {
            cursor: first.next_cursor,
            ..MemoryFilter::default()
        },
    )
    .unwrap();
    assert_eq!(
        second
            .items
            .iter()
            .map(|v| v.memory_id.as_str())
            .collect::<Vec<_>>(),
        vec!["m20", "m21", "m22"]
    );
    assert!(second.next_cursor.is_none());
    for filter in [
        MemoryFilter {
            kinds: vec![MemoryKind::Conclusion],
            ..MemoryFilter::default()
        },
        MemoryFilter {
            tags: vec!["alg".into()],
            ..MemoryFilter::default()
        },
    ] {
        assert_eq!(list_snapshot(&state, &filter).unwrap().items.len(), 0);
    }
}

#[tokio::test]
async fn pmem_page_snapshot_changed() {
    use crate::project_memory::list_snapshot;
    use research_domain::project_memory::MemoryFilter;
    // Break caught: stale cursors accepted or unrelated receipts invalidate pagination.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    store
        .mutate(id, "fixture.initialize", None, |_| Ok(Value::Null))
        .await
        .unwrap();
    store
        .mutate(id, "fixture.register", None, |state| {
            state["project_memories"] = json!([memory_version("m00", 1), memory_version("m01", 1)]);
            for version in state["project_memories"].as_array_mut().unwrap() {
                version["project_id"] = json!(id);
            }
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let first = list_snapshot(
        &store.read(id).await.unwrap(),
        &MemoryFilter {
            limit: 1,
            ..MemoryFilter::default()
        },
    )
    .unwrap();
    let next = MemoryFilter {
        limit: 1,
        cursor: first.next_cursor.clone(),
        ..MemoryFilter::default()
    };
    store
        .mutate(id, "fixture.receipt", None, |state| {
            state["memory_read_receipts"] = json!([{"id":"unrelated"}]);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let after_receipt = store.read(id).await.unwrap();
    assert_eq!(
        list_snapshot(&after_receipt, &next).unwrap().items[0].memory_id,
        "m01"
    );
    assert_eq!(
        after_receipt["memory_catalog_revision"],
        first.catalog_revision
    );
    store
        .mutate(id, "fixture.append", None, |state| {
            let mut next = memory_version("m00", 2);
            next["project_id"] = json!(id);
            state["project_memories"].as_array_mut().unwrap().push(next);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let after_append = store.read(id).await.unwrap();
    assert_eq!(
        list_snapshot(&after_append, &next).unwrap_err().code,
        "MEMORY_CURSOR_STALE"
    );
    assert_eq!(
        after_append["memory_catalog_revision"],
        first.catalog_revision + 1
    );
}

#[test]
fn pmem_page_limits_and_filter_bound_cursor() {
    use crate::project_memory::list_snapshot;
    use research_domain::project_memory::MemoryFilter;
    // Break caught: accepting out-of-contract sizes or continuing a cursor with different filters.
    let state = json!({"project_memories":[memory_version("m00",1),memory_version("m01",1)],"memory_catalog_revision":1});
    for limit in [0, 51] {
        assert_eq!(
            list_snapshot(
                &state,
                &MemoryFilter {
                    limit,
                    ..MemoryFilter::default()
                }
            )
            .unwrap_err()
            .code,
            "MEMORY_INVALID_LIMIT"
        );
    }
    let first = list_snapshot(
        &state,
        &MemoryFilter {
            limit: 1,
            ..MemoryFilter::default()
        },
    )
    .unwrap();
    let changed_filter = MemoryFilter {
        limit: 1,
        cursor: first.next_cursor,
        tags: vec!["algebra".into()],
        ..MemoryFilter::default()
    };
    assert_eq!(
        list_snapshot(&state, &changed_filter).unwrap_err().code,
        "MEMORY_CURSOR_FILTER_MISMATCH"
    );
    assert!(serde_json::from_value::<MemoryFilter>(json!({"project":"other"})).is_err());
}

#[test]
fn pmem_independent_invariants_reject_duplicate_and_nonsequential_versions() {
    use crate::project_memory::{initialize, validate_update};
    // Break caught: bypassing core to admit duplicate identities or skipped revisions.
    let mut before = json!({"id":"p1"});
    initialize(&mut before).unwrap();
    before["project_memories"] = json!([memory_version("m00", 1)]);
    before["memory_catalog_revision"] = json!(1);
    for revision in [1, 3] {
        let mut after = before.clone();
        after["project_memories"]
            .as_array_mut()
            .unwrap()
            .push(memory_version("m00", revision));
        after["memory_catalog_revision"] = json!(2);
        assert_eq!(
            validate_update(&before, &after).unwrap_err().code,
            "MEMORY_INVALID_VERSION"
        );
    }
    let mut after = before.clone();
    let mut foreign = memory_version("m01", 1);
    foreign["project_id"] = json!("another-project");
    after["project_memories"]
        .as_array_mut()
        .unwrap()
        .push(foreign);
    after["memory_catalog_revision"] = json!(2);
    assert_eq!(
        validate_update(&before, &after).unwrap_err().code,
        "MEMORY_PROJECT_SCOPE"
    );
}

#[test]
fn pmem_history_preserves_old_content_and_all_kinds_states_roundtrip() {
    use crate::project_memory::{history_snapshot, list_snapshot};
    use research_domain::project_memory::{MemoryFilter, MemoryVersion};
    // Break caught: the history query drops old versions or conflates catalog kinds/states.
    let mut old = memory_version("m00", 1);
    old["title"] = json!("旧正文标题");
    let mut new = memory_version("m00", 2);
    new["title"] = json!("新正文标题");
    let state = json!({"project_memories":[new,old],"memory_catalog_revision":1});
    let history = history_snapshot(&state, "m00").unwrap();
    assert_eq!(
        history
            .iter()
            .map(|v| (v.revision, v.title.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "旧正文标题"), (2, "新正文标题")]
    );
    assert!(history_snapshot(&state, "absent").is_err());
    for (kind, lifecycle) in [
        ("working", "active"),
        ("experiment", "superseded"),
        ("experience", "withdrawn"),
        ("conclusion", "stale"),
        ("material", "needs_recheck"),
    ] {
        let mut item = memory_version("one", 1);
        item["kind"] = json!(kind);
        item["lifecycle"] = json!(lifecycle);
        let typed: MemoryVersion = serde_json::from_value(item.clone()).unwrap();
        assert_eq!(serde_json::to_value(&typed).unwrap(), item);
        let filter: MemoryFilter =
            serde_json::from_value(json!({"kinds":[kind],"states":[lifecycle]})).unwrap();
        assert_eq!(
            list_snapshot(&json!({"project_memories":[item]}), &filter)
                .unwrap()
                .items
                .len(),
            1
        );
    }
}

#[test]
fn pmem_schema_and_catalog_revision_cannot_be_forged() {
    use crate::project_memory::{initialize, validate_update};
    // Break caught: a write silently treats a newer/corrupt schema as supported.
    for value in [
        json!({"project_memory_schema_version":2}),
        json!({"memory_catalog_revision":"invalid"}),
        json!({"project_memories":{}}),
    ] {
        assert!(initialize(&mut value.clone()).is_err());
    }
    let mut before = json!({"id":"p1"});
    initialize(&mut before).unwrap();
    let mut after = before.clone();
    after["project_memories"] = json!([memory_version("m00", 1)]);
    assert_eq!(
        validate_update(&before, &after).unwrap_err().code,
        "MEMORY_CATALOG_REVISION"
    );
}

#[test]
fn pmem_unicode_read_bounds_and_unknown_fields() {
    use research_domain::project_memory::ReadSpec;
    // Break caught: treating Unicode character offsets as bytes or accepting oversized reads.
    let text = "甲🙂乙";
    let spec: ReadSpec = serde_json::from_value(
        json!({"reference":{"memory_id":"m1","revision":1},"offset":2,"length":1}),
    )
    .unwrap();
    assert!(spec.validate(text.chars().count()).is_ok());
    for (offset, length) in [(4, 1), (0, 12001)] {
        let invalid: ReadSpec = serde_json::from_value(
            json!({"reference":{"memory_id":"m1","revision":1},"offset":offset,"length":length}),
        )
        .unwrap();
        assert!(invalid.validate(text.chars().count()).is_err());
    }
    for value in [
        json!({"reference":{"memory_id":"m1","revision":1},"offset":-1}),
        json!({"reference":{"memory_id":"m1","revision":1},"actor":"main"}),
    ] {
        assert!(serde_json::from_value::<ReadSpec>(value).is_err());
    }
}

#[tokio::test]
async fn pmem_registration_replay_once() {
    use crate::project_memory::list_snapshot;
    use research_domain::project_memory::{MemoryFilter, MemoryKind};
    // Break caught: caller-dependent registration misses imports or duplicates replays.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    let artifact = store
        .put_artifact(
            id,
            "material.md",
            b"Exact original material.",
            "text/markdown",
        )
        .await
        .unwrap();
    assert_eq!(
        list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default())
            .unwrap()
            .items
            .len(),
        0
    );
    store
        .mutate(id, "material.imported", None, |state| {
            state["artifacts"][0]["source_type"] = json!("user_import");
            Ok(json!({"artifact_id":artifact["id"]}))
        })
        .await
        .unwrap();
    let first = list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default()).unwrap();
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].kind, MemoryKind::Material);
    assert_eq!(
        first.items[0].source_refs[0].source_id,
        artifact["id"].as_str().unwrap()
    );
    store
        .mutate(id, "fixture.replay", None, |_| Ok(Value::Null))
        .await
        .unwrap();
    let replay = list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default()).unwrap();
    assert_eq!(replay, first);
    // An arbitrary private/control artifact must remain absent from the catalog.
    store
        .put_artifact(
            id,
            "private-control.json",
            b"{\"actions\":[]}",
            "application/json",
        )
        .await
        .unwrap();
    assert_eq!(
        list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default()).unwrap(),
        first
    );
}

#[tokio::test]
async fn pmem_fact_registration_atomic() {
    use crate::project_memory::list_snapshot;
    use research_domain::project_memory::{MemoryFilter, MemoryKind};
    // Break caught: accepted facts missing from the catalog or rejected facts appearing there.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    let proof = store
        .put_artifact(id, "proof.md", b"proof fixture", "text/markdown")
        .await
        .unwrap();
    store.mutate(id,"candidate.submitted",None,|state| {
        state["runs"] = json!([{"id":"r","state":"running","control_epoch":1,"deadline_at":null,"limits":{"duration_seconds":null}}]);
        state["candidates"] = json!([{"id":"c","run_id":"r","problem_version":1,"control_epoch":1,"author_session_id":"author","snapshot_hash":"frozen","proof_artifact_id":proof["id"],"claim":"fixture claim","status":"submitted"}]);
        state["reviews"] = json!([{"id":"review","candidate_id":"c","reviewer_session_id":"reviewer","snapshot_hash":"frozen","state":"completed","verdict":"rejected"}]);
        Ok(Value::Null)
    }).await.unwrap();
    assert!(store.admit_candidate(id, "c").await.is_err());
    assert_eq!(
        list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default())
            .unwrap()
            .items
            .len(),
        0
    );
    store
        .mutate(id, "fixture.review", None, |state| {
            state["reviews"][0]["verdict"] = json!("accepted");
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let fact = store.admit_candidate(id, "c").await.unwrap();
    let page = list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default()).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].kind, MemoryKind::Conclusion);
    assert_eq!(
        page.items[0].source_refs[0].source_id,
        fact["id"].as_str().unwrap()
    );
    assert_eq!(page.items[0].assurance, "model_reviewed");
}

#[tokio::test]
async fn pmem_working_experience_registration_and_versions() {
    use crate::project_memory::{history_snapshot, list_snapshot};
    use research_domain::project_memory::MemoryFilter;
    // Break caught: checkpoint/experience writes bypass catalog registration or overwrite history.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    store.mutate(id,"fixture.checkpoint",None,|state| {
        state["proof_checkpoints"] = json!([{"id":"checkpoint","proof_goal":"Goal A","created_at":"2026-12-10T00:00:00Z","requires_recheck":true}]);
        state["memory_entries"] = json!([{"id":"experience","summary":"Summary A","created_at":"2026-12-10T00:00:01Z","trust":"summary_only"}]);
        Ok(Value::Null)
    }).await.unwrap();
    let first = list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default()).unwrap();
    assert_eq!(first.items.len(), 2);
    let experience = first
        .items
        .iter()
        .find(|v| v.source_refs[0].collection == "memory_entries")
        .unwrap();
    assert_eq!(experience.assurance, "summary_only");
    store
        .mutate(id, "fixture.update", None, |state| {
            state["memory_entries"][0]["summary"] = json!("Summary B");
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let history = history_snapshot(&store.read(id).await.unwrap(), &experience.memory_id).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].title, "Summary A");
    assert_eq!(history[1].title, "Summary B");
}

#[tokio::test]
async fn pmem_same_name_different_content() {
    use crate::project_memory::list_snapshot;
    use research_domain::project_memory::MemoryFilter;
    // Existing artifact identity plus source registration must retain both originals.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    for body in [
        b"first exact original".as_slice(),
        b"different exact original".as_slice(),
    ] {
        let artifact = store
            .put_artifact(id, "same-name.md", body, "text/markdown")
            .await
            .unwrap();
        store
            .mutate(id, "material.imported", None, |state| {
                let target = state["artifacts"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|r| r["id"] == artifact["id"])
                    .unwrap();
                target["source_type"] = json!("user_import");
                Ok(json!({"artifact_id":artifact["id"]}))
            })
            .await
            .unwrap();
    }
    let page = list_snapshot(&store.read(id).await.unwrap(), &MemoryFilter::default()).unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[0].title, "same-name.md");
    assert_eq!(page.items[1].title, "same-name.md");
    assert_ne!(page.items[0].memory_id, page.items[1].memory_id);
    assert_ne!(page.items[0].source_refs, page.items[1].source_refs);
}

#[tokio::test]
async fn pmem_registration_rollback_after_sync() {
    // A downstream Fact Gate error occurs after catalog sync; neither source nor catalog may persist.
    let (_temp, store, legacy) = legacy_store().await;
    let id = legacy["id"].as_str().unwrap();
    store
        .put_artifact(id, "material.md", b"preserve original", "text/markdown")
        .await
        .unwrap();
    let before = store.read(id).await.unwrap();
    let error = store
        .mutate(id, "fixture.forbidden_fact", None, |state| {
            state["artifacts"][0]["source_type"] = json!("user_import");
            state["facts"] = json!([{"id":"cannot-admit-directly","claim":"unreviewed claim"}]);
            Ok(Value::Null)
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, "FACT_GATE_REQUIRED");
    assert_eq!(store.read(id).await.unwrap(), before);
}

#[test]
fn pmem_revoke_transitive() {
    use crate::project_memory::{initialize, reconcile_dependencies};
    // Break caught: a withdrawn premise remains usable through a dependency chain or existing reuse.
    let mut state = json!({"id":"p1"});
    initialize(&mut state).unwrap();
    let mut root = memory_version("m1", 1);
    root["lifecycle"] = json!("withdrawn");
    let mut middle = memory_version("m2", 1);
    middle["dependency_refs"] = json!([{"memory_id":"m1","revision":1}]);
    let mut leaf = memory_version("m3", 1);
    leaf["dependency_refs"] = json!([{"memory_id":"m2","revision":1}]);
    state["project_memories"] = json!([leaf, middle, root]);
    state["memory_reuses"] = json!([{"reuse_id":"reuse","memory_id":"m3","revision":1,"host_status":"eligible","review_status":"accepted"}]);
    let delta = reconcile_dependencies(&mut state).unwrap();
    assert_eq!(state["project_memories"][0]["lifecycle"], "stale");
    assert_eq!(state["project_memories"][1]["lifecycle"], "stale");
    assert_eq!(state["project_memories"][2]["lifecycle"], "withdrawn");
    assert_eq!(state["memory_reuses"][0]["host_status"], "stale");
    assert_eq!(state["memory_reuses"][0]["review_status"], "accepted");
    assert!(delta.catalog_changed);
    assert_eq!(delta.affected_reuse_ids, vec!["reuse"]);
    assert!(!reconcile_dependencies(&mut state).unwrap().catalog_changed);
}

#[test]
fn pmem_dependency_cycle() {
    use crate::project_memory::{initialize, reconcile_dependencies};
    // Break caught: cyclic premises remain active or propagation fails to terminate.
    let mut state = json!({"id":"p1"});
    initialize(&mut state).unwrap();
    let mut one = memory_version("m1", 1);
    one["dependency_refs"] = json!([{"memory_id":"m2","revision":1}]);
    let mut two = memory_version("m2", 1);
    two["dependency_refs"] = json!([{"memory_id":"m1","revision":1}]);
    let mut downstream = memory_version("m3", 1);
    downstream["dependency_refs"] = json!([{"memory_id":"m2","revision":1}]);
    state["project_memories"] = json!([one, two, downstream]);
    reconcile_dependencies(&mut state).unwrap();
    for version in state["project_memories"].as_array().unwrap() {
        assert_eq!(version["lifecycle"], "needs_recheck");
    }
    assert!(!reconcile_dependencies(&mut state).unwrap().catalog_changed);
}

#[test]
fn pmem_queries_recheck_sources_without_writing() {
    use crate::project_memory::{history_snapshot, initialize, list_snapshot, sync_sources};
    use research_domain::project_memory::{MemoryFilter, MemoryLifecycle};
    // Break caught: read APIs trust stale catalog labels instead of current source validity.
    let mut state = json!({"id":"p1","artifacts":[{"id":"a","name":"material","source_type":"user_import","sha256":"0000000000000000000000000000000000000000000000000000000000000000","created_at":"2026-12-11T00:00:00Z"}]});
    initialize(&mut state).unwrap();
    sync_sources(&json!({}), &mut state).unwrap();
    let id = state["project_memories"][0]["memory_id"]
        .as_str()
        .unwrap()
        .to_owned();
    state["artifacts"][0]["memory_validity"] = json!("withdrawn");
    let before = state.clone();
    let active = list_snapshot(
        &state,
        &MemoryFilter {
            states: vec![MemoryLifecycle::Active],
            ..MemoryFilter::default()
        },
    )
    .unwrap();
    assert_eq!(active.items.len(), 0);
    assert_eq!(
        history_snapshot(&state, &id).unwrap()[0].lifecycle,
        MemoryLifecycle::Withdrawn
    );
    assert_eq!(state, before);
}

#[test]
fn pmem_withdrawn_material_invalidates_experiment_and_experience() {
    use crate::project_memory::{initialize, reconcile_dependencies, sync_sources};
    // Break caught: program/result and frozen-summary dependencies bypass lifecycle propagation.
    let artifact = json!({"id":"a","name":"program.py","source_type":"user_import","sha256":"0000000000000000000000000000000000000000000000000000000000000000","created_at":"2026-12-11T00:00:00Z"});
    let unknown = json!({"value":null,"provenance":"unknown","evidence_refs":[],"unknown_reason":"not observed"});
    let experiment = json!({"id":"experiment","revision":1,"action_id":"host-action","prepared_sha256":"prepared","title":"Experiment","task_id":null,"task_unknown_reason":"no task","run_id":"r","session_id":"main","invocation_id":"call","problem_version":1,"submission":{"program_ref":{"id":"a","sha256":"0000000000000000000000000000000000000000000000000000000000000000"},"input_refs":[],"result_refs":[],"verification_refs":[],"parameters":unknown,"seeds":unknown,"environment":unknown,"command":unknown,"exit_code":unknown,"started_at":unknown,"ended_at":unknown},"execution_observed":false,"assurance":"unreviewed","created_at":"2026-12-11T00:00:00Z"});
    let summary = json!({"id":"summary","run_id":"r","session_id":"memory","job_id":"j","summary":"Use the program only for its finite inputs","source_refs":["a"],"exact_sources":[{"source":artifact}],"tags":[],"attempt_outcome":null,"goal_relation":null,"prerequisite_refs":[],"snapshot_revision":1,"artifact_id":"summary-output","trust":"summary_only","requires_source_read":true,"created_at":"2026-12-11T00:00:01Z"});
    let mut state = json!({"id":"p1","artifacts":[artifact],"memory_entries":[summary]});
    initialize(&mut state).unwrap();
    state["memory_experiments"] = json!([experiment]);
    sync_sources(&json!({}), &mut state).unwrap();
    state["artifacts"][0]["memory_validity"] = json!("withdrawn");
    reconcile_dependencies(&mut state).unwrap();
    for kind in ["experiment", "experience"] {
        let version = state["project_memories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["kind"] == kind)
            .unwrap();
        assert_eq!(version["lifecycle"], "stale", "{kind}");
    }
}

#[test]
fn pmem_old_reuse_and_task_binding_generations_become_stale() {
    use crate::project_memory::{initialize, reconcile_dependencies};
    // Break caught: an active replacement silently keeps old reuse or task-contract bindings valid.
    let mut state = json!({"id":"p1"});
    initialize(&mut state).unwrap();
    let mut old = memory_version("m1", 1);
    old["lifecycle"] = json!("superseded");
    state["project_memories"] = json!([old, memory_version("m1", 2)]);
    state["memory_reuses"] = json!([{"reuse_id":"old-reuse","memory_id":"m1","revision":1,"host_status":"eligible","review_status":"accepted"},{"reuse_id":"current-reuse","memory_id":"m1","revision":2,"host_status":"eligible","review_status":"accepted"}]);
    state["tasks"] = json!([{"id":"t-ref","state":"running"},{"id":"t-contract","state":"running"},{"id":"t-current","state":"running"}]);
    state["task_contracts"] = json!([{"id":"c-ref","task_id":"t-ref","revision":2,"content_hash":"h2"},{"id":"c-contract","task_id":"t-contract","revision":2,"content_hash":"h2"},{"id":"c-current","task_id":"t-current","revision":2,"content_hash":"h2"}]);
    state["memory_pins"] = json!([{"id":"old-ref","reference":{"memory_id":"m1","revision":1},"task_id":"t-ref","contract_ref":{"id":"c-ref","revision":2,"content_hash":"h2"},"status":"active"},{"id":"old-contract","reference":{"memory_id":"m1","revision":2},"task_id":"t-contract","contract_ref":{"id":"c-contract","revision":1,"content_hash":"h1"},"status":"active"},{"id":"current","reference":{"memory_id":"m1","revision":2},"task_id":"t-current","contract_ref":{"id":"c-current","revision":2,"content_hash":"h2"},"status":"active"}]);
    let delta = reconcile_dependencies(&mut state).unwrap();
    assert_eq!(state["memory_reuses"][0]["host_status"], "stale");
    assert_eq!(state["memory_reuses"][1]["host_status"], "eligible");
    assert_eq!(state["memory_pins"][0]["status"], "stale");
    assert_eq!(state["memory_pins"][1]["status"], "stale");
    assert_eq!(state["memory_pins"][2]["status"], "active");
    assert_eq!(delta.affected_reuse_ids, vec!["old-reuse"]);
    assert!(delta.catalog_changed);
}

fn gate_reuse(purpose: &str) -> Value {
    let mut reuse = json!({"id":"reuse1","reuse_id":"reuse1","memory_id":"m1","revision":1,
        "reference":{"memory_id":"m1","revision":1},"task_id":"t1","session_id":"main",
        "contract_ref":{"id":"c1","revision":1,"content_hash":"h"},"problem_version":1,
        "intended_use":purpose,"read_receipt_ids":["r1"],"required_ranges":[],"covered_ranges":[],
        "conditions_mapping":[{"historical_condition":"h","current_basis":"fixture assumptions","references":["current_problem"]}],
        "unresolved_conditions":[],
        "coverage":{"status":"unconfirmed","body_hash":"bodyhash","total_length":10,"missing_ranges":[]},
        "obligations":[{"id":"reuse1:coverage","kind":"review_coverage","key":true,"detail":"d","resolved":true}],
        "host_status":"eligible","review_status":"accepted","candidate_id":"cand1","review_id":"rev1","revision":1});
    reuse["current_basis"] = json!([crate::project_memory::condition_basis_snapshot(
        &json!({"problem_version":1,"problem":"fixture assumptions"}),
        "current_problem"
    )
    .unwrap()]);
    reuse
}

fn gate_state(kind: &str, purpose: &str) -> Value {
    let artifact = json!({"id":"a1","revision":1,"sha256":"abc","source_type":"user_import","validity":"current"});
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&artifact).unwrap()));
    let mut version = memory_version("m1", 1);
    version["kind"] = json!(kind);
    version["source_refs"] = json!([{"project_id":"p1","collection":"artifacts","source_id":"a1","source_revision":1,"content_hash":hash,"unavailable_reason":null}]);
    version["body_ref"] = json!({"kind":"artifact","artifact":{"id":"body","sha256":"bodyhash"},"encoding":"utf-8","text_available":true,"hash_backfilled":false});
    json!({"id":"p1","problem_version":1,"problem":"fixture assumptions","artifacts":[artifact],"project_memories":[version],
        "memory_reuses":[gate_reuse(purpose)],
        "reviews":[{"id":"rev1","candidate_id":"cand1","snapshot_hash":"snap","state":"completed","verdict":"accepted"}]})
}

fn gate_candidate() -> Value {
    json!({"author_session_id":"main","task_id":"t1","memory_contract_ref":{"id":"c1","revision":1,"content_hash":"h"},"id":"cand1","snapshot_hash":"snap","problem_version":1,"memory_reuse_ids":["reuse1"],"memory_ids":["m1"]})
}

#[test]
fn pmem_storage_gate_is_independent_and_rejects_withdrawal() {
    use crate::project_memory::validate_reuse_for_admission;
    // Break caught: admission trusts stored reuse status instead of rechecking memory and sources.
    let state = gate_state("conclusion", "proof_premise");
    assert!(validate_reuse_for_admission(&state, &gate_candidate()).is_ok());
    assert!(
        validate_reuse_for_admission(
            &state,
            &json!({"id":"plain","snapshot_hash":"snap","problem_version":1})
        )
        .is_ok(),
        "candidates without memory references stay compatible"
    );
    let mut withdrawn = state.clone();
    withdrawn["project_memories"][0]["lifecycle"] = json!("withdrawn");
    assert!(validate_reuse_for_admission(&withdrawn, &gate_candidate()).is_err());
    let mut revoked = state.clone();
    revoked["artifacts"][0]["validity"] = json!("revoked");
    let hash = hex::encode(Sha256::digest(
        serde_json::to_vec(&revoked["artifacts"][0]).unwrap(),
    ));
    revoked["project_memories"][0]["source_refs"][0]["content_hash"] = json!(hash);
    assert!(
        validate_reuse_for_admission(&revoked, &gate_candidate()).is_err(),
        "a source withdrawn after review must still be refused by the storage gate"
    );
}

#[test]
fn pmem_admission_rechecks_superseded_receipts_on_an_already_reviewed_reuse() {
    use crate::project_memory::validate_reuse_for_admission;
    let mut state = gate_state("conclusion", "proof_premise");
    state["memory_reuses"][0]["read_receipt_ids"] = json!(["old-read"]);
    state["memory_read_receipts"] = json!([{"id":"old-read","receipt_id":"old-read",
        "prepared_invocation_id":"old-call","delivery_state":"supplied"}]);
    state["invocation_records"] = json!([{"id":"old-call","status":"committed"}]);
    assert!(validate_reuse_for_admission(&state, &gate_candidate()).is_ok());
    state["invocation_records"][0]["status"] = json!("stale");
    let error = validate_reuse_for_admission(&state, &gate_candidate()).unwrap_err();
    assert_eq!(error.code, "MEMORY_RECEIPT_STALE");
}

#[test]
fn pmem_cross_problem_and_wrong_purpose_reuse_is_not_admitted() {
    use crate::project_memory::validate_reuse_for_admission;
    // Break caught: old-question reuse or an experiment used as a general premise slips through.
    let mut older = gate_state("conclusion", "proof_premise");
    older["problem_version"] = json!(2);
    assert!(validate_reuse_for_admission(&older, &gate_candidate()).is_err());
    assert!(
        validate_reuse_for_admission(
            &gate_state("experiment", "proof_premise"),
            &gate_candidate()
        )
        .is_err()
    );
    assert!(
        validate_reuse_for_admission(
            &gate_state("conclusion", "experiment_reference"),
            &gate_candidate()
        )
        .is_err()
    );
    assert!(
        validate_reuse_for_admission(
            &gate_state("experiment", "experiment_reference"),
            &gate_candidate()
        )
        .is_err()
    );
}

#[test]
fn pmem_explicit_memory_without_reuse_is_a_protocol_error() {
    use crate::project_memory::validate_reuse_for_admission;
    // Break caught: an explicitly cited memory becomes a premise without any reuse record.
    let state = gate_state("conclusion", "proof_premise");
    let mut candidate = gate_candidate();
    candidate["memory_reuse_ids"] = json!([]);
    let error = validate_reuse_for_admission(&state, &candidate).unwrap_err();
    assert_eq!(error.code, "MEMORY_REUSE_REQUIRED");
}

#[test]
fn pmem_open_obligation_and_unreviewed_reuse_block_admission() {
    use crate::project_memory::validate_reuse_for_admission;
    // Break caught: host eligibility or an unlinked review is treated as mathematical acceptance.
    let mut open = gate_state("conclusion", "proof_premise");
    open["memory_reuses"][0]["obligations"][0]["resolved"] = json!(false);
    assert!(validate_reuse_for_admission(&open, &gate_candidate()).is_err());
    let mut rejected = gate_state("conclusion", "proof_premise");
    rejected["reviews"][0]["verdict"] = json!("rejected");
    assert!(validate_reuse_for_admission(&rejected, &gate_candidate()).is_err());
    let mut other_snapshot = gate_state("conclusion", "proof_premise");
    other_snapshot["reviews"][0]["snapshot_hash"] = json!("other");
    assert!(validate_reuse_for_admission(&other_snapshot, &gate_candidate()).is_err());
    let mut stale = gate_state("conclusion", "proof_premise");
    stale["memory_reuses"][0]["host_status"] = json!("stale");
    assert!(validate_reuse_for_admission(&stale, &gate_candidate()).is_err());
    let mut pending = gate_state("conclusion", "proof_premise");
    pending["memory_reuses"][0]["review_status"] = json!("pending");
    assert!(validate_reuse_for_admission(&pending, &gate_candidate()).is_err());
}

#[test]
fn pmem_same_problem_fact_reference_needs_no_second_proof_review() {
    use crate::project_memory::validate_reuse_for_admission;
    // Break caught: reusing a still-valid fact forces a re-review of its original proof.
    let fact =
        json!({"id":"f1","revision":1,"validity":"current","problem_version":1,"claim":"lemma"});
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&fact).unwrap()));
    let mut version = memory_version("m1", 1);
    version["kind"] = json!("conclusion");
    version["source_refs"] = json!([{"project_id":"p1","collection":"facts","source_id":"f1","source_revision":1,"content_hash":hash,"unavailable_reason":null}]);
    version["body_ref"] = json!({"kind":"artifact","artifact":{"id":"body","sha256":"bodyhash"},"encoding":"utf-8","text_available":true,"hash_backfilled":false});
    let state = json!({"id":"p1","problem_version":1,"problem":"fixture assumptions","facts":[fact],"project_memories":[version],
        "memory_reuses":[gate_reuse("proof_premise")],
        "reviews":[{"id":"rev1","candidate_id":"cand1","snapshot_hash":"snap","state":"completed","verdict":"accepted"}]});
    assert!(
        validate_reuse_for_admission(&state, &gate_candidate()).is_ok(),
        "only the consuming candidate review is required; the original proof is not re-reviewed"
    );
    let mut challenged = state.clone();
    challenged["facts"][0]["validity"] = json!("challenged");
    let hash = hex::encode(Sha256::digest(
        serde_json::to_vec(&challenged["facts"][0]).unwrap(),
    ));
    challenged["project_memories"][0]["source_refs"][0]["content_hash"] = json!(hash);
    assert!(
        validate_reuse_for_admission(&challenged, &gate_candidate()).is_err(),
        "a fact that is no longer current cannot support a reuse"
    );
}

#[test]
fn pmem_gate_rejects_reuse_from_another_author_or_task_contract() {
    use crate::project_memory::validate_reuse_for_admission;
    let state = gate_state("material", "material_reference");
    let mut candidate = gate_candidate();
    candidate["author_session_id"] = json!("another-author");
    candidate["task_id"] = json!("t1");
    candidate["memory_contract_ref"] = state["memory_reuses"][0]["contract_ref"].clone();
    assert!(
        validate_reuse_for_admission(&state, &candidate).is_err(),
        "candidate cannot consume another session's read/reuse record"
    );
    candidate["author_session_id"] = json!("main");
    candidate["memory_contract_ref"]["revision"] = json!(2);
    assert!(
        validate_reuse_for_admission(&state, &candidate).is_err(),
        "candidate cannot silently use a reuse from an older contract"
    );
}

#[test]
fn pmem_gate_requires_host_pin_when_candidate_omits_memory_fields() {
    use crate::project_memory::validate_reuse_for_admission;
    let mut state = gate_state("conclusion", "proof_premise");
    let mut candidate = gate_candidate();
    state["memory_pins"] = json!([{"status":"active","task_id":"t1","contract_ref":candidate["memory_contract_ref"],"reference":{"memory_id":"m1","revision":1}}]);
    assert!(validate_reuse_for_admission(&state, &candidate).is_ok());
    candidate.as_object_mut().unwrap().remove("memory_ids");
    candidate
        .as_object_mut()
        .unwrap()
        .remove("memory_reuse_ids");
    assert_eq!(
        validate_reuse_for_admission(&state, &candidate)
            .unwrap_err()
            .code,
        "MEMORY_REUSE_REQUIRED"
    );
    candidate["memory_ids"] = json!("m1");
    assert_eq!(
        validate_reuse_for_admission(&state, &candidate)
            .unwrap_err()
            .code,
        "MEMORY_REUSE_INVALID"
    );
}

#[test]
fn pmem_gate_rechecks_current_condition_basis_after_review() {
    use crate::project_memory::validate_reuse_for_admission;
    let mut state = gate_state("conclusion", "proof_premise");
    let basis = json!({"id":"basis-fact","revision":1,"claim":"n > 0","validity":"current","assurance":"model_reviewed","problem_version":1});
    state["facts"] = json!([basis.clone()]);
    state["memory_reuses"][0]["conditions_mapping"] = json!([{"historical_condition":"n > 0","current_basis":"current premise","references":["basis-fact"]}]);
    state["memory_reuses"][0]["current_basis"] = json!([{"reference_id":"basis-fact","collection":"facts","source_sha256":hex::encode(Sha256::digest(serde_json::to_vec(&basis).unwrap())),"source_revision":1,"problem_version":1,"text":"n > 0","assurance":"model_reviewed","artifact_refs":[]}]);
    assert!(validate_reuse_for_admission(&state, &gate_candidate()).is_ok());
    state["facts"][0]["validity"] = json!("revoked");
    assert!(
        validate_reuse_for_admission(&state, &gate_candidate()).is_err(),
        "withdrawing the current application basis must block even when the historical theorem remains valid"
    );
}

#[test]
fn pmem_current_basis_withdrawal_invalidates_an_admitted_consumer() {
    use crate::project_memory::{condition_basis_snapshot, reconcile_dependencies, sync_sources};
    let mut state = gate_state("conclusion", "proof_premise");
    let basis = json!({"id":"basis","revision":1,"claim":"n > 0","validity":"current","assurance":"model_reviewed","problem_version":1});
    state["facts"] = json!([basis]);
    state["candidates"] = json!([gate_candidate()]);
    state["memory_reuses"][0]["conditions_mapping"] = json!([{"references":["basis"]}]);
    state["memory_reuses"][0]["current_basis"] =
        json!([condition_basis_snapshot(&state, "basis").unwrap()]);
    state["facts"].as_array_mut().unwrap().push(json!({"id":"consumer","revision":1,"candidate_id":"cand1","claim":"application","validity":"current","assurance":"model_reviewed","problem_version":1}));
    let before = state.clone();
    sync_sources(&before, &mut state).unwrap();
    reconcile_dependencies(&mut state).unwrap();
    assert_eq!(state["facts"][1]["validity"], "current");
    state["facts"][0]["validity"] = json!("revoked");
    reconcile_dependencies(&mut state).unwrap();
    assert_eq!(
        state["facts"][1]["validity"], "challenged",
        "current-basis withdrawal propagates to an already admitted application"
    );
}
