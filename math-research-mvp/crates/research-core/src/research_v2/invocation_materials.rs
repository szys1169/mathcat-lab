//! Freeze file inputs before a database commit; recovery never rereads mutable drafts.
use super::{
    Path, V2Result, V2Service, Value, action_policy, array, err, json, read_workspace_text,
    verification,
};

pub(super) async fn prepare(
    service: &V2Service,
    project: &str,
    p: &mut Value,
    workspace: &Path,
) -> V2Result<()> {
    let state = service.store.read(project).await?;
    let sid = p["session_id"].as_str().unwrap_or_default().to_owned();
    let call = p["output"]["invocation_id"]
        .as_str()
        .or_else(|| p["output"]["id"].as_str())
        .unwrap_or_default()
        .to_owned();
    let mut materials = Vec::new();
    for (index, a) in array(&p["control"], "actions").iter().enumerate() {
        let result=async {
            action_policy::authorize_session_action(&state,&sid,a)?;
            match a["type"].as_str().unwrap_or_default(){
                "submit_memory_reuse"=>{
                    let input=serde_json::from_value(a["submission"].clone())?;
                    let basis=super::memory_reuse::prepare_condition_basis(service,project,&input).await?;
                    Ok(json!({"condition_basis":basis}))
                },
                "register_experiment"=>{
                    let submission = serde_json::from_value(a["submission"].clone())?;
                    let experiment = super::memory_experiments::prepare_experiment(service,project,&submission).await?;
                    Ok(json!({"experiment":experiment}))
                },
                "submit_candidate"=>{
                    let proof=if let Some(path)=a["proof_path"].as_str(){read_workspace_text(workspace,path).await?}else{a["proof"].as_str().unwrap_or_default().to_owned()};
                    if proof.trim().is_empty(){return Err(err("CONTROL_INVALID","提交需要完整证明正文或有效 proof_path"));}
                    let artifact=service.store.put_artifact(project,&format!("candidate-{call}-{index}.md"),proof.as_bytes(),"text/markdown").await?;
                    Ok(json!({"proof_artifact":artifact}))
                },
                "record_finding"=>{
                    let mut paths=Vec::new();
                    for key in ["draft_path","proof_path"]{if let Some(path)=a[key].as_str(){paths.push(path.to_owned());}}
                    for draft in array(a,"draft_refs"){
                        paths.push(draft.as_str().or_else(||draft["path"].as_str()).ok_or_else(||err("INVALID_FINDING","草稿引用需要相对路径"))?.to_owned());
                    }
                    paths.sort();paths.dedup();
                    if paths.len()>16{return Err(err("RESOURCE","一次成果最多冻结16份原稿"));}
                    let mut frozen=Vec::new();
                    for path in paths {
                        let body=read_workspace_text(workspace,&path).await?;
                        let artifact=service.store.put_artifact(project,"finding-draft.md",body.as_bytes(),"text/markdown").await?;
                        frozen.push(json!({"kind":"artifact","id":artifact["id"],"artifact_id":artifact["id"],"revision":1,"sha256":artifact["sha256"],"original_path":path}));
                    }
                    let mut enriched=a.clone();enriched["draft_artifact_refs"]=json!(frozen);enriched["original_output_artifact_id"]=p["output"]["id"].clone();
                    let bytes=serde_json::to_vec_pretty(&enriched)?;
                    let snapshot=service.store.put_artifact(project,"finding-snapshot.json",&bytes,"application/json").await?;
                    Ok(json!({"enriched":enriched,"snapshot":snapshot}))
                },
                _=>Ok(json!({})),
            }
        }.await;
        materials.push(match result {
            Ok(v) => v,
            Err(e) => json!({"error":{"code":e.code,"message":e.message}}),
        });
    }
    p["materials"] = json!(materials);
    if p["prepared"]["session"]["role"] == "reviewer" {
        p["review_control"] =
            verification::normalize(&p["control"], &p["prepared"]["verification_packet"]);
        p["review_report_artifact"] = service
            .store
            .put_artifact(
                project,
                &format!("verification-{sid}.json"),
                p["review_control"].to_string().as_bytes(),
                "application/json",
            )
            .await?;
    }
    Ok(())
}

pub(super) async fn verify(service: &V2Service, project: &str, p: &Value) -> V2Result<()> {
    let mut records = vec![p["output"].clone()];
    if p["output"]["control_artifact_id"].is_string() {
        let (artifact, bytes) = service
            .store
            .read_artifact(
                project,
                p["output"]["control_artifact_id"].as_str().unwrap(),
            )
            .await?;
        if artifact["sha256"] != p["output"]["control_sha256"]
            || serde_json::from_slice::<Value>(&bytes)? != p["control"]
        {
            return Err(err("ACTION_PAYLOAD_CONFLICT", "冻结控制文件与保存输出不符"));
        }
    }
    for m in array(p, "materials") {
        for basis in array(m, "condition_basis") {
            records.extend(array(basis, "artifact_refs").iter().cloned());
        }

        for reference in array(&m["experiment"], "artifact_refs") {
            records.push(reference.clone());
        }
        for key in ["proof_artifact", "snapshot"] {
            if m[key].is_object() {
                records.push(m[key].clone());
            }
        }
        for r in array(&m["enriched"], "draft_artifact_refs") {
            records.push(r.clone());
        }
    }
    if p["review_report_artifact"].is_object() {
        records.push(p["review_report_artifact"].clone());
    }
    for r in records {
        let (actual, _) = service
            .store
            .read_artifact(project, r["id"].as_str().unwrap_or_default())
            .await?;
        if actual["sha256"] != r["sha256"] {
            return Err(err("MATERIAL_MISMATCH", "冻结材料指纹改变"));
        }
    }
    Ok(())
}
