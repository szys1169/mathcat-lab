//! Public, project-scoped projections of executor summaries.
use super::{
    ApiResult, ApiState, CONTRACT, Deserialize, Json, ListQuery, Path, Query, State, Value, page,
    rows,
};
use super::{IntoResponse, Response, StatusCode, V2Error, json, public_project};
use research_domain::research_v2::{EVENT_ACTIVITY_DELTA, EVENT_REASONING_DELTA};
use std::collections::HashSet;

mod memory;

const EVENT_PAYLOAD_FIELDS: &[&str] = &[
    "item_id",
    "text",
    "summary",
    "source",
    "truncated",
    "tool",
    "status",
    "exit_code",
    "query",
    "command",
    "tool_name",
    "server",
    "run_id",
    "session_id",
    "invocation_id",
    "stale",
    "created_at",
];

fn trace_event(mut event: Value) -> Value {
    let mut payload = select(&event["payload"], EVENT_PAYLOAD_FIELDS);
    if event["type"] == EVENT_ACTIVITY_DELTA {
        event["type"] = EVENT_REASONING_DELTA.into();
        payload["item_id"] = event["payload"]["message_id"].clone();
    }
    payload["type"] = event["type"].clone();
    event["payload"] = payload;
    public_project(event)
}

const INDEX_FIELDS: &[&str] = &[
    "invocation_id",
    "run_id",
    "session_id",
    "role",
    "artifact_id",
    "sha256",
    "segments",
    "tool_entries",
    "truncated",
    "created_at",
];

fn superseded_invocations(snapshot: &Value) -> HashSet<&str> {
    rows(snapshot, "invocation_records")
        .iter()
        .filter(|row| row["status"] == "stale")
        .filter_map(|row| row["id"].as_str())
        .collect()
}

fn index_entry(trace: &Value, superseded: bool) -> Value {
    let mut row = select(trace, INDEX_FIELDS);
    row["stale"] = json!(superseded || trace["stale"] == true);
    row
}

fn select(value: &Value, fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|field| {
                value
                    .get(*field)
                    .map(|value| ((*field).to_owned(), value.clone()))
            })
            .collect(),
    )
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IndexQuery {
    run_id: Option<String>,
    session_id: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

pub(super) async fn index(
    State(state): State<ApiState>,
    Path(project): Path<String>,
    Query(q): Query<IndexQuery>,
) -> ApiResult<Json<Value>> {
    for id in [&q.run_id, &q.session_id].into_iter().flatten() {
        super::project_memory::valid_id(id)?;
    }
    let project = state.service.store().read(&project).await?;
    let superseded = superseded_invocations(&project);
    let traces: Vec<_> = rows(&project, "reasoning_traces")
        .iter()
        .filter(|trace| q.run_id.as_deref().is_none_or(|id| trace["run_id"] == id))
        .filter(|trace| {
            q.session_id
                .as_deref()
                .is_none_or(|id| trace["session_id"] == id)
        })
        .map(|trace| {
            index_entry(
                trace,
                trace["invocation_id"]
                    .as_str()
                    .is_some_and(|id| superseded.contains(id)),
            )
        })
        .collect();
    let mut response = page(
        &traces,
        &ListQuery {
            limit: q.limit,
            cursor: q.cursor,
            ..ListQuery::default()
        },
    )?;
    response["contract"] = CONTRACT.into();
    Ok(Json(response))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TraceQuery {
    include_events: Option<bool>,
    include_memory_context: Option<bool>,
    after: Option<u64>,
    limit: Option<usize>,
}

pub(super) async fn detail(
    State(state): State<ApiState>,
    Path((project, invocation)): Path<(String, String)>,
    Query(q): Query<TraceQuery>,
) -> ApiResult<Response> {
    super::project_memory::valid_id(&invocation)?;
    let store = state.service.store();
    let snapshot = store.read(&project).await?;
    let index = rows(&snapshot, "reasoning_traces")
        .iter()
        .find(|row| row["invocation_id"] == invocation);
    let usage = rows(&snapshot, "usage")
        .iter()
        .find(|row| row["id"] == invocation);
    let record = rows(&snapshot, "invocation_records")
        .iter()
        .find(|row| row["id"] == invocation);
    if index.is_none() && usage.is_none() && record.is_none() {
        return Err(V2Error::new("REASONING_UNAVAILABLE", "此项目没有所选调用的推理产物。").into());
    }
    let superseded = record.is_some_and(|row| row["status"] == "stale")
        || index.is_some_and(|row| row["stale"] == true);
    let mut response = json!({"contract":CONTRACT,"invocation_id":invocation,"stale":superseded});
    if q.include_memory_context == Some(true) {
        response["memory_context"] = memory::project(&snapshot, &invocation, usage);
    }
    if q.include_events == Some(true) {
        let page = store
            .invocation_trace_events(
                &project,
                &invocation,
                q.after.unwrap_or(0),
                q.limit.unwrap_or(1000),
            )
            .await?;
        response["events"] = json!(page.events.into_iter().map(trace_event).collect::<Vec<_>>());
        response["next_after"] = json!(page.next_after);
        response["scanned_truncated"] = json!(page.scanned_truncated);
    }
    if let Some(index) = index
        && let Some(artifact_id) = index["artifact_id"].as_str()
    {
        match store.read_artifact(&project, artifact_id).await {
            Ok((metadata, bytes)) if metadata["sha256"] == index["sha256"] => {
                let body: Value = serde_json::from_slice(&bytes).map_err(V2Error::from)?;
                if body["invocation_id"] == invocation
                    && body["run_id"] == index["run_id"]
                    && body["session_id"] == index["session_id"]
                {
                    response["index"] = index_entry(index, superseded);
                    let mut artifact = select(
                        &body,
                        &[
                            "invocation_id",
                            "run_id",
                            "session_id",
                            "role",
                            "model",
                            "reasoning_effort",
                            "source",
                            "truncated",
                            "created_at",
                        ],
                    );
                    artifact["segments"] = json!(
                        rows(&body, "segments")
                            .iter()
                            .map(|entry| select(
                                entry,
                                &["item_id", "order", "kind", "text", "summary"]
                            ))
                            .collect::<Vec<_>>()
                    );
                    artifact["tool_trace"] = json!(
                        rows(&body, "tool_trace")
                            .iter()
                            .map(|entry| {
                                let mut selected = select(entry, EVENT_PAYLOAD_FIELDS);
                                selected["order"] = entry["order"].clone();
                                selected["type"] = entry["type"].clone();
                                selected
                            })
                            .collect::<Vec<_>>()
                    );
                    response["artifact"] = artifact;
                    return Ok(Json(public_project(response)).into_response());
                }
            }
            Err(error) if !matches!(error.code.as_str(), "NOT_FOUND" | "FILE_ERROR") => {
                return Err(error.into());
            }
            _ => {}
        }
    }
    // Restricted status only: an absent artifact must not expose event payloads through details.
    if let Some(details) = response.as_object_mut() {
        details.remove("events");
        details.remove("next_after");
        details.remove("scanned_truncated");
    }
    response["state"] = if superseded {
        json!("stale")
    } else {
        usage.map_or_else(
            || record.map_or(Value::Null, |row| row["status"].clone()),
            |row| row["state"].clone(),
        )
    };
    Ok((
        StatusCode::NOT_FOUND,
        Json(public_project(json!({"contract":CONTRACT,"error":{
            "code":"REASONING_UNAVAILABLE","message":"此调用没有可读的推理产物。",
            "retryable":false,"user_action_required":false,"details":response
        }}))),
    )
        .into_response())
}
