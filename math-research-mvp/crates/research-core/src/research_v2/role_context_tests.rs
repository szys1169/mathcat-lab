use super::*;
use crate::research_v2::V2Store;

fn fixture(role: &str) -> (Value, Value) {
    let statement = "For every x there exists C(x); not necessarily a uniform C.";
    let state = json!({"id":"p","revision":7,"problem_version":1,"workspace_path":"fixture","problem":"For every x, prove P(x)","sessions":[{"id":"s"}],"nodes":[{"id":"allowed","body":"source"},{"id":"secret","body":"AUTHOR-HISTORY-SENTINEL"}],"memories":[{"id":"other","text":"AUTHOR-HISTORY-SENTINEL"}],"facts":[],"artifacts":[],"problem_spec":{"revision":1,"math_statement":"For every x, prove P(x)"}});
    let prepared = json!({"invocation_id":"call","session":{"id":"s","role":role,"focus":"prove lemma","native_session_id":null},"run":{"deadline_at":null},"problem":state["problem"],"lab":{"task_contract":{"id":"c","revision":1,"content_hash":"h","session_id":"s","objective":"prove lemma"},"problem_spec":state["problem_spec"],"background_job":{"source_refs":["allowed"],"source_snapshot":[{"collection":"nodes","source":{"id":"allowed","revision":1,"body":"source"}}]}},"exact_statements":{"statements":[{"id":"allowed","revision":1,"text":statement,"sha256":digest(statement)}],"unavailable":[]},"statement_supply":[{"id":"allowed","revision":1,"text":statement,"sha256":digest(statement)}],"verification_packet":{"problem":state["problem"],"candidate":{"id":"candidate"},"missing":[]},"review_proof":"PROOF-SENTINEL","memories":[],"commands":[]});
    (state, prepared)
}

#[test]
fn harness_context_role_matrix() {
    for role in [
        "main", "partner", "reviewer", "advisor", "memory", "display",
    ] {
        let (state, p) = fixture(role);
        let result = compile_context(&state, &p, role, Path::new("control.json")).unwrap();
        assert_eq!(result["manifest"]["role"], role);
        assert!(result["prompt"].as_str().unwrap().contains("control.json"));
        if !matches!(role, "main" | "partner") {
            assert!(!result.to_string().contains("AUTHOR-HISTORY-SENTINEL"));
            assert!(!result["prompt"].as_str().unwrap().contains("领研猫专属"));
        }
        if matches!(role, "advisor" | "memory" | "display") {
            assert_eq!(
                result["tool_context"]["records"].as_array().unwrap().len(),
                1
            );
        }
    }
}

#[test]
fn harness_context_manifest_matches_input() {
    let (state, p) = fixture("partner");
    let r = compile_context(&state, &p, "partner", Path::new("control.json")).unwrap();
    assert_eq!(
        r["manifest"]["prompt_sha256"],
        digest(r["prompt"].as_str().unwrap())
    );
    assert_eq!(
        r["manifest"]["tool_context_sha256"],
        digest(&r["tool_context"].to_string())
    );
    let items = array(&r["manifest"], "items");
    assert!(
        items
            .iter()
            .any(|v| v["delivery"] == "inline" && v["ref"] == "allowed")
    );
    assert!(
        items
            .iter()
            .any(|v| v["delivery"] == "queryable" && v["ref"] == "secret")
    );
    assert!(
        r["prompt"]
            .as_str()
            .unwrap()
            .contains("not necessarily a uniform C")
    );
}

#[test]
fn harness_context_fresh_resume_rebound() {
    let (state, mut p) = fixture("main");
    p["session"]["native_session_id"] = json!("native-1");
    let full = compile_context(&state, &p, "main", Path::new("c")).unwrap();
    assert_eq!(full["manifest"]["mode"], "full");
    p["session"]["context_delivery"] = json!({"native_session_id":"native-1","contract_ref":{"id":"c","revision":1,"content_hash":"h"},"problem_version":1});
    let delta = compile_context(&state, &p, "main", Path::new("c")).unwrap();
    assert_eq!(delta["manifest"]["mode"], "delta");
    p["session"]["native_session_id"] = json!("native-2");
    assert_eq!(
        compile_context(&state, &p, "main", Path::new("c")).unwrap()["manifest"]["mode"],
        "full"
    );
    p["session"]["native_session_id"] = json!("native-1");
    p["lab"]["task_contract"]["revision"] = json!(2);
    assert_eq!(
        compile_context(&state, &p, "main", Path::new("c")).unwrap()["manifest"]["mode"],
        "full"
    );
}

#[test]
fn harness_context_missing_evidence_fails_closed() {
    let (state, mut p) = fixture("reviewer");
    p["exact_statements"]["unavailable"] = json!([]);
    p["verification_packet"]["unresolved_materials"] = json!(["Missing dependency missing"]);
    let r = compile_context(&state, &p, "reviewer", Path::new("c")).unwrap();
    assert_ne!(array(&r["manifest"], "missing_required").len(), 0);
    assert!(r["prompt"].as_str().unwrap().contains("inconclusive"));
    assert_eq!((array(&r["tool_context"], "experience_records")).len(), 0);
}

#[test]
fn harness_context_auxiliary_uses_frozen_sources() {
    let (mut state, p) = fixture("memory");
    state["nodes"][0]["body"] = json!("newer unrelated revision");
    state["nodes"][0]["revision"] = json!(2);
    let r = compile_context(&state, &p, "memory", Path::new("c")).unwrap();
    assert_eq!(r["tool_context"]["records"][0]["body"], "source");
    assert_eq!(r["tool_context"]["records"][0]["revision"], 1);
}

#[test]
fn harness_context_manifest_lists_only_actual_role_inputs() {
    for role in ["reviewer", "advisor", "memory", "display"] {
        let (state, mut p) = fixture(role);
        p["problem"] = json!("LIVE-PROBLEM-NOT-IN-REVIEW");
        p["commands"] = json!([{"text":"NONRESEARCH-COMMAND-SENTINEL"}]);
        p["retrieval"] = json!([{"text":"NONRESEARCH-RETRIEVAL-SENTINEL"}]);
        let r = compile_context(&state, &p, role, Path::new("c")).unwrap();
        let items = array(&r["manifest"], "items");
        assert!(!items.iter().any(|i| i["delivery"] == "inline"
            && matches!(i["ref"].as_str(), Some("commands" | "retrieval"))));
        assert!(
            !r["prompt"]
                .as_str()
                .unwrap()
                .contains("NONRESEARCH-COMMAND-SENTINEL")
        );
        assert!(
            items
                .iter()
                .any(|i| i["ref"] == ".mathcat-context.json" && i["delivery"] == "queryable")
        );
        if role == "reviewer" {
            assert!(!items.iter().any(|i| i["ref"] == "lab"));
            assert!(items.iter().any(|i| i["ref"] == "candidate_snapshot"));
            assert!(items.iter().any(|i| i["ref"] == "problem"
                && i["hash"] == digest(&p["verification_packet"]["problem"].to_string())));
        }
    }
}

#[tokio::test]
async fn harness_context_snapshot_and_delivery_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let store = V2Store::connect(&temp.path().join("s.sqlite"), &temp.path().join("data"))
        .await
        .unwrap();
    let project = store
        .create_project(json!({"problem":"original"}), "p")
        .await
        .unwrap();
    let pid = project["id"].as_str().unwrap();
    store.mutate(pid,"fixture",None,|s|{
        s["sessions"]=json!([{"id":"s","role":"main","problem_version":1}]);
        s["facts"]=json!([{"id":"f","claim":"For every x, P(x)","revision":1,"problem_version":1,"validity":"current","assurance":"model_reviewed","dependency_ids":[]}]);
        Ok(Value::Null)
    }).await.unwrap_err();
    // Fixture Fact creation still passes through the store's explicit Fact Gate event.
    store.mutate(pid,"fact.admitted",None,|s|{
        s["sessions"]=json!([{"id":"s","role":"main","problem_version":1}]);
        s["facts"]=json!([{"id":"f","claim":"For every x, P(x)","revision":1,"problem_version":1,"validity":"current","assurance":"model_reviewed","dependency_ids":[]}]);
        Ok(Value::Null)
    }).await.unwrap();
    let snapshot = store.read(pid).await.unwrap();
    store
        .mutate(pid, "fixture.changed", None, |s| {
            s["facts"][0]["claim"] = json!("NEW-VERSION");
            s["facts"][0]["revision"] = json!(2);
            Ok(Value::Null)
        })
        .await
        .unwrap();
    let (_, mut p) = fixture("main");
    p["session"]["problem_version"] = json!(1);
    p["context_snapshot"] = snapshot.clone();
    evidence22::prepare_turn(&store, pid, &mut p, "call")
        .await
        .unwrap();
    assert_eq!(p["statement_supply"][0]["text"], "For every x, P(x)");
    let mut state = store.read(pid).await.unwrap();
    assert!(state["sessions"][0]["context_delivery"].is_null());
    record_delivery(&mut state, &p, Some("native-1")).unwrap();
    p["session"] = state["sessions"][0].clone();
    p["session"]["native_session_id"] = json!("native-1");
    assert_eq!(
        compile_context(&snapshot, &p, "main", Path::new("c")).unwrap()["manifest"]["mode"],
        "delta"
    );
}

#[test]
fn harness_context_memory_prompt_requires_refresh_and_retry() {
    let memory = json!({"catalog_revision": 2, "responses": [], "pins": [], "reuses": []});
    for role in ["main", "partner", "advisor", "memory", "display"] {
        let (state, mut p) = fixture(role);
        p["project_memory"] = memory.clone();
        let result = compile_context(&state, &p, role, Path::new("control.json")).unwrap();
        let prompt = result["prompt"].as_str().unwrap();
        assert!(
            prompt.contains("刷新目录"),
            "role {role} must be told to refresh the directory after a failed memory request"
        );
        assert!(
            prompt.contains("新 revision"),
            "role {role} must be told to request the new revision"
        );
        assert!(
            prompt.contains("不要重复提交同一旧引用"),
            "role {role} must be told not to resubmit the stale reference"
        );
    }
    let (state, mut p) = fixture("reviewer");
    p["project_memory"] = memory;
    let result = compile_context(&state, &p, "reviewer", Path::new("control.json")).unwrap();
    assert!(!result["prompt"].as_str().unwrap().contains("项目记忆"));
}
