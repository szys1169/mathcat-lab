//! Authenticated user views. GET never creates an agent supply receipt.
use super::{
    ApiResult, ApiState, CONTRACT, Deserialize, Json, Path, Query, State, Value, invalid, json,
};
use research_domain::project_memory::{MemoryFilter, MemoryKind, MemoryLifecycle};

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogQuery {
    kinds: Option<String>,
    states: Option<String>,
    tags: Option<String>,
    limit: Option<u16>,
    cursor: Option<String>,
}
fn enum_list<T: serde::de::DeserializeOwned>(input: Option<String>) -> ApiResult<Vec<T>> {
    input.filter(|s| !s.is_empty()).map_or_else(
        || Ok(vec![]),
        |s| {
            s.split(',')
                .map(|v| {
                    serde_json::from_value(json!(v)).map_err(|_| invalid("记忆类型或状态无效。"))
                })
                .collect()
        },
    )
}
pub(super) fn valid_id(id: &str) -> ApiResult<()> {
    if id.is_empty()
        || id.len() > 200
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(invalid("记忆标识无效。"));
    }
    Ok(())
}
pub(super) async fn list(
    State(state): State<ApiState>,
    Path(project): Path<String>,
    Query(q): Query<CatalogQuery>,
) -> ApiResult<Json<Value>> {
    let kinds: Vec<MemoryKind> = enum_list(q.kinds)?;
    let states: Vec<MemoryLifecycle> = enum_list(q.states)?;
    let tags = match q.tags {
        None => vec![],
        Some(s) => serde_json::from_str::<Vec<String>>(&s)
            .map_err(|_| invalid("tags 必须是精确标签的 JSON 数组。"))?,
    };
    let page = state
        .service
        .list_project_memory(
            &project,
            MemoryFilter {
                kinds,
                states,
                tags,
                limit: q.limit.unwrap_or(20),
                cursor: q.cursor,
            },
        )
        .await?;
    let mut response =
        serde_json::to_value(page).map_err(research_storage::research_v2::V2Error::from)?;
    response["contract"] = json!(CONTRACT);
    Ok(Json(response))
}
pub(super) async fn history(
    State(state): State<ApiState>,
    Path((project, memory)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    valid_id(&memory)?;
    let versions = state
        .service
        .project_memory_history(&project, &memory)
        .await?;
    Ok(Json(json!({"contract":CONTRACT,"versions":versions})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BodyQuery {
    revision: u64,
    #[serde(default)]
    offset: usize,
    #[serde(default = "read_limit")]
    length: usize,
}
fn read_limit() -> usize {
    12000
}
pub(super) async fn read(
    State(state): State<ApiState>,
    Path((project, memory)): Path<(String, String)>,
    Query(q): Query<BodyQuery>,
) -> ApiResult<Json<Value>> {
    valid_id(&memory)?;
    let body = state
        .service
        .read_project_memory(
            &project,
            research_domain::project_memory::ReadSpec {
                reference: research_domain::project_memory::MemoryRef {
                    memory_id: memory,
                    revision: q.revision,
                },
                offset: q.offset,
                length: q.length,
            },
        )
        .await?;
    let mut result = serde_json::to_value(body).map_err(super::V2Error::from)?;
    result["contract"] = json!(CONTRACT);
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrepareBody {
    revision: u64,
    expected_catalog_revision: u64,
}
pub(super) async fn prepare(
    State(state): State<ApiState>,
    Path((project, memory)): Path<(String, String)>,
    headers: super::HeaderMap,
    Json(body): Json<PrepareBody>,
) -> ApiResult<Json<Value>> {
    valid_id(&memory)?;
    let key = super::idempotency(&headers)?;
    let _guard = state.binding_lock.lock().await;
    let input = json!({"memory_id":memory,"revision":body.revision,"expected_catalog_revision":body.expected_catalog_revision});
    if let Some(prior) =
        super::prior_receipt(&state, &project, "memory-prepare", &key, &input).await?
    {
        return Ok(Json(prior));
    }
    let page = state
        .service
        .list_project_memory(&project, MemoryFilter::default())
        .await?;
    if page.catalog_revision != body.expected_catalog_revision {
        return Err(super::V2Error::new(
            "MEMORY_CATALOG_CONFLICT",
            "目录已更新，请刷新后再打开原文。",
        )
        .into());
    }
    let versions = state
        .service
        .project_memory_history(&project, &memory)
        .await?;
    let selected = versions
        .iter()
        .find(|v| v.revision == body.revision)
        .ok_or_else(|| super::V2Error::new("MEMORY_NOT_FOUND", "此项目无所选记忆版本。"))?;
    let reference = research_domain::project_memory::MemoryRef {
        memory_id: memory.clone(),
        revision: body.revision,
    };
    let artifact = research_core::research_v2::project_memory::freeze_memory_body(
        &state.service,
        &project,
        &reference,
    )
    .await?;
    let history = state
        .service
        .project_memory_history(&project, &memory)
        .await?;
    let bound=history.iter().find(|v|v.source_refs==selected.source_refs&&matches!(&v.body_ref,Some(research_domain::project_memory::BodyRef::Artifact{artifact:a,..}) if a.sha256==artifact.sha256)).ok_or_else(||super::V2Error::new("MEMORY_BODY_UNAVAILABLE","准确原文绑定不可用。"))?;
    let ready =
        json!({"contract":CONTRACT,"reference":{"memory_id":memory,"revision":bound.revision}});
    let result = super::mutation(
        &state,
        &project,
        "memory.body_prepared",
        "memory-prepare",
        &key,
        &input,
        move |_| Ok(ready),
    )
    .await?;
    Ok(Json(result))
}

pub(super) async fn uses(
    State(state): State<ApiState>,
    Path((project, memory)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    valid_id(&memory)?;
    let mut result = state.service.project_memory_uses(&project, &memory).await?;
    result["contract"] = json!(CONTRACT);
    Ok(Json(result))
}

pub(super) async fn change(
    State(state): State<ApiState>,
    Path((project, memory)): Path<(String, String)>,
    headers: super::HeaderMap,
    Json(change): Json<research_domain::project_memory::MemoryUserChange>,
) -> ApiResult<Json<Value>> {
    valid_id(&memory)?;
    if change.reference.memory_id != memory || change.reference.revision == 0 {
        return Err(invalid("路径与目标记忆版本不一致。"));
    }
    let key = super::idempotency(&headers)?;
    state
        .service
        .project_memory_history(&project, &memory)
        .await?;
    let mut result = state
        .service
        .change_project_memory(&project, change, &key)
        .await?;
    result["contract"] = json!(CONTRACT);
    Ok(Json(result))
}
