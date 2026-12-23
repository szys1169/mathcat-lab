use super::{Value, json, rows, select};
use std::collections::HashMap;

const COLLECTION_LIMIT: usize = 100;

fn action_calls<'a>(
    project: &'a Value,
    kind: &str,
    identifier: impl Fn(&'a Value) -> &'a Value,
) -> HashMap<&'a str, &'a str> {
    rows(project, "action_receipts")
        .iter()
        .filter(|action| action["status"] == "applied" && action["action"]["type"] == kind)
        .filter_map(|action| {
            Some((
                identifier(&action["result"]).as_str()?,
                action["invocation_id"].as_str()?,
            ))
        })
        .collect()
}

fn reference(value: &Value) -> Value {
    if value["memory_id"].is_string() && value["revision"].is_u64() {
        select(value, &["memory_id", "revision"])
    } else {
        Value::Null
    }
}

fn same_reference(left: &Value, right: &Value) -> bool {
    left["memory_id"].is_string()
        && left["revision"].is_u64()
        && left["memory_id"] == right["memory_id"]
        && left["revision"] == right["revision"]
}

fn linked_reuse(reuse: &Value, receipt: &Value) -> bool {
    receipt["receipt_id"].is_string()
        && rows(reuse, "read_receipt_ids").contains(&receipt["receipt_id"])
        && same_reference(&reuse["reference"], &receipt["reference"])
}

fn receipt_call(receipt: &Value) -> &Value {
    receipt
        .get("prepared_invocation_id")
        .unwrap_or(&receipt["invocation_id"])
}

fn truncate(items: &mut Vec<Value>, truncated: &mut bool) {
    *truncated |= items.len() > COLLECTION_LIMIT;
    items.truncate(COLLECTION_LIMIT);
}

pub(super) fn project(snapshot: &Value, invocation: &str, usage: Option<&Value>) -> Value {
    let superseded = super::superseded_invocations(snapshot);
    let requests = action_calls(snapshot, "request_memory", |result| &result["request_id"]);
    let reuses = action_calls(
        snapshot,
        "submit_memory_reuse",
        |result| &result["reuse"]["reuse_id"],
    );
    let request_call = |request: &Value| request.as_str().and_then(|id| requests.get(id).copied());
    let reuse_call = |reuse: &Value| reuse.as_str().and_then(|id| reuses.get(id).copied());
    let selected_receipts: Vec<_> = rows(snapshot, "memory_read_receipts")
        .iter()
        .filter(|row| {
            receipt_call(row) == invocation || request_call(&row["request_id"]) == Some(invocation)
        })
        .collect();
    let selected_reuses: Vec<_> = rows(snapshot, "memory_reuses")
        .iter()
        .filter(|row| {
            reuse_call(&row["reuse_id"]) == Some(invocation)
                || selected_receipts
                    .iter()
                    .any(|receipt| linked_reuse(row, receipt))
        })
        .collect();
    let linked_receipts: Vec<_> = rows(snapshot, "memory_read_receipts")
        .iter()
        .filter(|row| {
            receipt_call(row) == invocation
                || request_call(&row["request_id"]) == Some(invocation)
                || selected_reuses.iter().any(|reuse| linked_reuse(reuse, row))
        })
        .collect();
    let mut request_rows: Vec<_> = rows(snapshot, "memory_requests")
        .iter()
        .filter(|row| {
            request_call(&row["id"]) == Some(invocation)
                || row["prepared_invocation_id"] == invocation
                || linked_receipts.iter().any(|receipt| {
                    receipt["request_id"].is_string() && receipt["request_id"] == row["id"]
                })
        })
        .map(|row| {
            json!({
                "request_id":row["id"],"state":row["state"],"kind":row["request"]["type"],
                "reference":reference(&row["request"]["input"]["reference"]),
                "request_invocation_id":request_call(&row["id"]),
                "prepared_invocation_id":row["prepared_invocation_id"]
            })
        })
        .collect();
    let mut receipt_rows: Vec<_> = linked_receipts.iter().map(|row| json!({
        "receipt_id":row["receipt_id"],"request_id":row["request_id"],
        "request_invocation_id":request_call(&row["request_id"]),
        "prepared_invocation_id":receipt_call(row),
        "supply_invocation_id":(row["delivery_state"] == "supplied").then(|| receipt_call(row)),
        "reference":reference(&row["reference"]),"delivery_state":row["delivery_state"],
        "historical_only":row["historical_only"] == true || receipt_call(row).as_str().is_some_and(|id| superseded.contains(id)),
        "offset":row["offset"],"length":row["length"]
    })).collect();
    let mut truncated = false;
    let mut reuse_rows: Vec<_> = selected_reuses
        .iter()
        .map(|row| {
            let mut ids = rows(row, "read_receipt_ids").to_vec();
            truncate(&mut ids, &mut truncated);
            json!({
                "reuse_id":row["reuse_id"],"reuse_invocation_id":reuse_call(&row["reuse_id"]),
                "reference":reference(&row["reference"]),"read_receipt_ids":ids,
                "host_status":row["host_status"],"review_status":row["review_status"],
                "candidate_id":row["candidate_id"],"review_id":row["review_id"]
            })
        })
        .collect();
    let mut facts: Vec<_> = rows(snapshot, "facts").iter().filter_map(|fact| {
        let mut linked: Vec<_> = selected_reuses.iter().filter(|reuse| {
            reuse["reuse_id"].is_string()
                && rows(fact, "memory_reuse_ids").contains(&reuse["reuse_id"])
                && rows(fact, "memory_dependency_refs").iter()
                    .any(|source| same_reference(source, &reuse["reference"]))
        }).map(|reuse| json!({"reuse_id":reuse["reuse_id"],"reference":reference(&reuse["reference"])}))
            .collect();
        truncate(&mut linked,&mut truncated);
        (!linked.is_empty()).then(|| json!({
            "fact_id":fact["id"],"validity":fact["validity"],"admitted":true,"sources":linked
        }))
    }).collect();

    truncate(&mut request_rows, &mut truncated);
    truncate(&mut receipt_rows, &mut truncated);
    truncate(&mut reuse_rows, &mut truncated);
    truncate(&mut facts, &mut truncated);
    let catalog = usage.and_then(|usage| {
        let input = usage.get("host_memory_input")?;
        let pages: Vec<_> = rows(input, "responses")
            .iter()
            .filter(|row| row["status"] == "ok" && row["request"]["type"] == "list")
            .collect();
        if pages.is_empty() {
            return None;
        }
        let mut references: Vec<_> = pages
            .iter()
            .flat_map(|page| rows(&page["result"], "items"))
            .map(reference)
            .filter(|value| !value.is_null())
            .collect();
        truncate(&mut references, &mut truncated);
        Some(json!({
            "catalog_revision":input["catalog_revision"],"references":references,
            "visible": (usage["state"] == "succeeded").then_some(true)
        }))
    });
    json!({"catalog":catalog,"requests":request_rows,"receipts":receipt_rows,
        "reuses":reuse_rows,"facts":facts,"truncated":truncated})
}
