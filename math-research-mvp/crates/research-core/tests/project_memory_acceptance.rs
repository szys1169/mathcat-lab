#![allow(clippy::too_many_lines)]

//! Offline cross-session acceptance for project memory (T10, issues 14/15).
//!
//! Seam: the crate's public integration boundary only — `V2Service` facades and
//! `V2Store` operations. A restart is a fresh `V2Store::connect` against the same
//! database file and data root. No model is called anywhere in this file.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use research_core::research_v2::project_memory::freeze_memory_body;
use research_core::research_v2::{V2Config, V2Service};
use research_domain::project_memory::{
    MemoryFilter, MemoryRef, MemoryRequest, ReadSpec, ReusePurpose, ReuseRange, ReuseSubmission,
};
use research_storage::research_v2::V2Store;
use research_worker_runtime::research_v2::{TurnError, TurnOutput, TurnRequest, V2Backend};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const MATERIAL_TEXT: &str = "精确原文：甲🙂乙丁，末位。";

async fn open_session(db: &Path, data: &Path) -> (V2Store, V2Service) {
    let store = V2Store::connect(db, data).await.expect("connect");
    let service = V2Service::new(store.clone(), V2Config::default());
    (store, service)
}

#[tokio::test]
async fn catalog_versions_and_original_text_survive_a_restart() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db = temp.path().join("acceptance.sqlite");
    let data = temp.path().join("data");

    // Session A imports one material and freezes its exact body.
    let (store_a, service_a) = open_session(&db, &data).await;
    let project = store_a
        .create_project(json!({"problem": "acceptance fixture"}), "create")
        .await
        .expect("create project");
    let project_id = project["id"].as_str().expect("project id").to_owned();
    let artifact = store_a
        .put_artifact(
            &project_id,
            "material.md",
            MATERIAL_TEXT.as_bytes(),
            "text/plain",
        )
        .await
        .expect("put artifact");
    store_a
        .mutate(&project_id, "fixture.material_import", None, |state| {
            let row = state["artifacts"]
                .as_array_mut()
                .expect("artifacts")
                .iter_mut()
                .find(|row| row["id"] == artifact["id"])
                .expect("artifact row");
            row["source_type"] = json!("user_import");
            Ok(json!({"imported": true}))
        })
        .await
        .expect("import material");

    let before_freeze = service_a
        .list_project_memory(&project_id, MemoryFilter::default())
        .await
        .expect("list before freeze");
    assert_eq!(
        before_freeze.items.len(),
        1,
        "the imported artifact is registered exactly once"
    );
    assert!(
        before_freeze.items[0].body_ref.is_none(),
        "an unfrozen source has no body reference yet"
    );

    let unfrozen = MemoryRef {
        memory_id: before_freeze.items[0].memory_id.clone(),
        revision: before_freeze.items[0].revision,
    };
    freeze_memory_body(&service_a, &project_id, &unfrozen)
        .await
        .expect("freeze body");

    let page_a = service_a
        .list_project_memory(&project_id, MemoryFilter::default())
        .await
        .expect("list after freeze");
    let frozen_a = page_a
        .items
        .iter()
        .find(|version| version.body_ref.is_some())
        .expect("frozen version");
    let reference = MemoryRef {
        memory_id: frozen_a.memory_id.clone(),
        revision: frozen_a.revision,
    };
    assert!(
        reference.revision > unfrozen.revision,
        "freezing appends a version instead of rewriting the old one"
    );
    assert_eq!(
        serde_json::to_value(frozen_a.kind).expect("kind"),
        json!("material")
    );
    let slice_a = service_a
        .read_project_memory(
            &project_id,
            ReadSpec {
                reference: reference.clone(),
                offset: 0,
                length: 12000,
            },
        )
        .await
        .expect("read in session A");
    assert_eq!(slice_a.text, MATERIAL_TEXT);
    assert_eq!(slice_a.total_length, MATERIAL_TEXT.chars().count());
    let history_a = service_a
        .project_memory_history(&project_id, &reference.memory_id)
        .await
        .expect("history in session A");
    assert_eq!(history_a.len(), 2, "both versions are retained");

    // Restart: the first session is gone, only the database and artifact root remain.
    drop(service_a);
    drop(store_a);
    let (_store_b, service_b) = open_session(&db, &data).await;

    let page_b = service_b
        .list_project_memory(&project_id, MemoryFilter::default())
        .await
        .expect("list after restart");
    assert_eq!(
        page_b.catalog_revision, page_a.catalog_revision,
        "the catalog revision survives the restart"
    );
    let frozen_b = page_b
        .items
        .iter()
        .find(|version| version.memory_id == reference.memory_id)
        .expect("material after restart");
    assert_eq!(frozen_b.revision, reference.revision);
    assert_eq!(
        serde_json::to_value(frozen_b.lifecycle).expect("lifecycle"),
        json!("active")
    );

    let slice_b = service_b
        .read_project_memory(
            &project_id,
            ReadSpec {
                reference: reference.clone(),
                offset: 0,
                length: 12000,
            },
        )
        .await
        .expect("read after restart");
    assert_eq!(slice_b.text, MATERIAL_TEXT);
    assert_eq!(slice_b.body_hash, slice_a.body_hash);
    assert_eq!(slice_b.total_length, MATERIAL_TEXT.chars().count());

    let history_b = service_b
        .project_memory_history(&project_id, &reference.memory_id)
        .await
        .expect("history after restart");
    assert_eq!(history_b.len(), history_a.len());
    assert!(
        history_b.iter().any(|version| version.body_ref.is_none()),
        "the unfrozen version is still readable as history"
    );
}

struct ScriptedReuse {
    store: V2Store,
    project: String,
    reference: MemoryRef,
    main_turns: AtomicUsize,
    complete_chain: bool,
    accept_review: bool,
}

impl ScriptedReuse {
    async fn supplied_receipt(&self) -> Result<Option<String>, TurnError> {
        let state = self
            .store
            .read(&self.project)
            .await
            .map_err(|e| TurnError::new("FIXTURE_STORE", e.message))?;
        Ok(state["memory_read_receipts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|receipt| receipt["delivery_state"] == "supplied")
            .map(|receipt| {
                receipt["receipt_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            }))
    }

    async fn main_control(&self, request: &TurnRequest) -> Result<Value, TurnError> {
        let turn = self.main_turns.fetch_add(1, Ordering::SeqCst) + 1;
        let checkpoint = json!({"proof_goal":"scripted reuse fixture","local_assumptions":[],"symbols":[],"unfinished_steps":[],"next_step":"read the exact original","draft_refs":[]});
        let mut control = json!({"protocol_version":"2.2","actions":[],"checkpoint":checkpoint,
            "phase_result":{"next_phase":"research","reason":"scripted reuse flow"}});
        if turn == 1 {
            let request = MemoryRequest::Read(ReadSpec {
                reference: self.reference.clone(),
                offset: 0,
                length: 2,
            });
            control["actions"] = json!([{"type":"request_memory","request":request}]);
        } else if turn == 2 {
            // The host supplies the requested original in this turn's input. Supply is only
            // confirmed once this invocation succeeds, so the reuse is submitted next turn.
            if !request
                .prompt
                .contains(MATERIAL_TEXT.chars().take(2).collect::<String>().as_str())
            {
                return Err(TurnError::new(
                    "FIXTURE_SUPPLY",
                    "the supplied original did not reach the agent input",
                ));
            }
        } else if self.complete_chain && turn >= 4 {
            let bytes = tokio::fs::read(request.binding.workspace.join(".mathcat-context.json"))
                .await
                .unwrap();
            let context: Value = serde_json::from_slice(&bytes).unwrap();
            let reuses = context["project_memory"]["reuses"]
                .as_array()
                .expect("host must supply reuse results to the consuming agent");
            let record = reuses
                .iter()
                .find(|r| r["reference"]["memory_id"] == self.reference.memory_id)
                .expect("submitted reuse ID must reach the next real input");
            control["actions"] = json!([{"type":"submit_candidate","claim":"Synthetic application of the quoted material","proof":"Offline protocol fixture; no mathematical quality claim.","declared_premises":[],"memory_ids":[self.reference.memory_id],"memory_reuse_ids":[record["reuse_id"]]}]);
            control["phase_result"] = json!({"next_phase":"waiting","reason":"await independent review","wait_for":"review"});
        } else if let Some(receipt_id) = self.supplied_receipt().await? {
            let submission = ReuseSubmission {
                reference: self.reference.clone(),
                intended_use: ReusePurpose::MaterialReference,
                read_receipt_ids: vec![receipt_id],
                required_ranges: vec![ReuseRange {
                    offset: 0,
                    length: 2,
                    label: "fragment".into(),
                }],
                conditions_mapping: vec![],
                unresolved_conditions: vec![],
            };
            control["actions"] = json!([{"type":"submit_memory_reuse","submission":submission}]);
        }
        Ok(control)
    }
}

#[async_trait::async_trait]
impl V2Backend for ScriptedReuse {
    async fn preflight(&self) -> Result<Value, TurnError> {
        Ok(json!({"adapter":"scripted-reuse-fixture","real_model_calls":false}))
    }

    async fn run_turn(
        &self,
        request: TurnRequest,
        _events: mpsc::Sender<Value>,
        _cancel: CancellationToken,
    ) -> Result<TurnOutput, TurnError> {
        let control = if request.binding.role == "reviewer" && self.complete_chain {
            let packet: Value = serde_json::from_slice(
                &tokio::fs::read(request.binding.workspace.join("verification-packet.json"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            let entries = packet["memory_reuses"]
                .as_array()
                .expect("frozen reuse packet");
            assert_eq!(entries.len(), 1);
            assert!(
                packet.to_string().contains("精确"),
                "reviewer receives exact original"
            );
            assert!(
                !request.prompt.contains("search-memory"),
                "review has no project browsing authority"
            );
            let checks:Vec<Value>=entries.iter().flat_map(|r|r["obligations"].as_array().into_iter().flatten()).map(|o|json!({"id":o["id"],"resolved":true,"explanation":"synthetic reviewer checked exact supplied range"})).collect();
            json!({"verification":{"snapshot_hash":packet["snapshot_hash"],"verdict":if self.accept_review {"correct"} else {"wrong"},"repair_hints":if self.accept_review {""} else {"The historical assumption does not hold for this application"},"claim_coverage":self.accept_review,"goal_coverage":false,"verification_report":{"summary":"Scripted independent protocol review, not actual mathematics","critical_errors":if self.accept_review {json!([])} else {json!([{"location":"reuse mapping","issue":"historical assumption mismatches current condition"}])},"gaps":[],"checked_items":["quoted conditions"],"unresolved_materials":[],"checked_dependency_ids":[],"repair_checks":[],"premise_audit_status":"complete","checked_premise_ids":[],"undeclared_premises":[],"applicability_gaps":[],"checked_reuse_ids":entries.iter().map(|r|r["reuse_id"].clone()).collect::<Vec<_>>(),"reuse_checks":checks}}})
        } else if request.binding.role == "main" {
            self.main_control(&request).await?
        } else {
            return Err(TurnError::new("FIXTURE_ROLE", "unexpected role"));
        };
        if let Some(path) = &request.control_path {
            tokio::fs::write(path, control.to_string())
                .await
                .map_err(|e| TurnError::new("FIXTURE_IO", e.to_string()))?;
        }
        Ok(TurnOutput {
            native_session_id: Some(
                request
                    .binding
                    .native_session_id
                    .clone()
                    .unwrap_or_else(|| "scripted-native".into()),
            ),
            text: "scripted reuse turn; no model call.".into(),
            ..TurnOutput::default()
        })
    }
}

#[tokio::test]
async fn reuse_chain_is_traceable_to_original_version_and_receipt() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db = temp.path().join("acceptance.sqlite");
    let data = temp.path().join("data");

    // Session A leaves one frozen material behind.
    let (store_a, service_a) = open_session(&db, &data).await;
    let project = store_a
        .create_project(json!({"problem": "acceptance fixture"}), "create")
        .await
        .expect("create project");
    let project_id = project["id"].as_str().expect("project id").to_owned();
    let artifact = store_a
        .put_artifact(
            &project_id,
            "material.md",
            MATERIAL_TEXT.as_bytes(),
            "text/plain",
        )
        .await
        .expect("put artifact");
    store_a
        .mutate(&project_id, "fixture.material_import", None, |state| {
            let row = state["artifacts"]
                .as_array_mut()
                .expect("artifacts")
                .iter_mut()
                .find(|row| row["id"] == artifact["id"])
                .expect("artifact row");
            row["source_type"] = json!("user_import");
            Ok(json!({"imported": true}))
        })
        .await
        .expect("import material");
    let first = service_a
        .list_project_memory(&project_id, MemoryFilter::default())
        .await
        .expect("list");
    let unfrozen = MemoryRef {
        memory_id: first.items[0].memory_id.clone(),
        revision: first.items[0].revision,
    };
    freeze_memory_body(&service_a, &project_id, &unfrozen)
        .await
        .expect("freeze body");
    let page = service_a
        .list_project_memory(&project_id, MemoryFilter::default())
        .await
        .expect("list after freeze");
    let frozen = page
        .items
        .iter()
        .find(|version| version.body_ref.is_some())
        .expect("frozen version");
    let reference = MemoryRef {
        memory_id: frozen.memory_id.clone(),
        revision: frozen.revision,
    };
    drop(service_a);
    drop(store_a);

    // Session B runs a scripted agent that reads the original and submits a reuse record.
    let store_b = V2Store::connect(&db, &data).await.expect("reconnect");
    let backend = Arc::new(ScriptedReuse {
        store: store_b.clone(),
        project: project_id.clone(),
        reference: reference.clone(),
        main_turns: AtomicUsize::new(0),
        complete_chain: false,
        accept_review: true,
    });
    let service_b = V2Service::with_backend(store_b.clone(), V2Config::default(), backend);
    service_b
        .start_run(
            &project_id,
            json!({"start_authorized":true,"mode":"delegated","duration_seconds":60,
                "limits":{"max_invocations":10,"max_partners":0}}),
            "scripted-reuse-run",
        )
        .await
        .expect("start run");

    let submitted = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let state = store_b.read(&project_id).await.expect("read state");
            if let Some(row) = state["memory_reuses"]
                .as_array()
                .into_iter()
                .flatten()
                .next()
            {
                return row.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let Ok(record) = submitted else {
        let state = store_b.read(&project_id).await.expect("read state");
        let control_errors: Vec<Value> = state["memories"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter(|row| row["kind"] == "control_error")
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        panic!(
            "no reuse record within 30s: runs={} sessions={} requests={} receipts={} usage={} control_errors={}",
            state["runs"],
            state["sessions"],
            state["memory_requests"],
            state["memory_read_receipts"],
            state["usage"],
            json!(control_errors)
        );
    };
    service_b.shutdown().await.expect("shutdown");

    assert_eq!(record["host_status"], json!("eligible"));
    assert_eq!(record["revision"], json!(reference.revision));

    let uses = service_b
        .project_memory_uses(&project_id, &reference.memory_id)
        .await
        .expect("uses");
    let reuse = uses["reuses"]
        .as_array()
        .expect("reuses")
        .iter()
        .find(|row| row["reuse_id"] == record["reuse_id"])
        .expect("the submitted reuse is listed");

    assert_eq!(
        reuse["revision"],
        json!(reference.revision),
        "the chain names the exact memory version"
    );
    let receipt_ids = reuse["read_receipt_ids"]
        .as_array()
        .expect("the chain exposes its read receipts");
    assert_eq!(
        receipt_ids.len(),
        1,
        "exactly the receipt that was supplied"
    );
    let frozen_original = reuse["frozen_original"]
        .as_array()
        .expect("the chain exposes the frozen original");
    assert_eq!(
        frozen_original[0]["text"],
        json!(MATERIAL_TEXT.chars().take(2).collect::<String>()),
        "the chain reaches the exact original text that was supplied"
    );
}

#[tokio::test]
async fn consuming_agent_receives_reuse_id_and_independent_review_can_admit() {
    for accept_review in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let (store, service) =
            open_session(&temp.path().join("e2e.sqlite"), &temp.path().join("data")).await;
        let project = store
            .create_project(
                json!({"problem":"synthetic end-to-end memory application"}),
                "create",
            )
            .await
            .unwrap();
        let pid = project["id"].as_str().unwrap().to_owned();
        let artifact = store
            .put_artifact(&pid, "original.md", MATERIAL_TEXT.as_bytes(), "text/plain")
            .await
            .unwrap();
        store
            .mutate(&pid, "fixture.import", None, |s| {
                s["artifacts"][0]["source_type"] = json!("user_import");
                Ok(json!({"id":artifact["id"]}))
            })
            .await
            .unwrap();
        let page = service
            .list_project_memory(&pid, MemoryFilter::default())
            .await
            .unwrap();
        freeze_memory_body(
            &service,
            &pid,
            &MemoryRef {
                memory_id: page.items[0].memory_id.clone(),
                revision: page.items[0].revision,
            },
        )
        .await
        .unwrap();
        let page = service
            .list_project_memory(&pid, MemoryFilter::default())
            .await
            .unwrap();
        let reference = MemoryRef {
            memory_id: page.items[0].memory_id.clone(),
            revision: page.items[0].revision,
        };
        drop(service);
        drop(store);
        let store = V2Store::connect(&temp.path().join("e2e.sqlite"), &temp.path().join("data"))
            .await
            .unwrap();
        let backend = Arc::new(ScriptedReuse {
            store: store.clone(),
            project: pid.clone(),
            reference: reference.clone(),
            main_turns: AtomicUsize::new(0),
            complete_chain: true,
            accept_review,
        });
        let service = V2Service::with_backend(store.clone(), V2Config::default(), backend);
        service.start_run(&pid,json!({"start_authorized":true,"mode":"delegated","duration_seconds":60,"limits":{"max_invocations":8,"max_partners":0}}),"e2e").await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let s = store.read(&pid).await.unwrap();
                if (accept_review && !s["facts"].as_array().unwrap().is_empty())
                    || (!accept_review
                        && s["reviews"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|r| r["verdict"] == "rejected"))
                {
                    break s;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await;
        service.shutdown().await.unwrap();
        let state = result.expect(
            "reading then reuse then candidate then independent review must produce a fact",
        );
        if !accept_review {
            assert_eq!(state["facts"], json!([]));
            assert_eq!(state["memory_reuses"][0]["review_status"], "rejected");
            continue;
        }
        assert_eq!(state["facts"][0]["assurance"], "model_reviewed");
        assert_eq!(state["memory_reuses"][0]["review_status"], "accepted");
        let histories = service
            .project_memory_history(&pid, &reference.memory_id)
            .await
            .unwrap();
        assert!(histories.iter().any(|v| v.revision == reference.revision));
        let page = service
            .list_project_memory(&pid, MemoryFilter::default())
            .await
            .unwrap();
        service
            .change_project_memory(
                &pid,
                research_domain::project_memory::MemoryUserChange {
                    reference: reference.clone(),
                    expected_catalog_revision: page.catalog_revision,
                    reason: "fixture retracts supporting source".into(),
                    change: research_domain::project_memory::MemoryChange::Withdraw,
                },
                "withdraw-source",
            )
            .await
            .unwrap();
        let withdrawn = store.read(&pid).await.unwrap();
        assert_eq!(
            withdrawn["facts"][0]["validity"], "challenged",
            "an admitted consuming Fact must stop being current when its reused source is withdrawn"
        );
        let old = service
            .read_project_memory(
                &pid,
                ReadSpec {
                    reference: reference.clone(),
                    offset: 0,
                    length: 12000,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            old.text, MATERIAL_TEXT,
            "withdrawal preserves exact original bytes"
        );
        assert_eq!(serde_json::to_value(old.lifecycle).unwrap(), "withdrawn");
    }
}

#[tokio::test]
async fn storage_gate_rejects_corrupted_reused_original_before_admission() {
    let temp = tempfile::tempdir().unwrap();
    let (store, service) =
        open_session(&temp.path().join("gate.sqlite"), &temp.path().join("data")).await;
    let project = store
        .create_project(json!({"problem":"gate file corruption"}), "create")
        .await
        .unwrap();
    let pid = project["id"].as_str().unwrap();
    let source = store
        .put_artifact(pid, "source.txt", b"exact external source", "text/plain")
        .await
        .unwrap();
    let proof = store
        .put_artifact(pid, "proof.txt", b"synthetic consuming proof", "text/plain")
        .await
        .unwrap();
    store
        .mutate(pid, "fixture.import", None, |s| {
            s["artifacts"][0]["source_type"] = json!("user_import");
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let page = service
        .list_project_memory(pid, MemoryFilter::default())
        .await
        .unwrap();
    freeze_memory_body(
        &service,
        pid,
        &MemoryRef {
            memory_id: page.items[0].memory_id.clone(),
            revision: page.items[0].revision,
        },
    )
    .await
    .unwrap();
    let page = service
        .list_project_memory(pid, MemoryFilter::default())
        .await
        .unwrap();
    let reference = MemoryRef {
        memory_id: page.items[0].memory_id.clone(),
        revision: page.items[0].revision,
    };
    let research_domain::project_memory::BodyRef::Artifact { artifact: body, .. } =
        page.items[0].body_ref.as_ref().unwrap()
    else {
        panic!("artifact body")
    };
    store.mutate(pid,"fixture.reviewed_candidate",None,|s|{
        s["runs"]=json!([{"id":"r","state":"running","control_epoch":1,"deadline_at":null,"limits":{"duration_seconds":null}}]);
        s["candidates"]=json!([{"id":"c","run_id":"r","control_epoch":1,"author_session_id":"author","snapshot_hash":"snapshot","problem_version":1,"proof_artifact_id":proof["id"],"claim":"synthetic application","memory_ids":[reference.memory_id],"memory_reuse_ids":["reuse"]}]);
        s["reviews"]=json!([{"id":"review","candidate_id":"c","snapshot_hash":"snapshot","reviewer_session_id":"independent","state":"completed","verdict":"accepted"}]);
        s["memory_reuses"]=json!([{"id":"reuse","reuse_id":"reuse","reference":reference,"memory_id":reference.memory_id,"revision":reference.revision,"problem_version":1,"candidate_id":"c","review_id":"review","host_status":"eligible","review_status":"accepted","intended_use":"material_reference","obligations":[]}]);
        Ok(Value::Null)
    }).await.unwrap();
    let state = store.read(pid).await.unwrap();
    let path = state["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == body.id)
        .unwrap()["path"]
        .as_str()
        .unwrap();
    assert_ne!(body.id, proof["id"].as_str().unwrap());
    tokio::fs::write(path, b"tampered after review")
        .await
        .unwrap();
    let error = store
        .admit_candidate(pid, "c")
        .await
        .expect_err("storage must verify reused original bytes, independently of UI/core");
    assert_eq!(error.code, "ARTIFACT_CORRUPTED");
    assert_eq!(store.read(pid).await.unwrap()["facts"], json!([]));
    // Content-addressed artifacts with identical bytes share a file: both bindings detect corruption.
    assert_eq!(
        store
            .read_artifact(pid, source["id"].as_str().unwrap())
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_CORRUPTED"
    );
}

struct UnexpectedBackend(AtomicUsize);
#[async_trait::async_trait]
impl V2Backend for UnexpectedBackend {
    async fn preflight(&self) -> Result<Value, TurnError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(TurnError::new(
            "UNEXPECTED_MODEL",
            "offline recovery must not restart uncertain execution",
        ))
    }
    async fn run_turn(
        &self,
        _: TurnRequest,
        _: mpsc::Sender<Value>,
        _: CancellationToken,
    ) -> Result<TurnOutput, TurnError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(TurnError::new(
            "UNEXPECTED_MODEL",
            "offline recovery must not restart uncertain execution",
        ))
    }
}

#[tokio::test]
async fn crash_after_request_or_preparation_preserves_records_without_backend_retry() {
    for phase in ["pending", "prepared"] {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("recovery.sqlite");
        let data = temp.path().join("data");
        let store = V2Store::connect(&db, &data).await.unwrap();
        let p = store
            .create_project(json!({"problem":"request preparation crash"}), phase)
            .await
            .unwrap();
        let pid = p["id"].as_str().unwrap();
        store.mutate(pid,"fixture.crash",None,|s|{
            s["runs"]=json!([{"id":"r","state":"running","control_epoch":1,"deadline_at":null,"limits":{"max_invocations":10,"duration_seconds":null}}]);
            s["sessions"]=json!([{"id":"s","run_id":"r","role":"main","state":"active","control_epoch":1,"current_invocation_id":"call","problem_version":1}]);
            s["usage"]=json!([{"id":"call","session_id":"s","run_id":"r","state":"running","dispatch_started":false}]);
            s["memory_requests"]=json!([{"id":"request","session_id":"s","run_id":"r","state":phase,"prepared_invocation_id":if phase=="prepared"{json!("call")}else{Value::Null}}]);
            if phase=="prepared"{s["memory_read_receipts"]=json!([{"id":"receipt","prepared_invocation_id":"call","delivery_state":"prepared"}]);}
            Ok(Value::Null)
        }).await.unwrap();
        let before = store.read(pid).await.unwrap();
        drop(store);
        let store = V2Store::connect(&db, &data).await.unwrap();
        let backend = Arc::new(UnexpectedBackend(AtomicUsize::new(0)));
        let service = V2Service::with_backend(store.clone(), V2Config::default(), backend.clone());
        service.recover().await.unwrap();
        service.recover().await.unwrap();
        service.shutdown().await.unwrap();
        let state = store.read(pid).await.unwrap();
        assert_eq!(backend.0.load(Ordering::SeqCst), 0);
        assert_eq!(state["usage"][0]["state"], "unknown");
        assert_eq!(state["runs"][0]["outstanding_cancellation"], true);
        assert_eq!(state["memory_requests"], before["memory_requests"]);
        assert_eq!(
            state["memory_read_receipts"],
            before["memory_read_receipts"]
        );
        assert_eq!(state["candidates"], json!([]));
    }
}

struct SeedThreeKinds {
    submission: Value,
}
#[async_trait::async_trait]
impl V2Backend for SeedThreeKinds {
    async fn preflight(&self) -> Result<Value, TurnError> {
        Ok(json!({"real_model_calls":false}))
    }
    async fn run_turn(
        &self,
        request: TurnRequest,
        _: mpsc::Sender<Value>,
        _: CancellationToken,
    ) -> Result<TurnOutput, TurnError> {
        let mut control = if request.binding.role == "reviewer" {
            let packet: Value = serde_json::from_slice(
                &tokio::fs::read(request.binding.workspace.join("verification-packet.json"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            json!({"verification":{"snapshot_hash":packet["snapshot_hash"],"verdict":"correct","repair_hints":"","claim_coverage":true,"goal_coverage":false,"verification_report":{"summary":"Synthetic independent protocol receipt, not mathematical verification","critical_errors":[],"gaps":[],"checked_items":["synthetic source seed"],"unresolved_materials":[],"checked_dependency_ids":[],"repair_checks":[],"premise_audit_status":"complete","checked_premise_ids":[],"undeclared_premises":[],"applicability_gaps":[]}}})
        } else if request.binding.role == "main" {
            json!({"protocol_version":"2.2","actions":[{"type":"register_experiment","submission":self.submission},{"type":"submit_candidate","claim":"Synthetic original conclusion","proof":"Synthetic source proof for protocol acceptance only.","declared_premises":[],"covers_goal":false}],"checkpoint":{"proof_goal":"seed sources","local_assumptions":[],"symbols":[],"unfinished_steps":[],"next_step":"independent review","draft_refs":[]},"phase_result":{"next_phase":"waiting","reason":"await seed review","wait_for":"review"}})
        } else {
            return Err(TurnError::new(
                "FIXTURE_ROLE",
                "seed backend only implements researchers and reviewers",
            ));
        };
        if request.binding.role == "main" && request.binding.native_session_id.is_none() {
            control["actions"].as_array_mut().unwrap().insert(0,json!({"type":"frame_problem","expected_revision":1,"math_statement":"synthetic source persistence","research_description":"program and result are historical references, not target inputs","problem_source_artifact_ids":[]}));
        }
        tokio::fs::write(request.control_path.unwrap(), control.to_string())
            .await
            .unwrap();
        Ok(TurnOutput {
            native_session_id: Some(format!("seed-{}", request.binding.session_id)),
            text: "offline source seeding".into(),
            ..TurnOutput::default()
        })
    }
}

#[tokio::test]
async fn conclusion_material_and_experiment_are_exact_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("three.sqlite");
    let data = temp.path().join("data");
    let store = V2Store::connect(&db, &data).await.unwrap();
    let p = store
        .create_project(json!({"problem":"synthetic source persistence"}), "create")
        .await
        .unwrap();
    let pid = p["id"].as_str().unwrap();
    let program = store
        .put_artifact(pid, "check.py", b"assert 2+2 == 4\n", "text/plain")
        .await
        .unwrap();
    let result = store
        .put_artifact(
            pid,
            "reported-result.txt",
            b"model reports success; execution not observed",
            "text/plain",
        )
        .await
        .unwrap();
    store
        .mutate(pid, "fixture.import", None, |s| {
            for a in s["artifacts"].as_array_mut().unwrap() {
                a["source_type"] = json!("user_import");
            }
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let unknown = json!({"value":null,"provenance":"unknown","evidence_refs":[],"unknown_reason":"not observed by host"});
    let submission = json!({"program_ref":{"id":program["id"],"sha256":program["sha256"]},"input_refs":[],"result_refs":[{"id":result["id"],"sha256":result["sha256"]}],"verification_refs":[],"parameters":unknown,"seeds":unknown,"environment":unknown,"command":unknown,"exit_code":unknown,"started_at":unknown,"ended_at":unknown});
    let service = V2Service::with_backend(
        store.clone(),
        V2Config::default(),
        Arc::new(SeedThreeKinds { submission }),
    );
    service.start_run(pid,json!({"start_authorized":true,"mode":"delegated","duration_seconds":60,"limits":{"max_invocations":5,"max_partners":0}}),"seed").await.unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let s = store.read(pid).await.unwrap();
            if !s["facts"].as_array().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await;
    if ready.is_err() {
        let s = store.read(pid).await.unwrap();
        service.shutdown().await.unwrap();
        panic!(
            "seed failed: runs={} sessions={} candidates={} reviews={} receipts={}",
            s["runs"], s["sessions"], s["candidates"], s["reviews"], s["action_receipts"]
        );
    }
    service.shutdown().await.unwrap();
    let page = service
        .list_project_memory(pid, MemoryFilter::default())
        .await
        .unwrap();
    for v in page.items.iter().filter(|v| {
        matches!(
            v.kind,
            research_domain::project_memory::MemoryKind::Conclusion
                | research_domain::project_memory::MemoryKind::Experiment
                | research_domain::project_memory::MemoryKind::Material
        )
    }) {
        freeze_memory_body(
            &service,
            pid,
            &MemoryRef {
                memory_id: v.memory_id.clone(),
                revision: v.revision,
            },
        )
        .await
        .unwrap();
    }
    let before = service
        .list_project_memory(pid, MemoryFilter::default())
        .await
        .unwrap();
    let mut originals = Vec::new();
    for v in before.items.iter().filter(|v| v.body_ref.is_some()) {
        let reference = MemoryRef {
            memory_id: v.memory_id.clone(),
            revision: v.revision,
        };
        originals.push(
            service
                .read_project_memory(
                    pid,
                    ReadSpec {
                        reference,
                        offset: 0,
                        length: 12000,
                    },
                )
                .await
                .unwrap(),
        );
    }
    assert!(
        before
            .items
            .iter()
            .any(|v| v.kind == research_domain::project_memory::MemoryKind::Conclusion)
    );
    assert!(
        before
            .items
            .iter()
            .any(|v| v.kind == research_domain::project_memory::MemoryKind::Experiment)
    );
    drop(service);
    drop(store);
    let (store, service) = open_session(&db, &data).await;
    assert_eq!(
        service
            .list_project_memory(pid, MemoryFilter::default())
            .await
            .unwrap(),
        before
    );
    for original in originals {
        assert_eq!(
            service
                .read_project_memory(
                    pid,
                    ReadSpec {
                        reference: original.reference.clone(),
                        offset: 0,
                        length: 12000
                    }
                )
                .await
                .unwrap(),
            original
        );
    }
    let state = store.read(pid).await.unwrap();
    let experiment = &state["memory_experiments"][0];
    assert_eq!(experiment["execution_observed"], false);
    assert_eq!(experiment["assurance"], "unreviewed");
    assert!(experiment["submission"]["exit_code"]["value"].is_null());
}
