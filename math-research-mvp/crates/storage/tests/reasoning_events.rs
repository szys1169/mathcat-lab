use research_storage::research_v2::V2Store;
use serde_json::json;

#[tokio::test]
async fn reasoning_and_memory_events_share_cursor_without_changing_snapshot_on_append() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("state.sqlite");
    let root = temp.path().join("data");
    let store = V2Store::connect(&db, &root).await.unwrap();
    let mut original = store
        .create_project(json!({"problem":"Check the sum."}), "new-project")
        .await
        .unwrap();
    let project = original["id"].as_str().unwrap().to_owned();
    let first = store
        .append_event(&project, "reasoning.delta", json!({"item_id":"item_0"}))
        .await
        .unwrap();
    assert_eq!(first["seq"], 2);
    assert_eq!(first["research_revision"], 1);
    original["event_cursor"] = json!(2);
    assert_eq!(store.read(&project).await.unwrap(), original);

    store
        .mutate(&project, "project.updated", Some(1), |state| {
            state["title"] = json!("Updated title");
            Ok(json!({"title":"Updated title"}))
        })
        .await
        .unwrap();
    let second = store
        .append_event(&project, "reasoning.completed", json!({"item_id":"item_0"}))
        .await
        .unwrap();
    assert_eq!(second["seq"], 4);
    assert_eq!(second["research_revision"], 2);
    let events = store.events(&project, 1).await.unwrap();
    assert_eq!(events[0], first);
    assert_eq!(events[1]["type"], "project.updated");
    assert_eq!(events[1]["seq"], 3);
    assert_eq!(events[2], second);
    let snapshot = store.read(&project).await.unwrap();
    assert_eq!(snapshot["event_cursor"], 4);
    assert_eq!(snapshot["revision"], 2);
    assert_eq!(
        snapshot["memory_catalog_revision"],
        original["memory_catalog_revision"]
    );
}

#[tokio::test]
async fn events_by_type_pages_over_interleaved_unrelated_events() {
    let temp = tempfile::tempdir().unwrap();
    let store = V2Store::connect(&temp.path().join("state.sqlite"), &temp.path().join("data"))
        .await
        .unwrap();
    let project = store
        .create_project(json!({"problem":"Check the sum."}), "new-project")
        .await
        .unwrap();
    let project = project["id"].as_str().unwrap();
    for kind in [
        "reasoning.delta",
        "run.status",
        "reasoning.completed",
        "tool.started",
    ] {
        store.append_event(project, kind, json!({})).await.unwrap();
    }
    let kinds = ["reasoning.delta", "reasoning.completed"];
    let first = store.events_by_type(project, 0, &kinds, 1).await.unwrap();
    assert_eq!(first.events[0]["seq"], 2);
    assert_eq!(first.next_after, Some(2));
    assert!(!first.scanned_truncated);
    let second = store
        .events_by_type(project, first.next_after.unwrap(), &kinds, 1)
        .await
        .unwrap();
    assert_eq!(second.events[0]["seq"], 4);
    assert_eq!(second.next_after, None);
}

#[tokio::test]
async fn appending_events_projects_the_cursor_without_rewriting_the_document() {
    let temp = tempfile::tempdir().unwrap();
    let store = V2Store::connect(&temp.path().join("state.sqlite"), &temp.path().join("data"))
        .await
        .unwrap();
    let project = store
        .create_project(json!({"problem":"Check the sum."}), "new-project")
        .await
        .unwrap();
    let project = project["id"].as_str().unwrap().to_owned();
    let before = store.read(&project).await.unwrap();
    store
        .append_event(&project, "reasoning.delta", json!({"item_id":"item_0"}))
        .await
        .unwrap();
    store
        .append_event(&project, "reasoning.completed", json!({"item_id":"item_0"}))
        .await
        .unwrap();
    let after = store.read(&project).await.unwrap();
    assert_eq!(after["event_cursor"], 3);
    assert_eq!(after["revision"], before["revision"]);
    assert_eq!(after["updated_at"], before["updated_at"]);
    let mut projected = after.clone();
    projected["event_cursor"] = before["event_cursor"].clone();
    assert_eq!(projected, before, "only the projected cursor may differ");

    store
        .mutate(&project, "project.updated", Some(1), |state| {
            state["title"] = json!("Updated title");
            Ok(json!({"title":"Updated title"}))
        })
        .await
        .unwrap();
    store
        .append_event(&project, "reasoning.delta", json!({"item_id":"item_1"}))
        .await
        .unwrap();
    let committed = store.read(&project).await.unwrap();
    assert_eq!(committed["title"], "Updated title");
    assert_eq!(committed["revision"], 2);
    assert_eq!(committed["event_cursor"], 5);
}

#[tokio::test]
async fn concurrent_writers_reopen_without_gaps_after_noop_and_rejected_changes() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("state.sqlite");
    let root = temp.path().join("data");
    let store = V2Store::connect(&db, &root).await.unwrap();
    let writer = V2Store::connect(&db, &root).await.unwrap();
    let project = store
        .create_project(json!({"problem":"Concurrent check."}), "create")
        .await
        .unwrap();
    let project = project["id"].as_str().unwrap().to_owned();
    let mut change = store.subscribe_changes();
    let (event, update) = tokio::join!(
        store.append_event(&project, "reasoning.delta", json!({})),
        writer.mutate(&project, "project.updated", Some(1), |snapshot| {
            snapshot["title"] = json!("Updated while streaming");
            Ok(json!({}))
        }),
    );
    event.unwrap();
    update.unwrap();
    change.changed().await.unwrap();
    let previous = store.read(&project).await.unwrap();
    assert_eq!(previous["event_cursor"], 3);
    assert_eq!(previous["revision"], 2);
    assert_eq!(
        store
            .append_event_at_revision(&project, "reasoning.delta", json!({}), Some(1))
            .await
            .unwrap_err()
            .code,
        "REVISION_CONFLICT"
    );
    store
        .mutate(&project, "project.noop", Some(2), |_| Ok(json!({})))
        .await
        .unwrap();
    assert!(!change.has_changed().unwrap());
    drop(store);
    drop(writer);
    let reopened = V2Store::connect(&db, &root).await.unwrap();
    assert_eq!(reopened.read(&project).await.unwrap(), previous);
    let event = reopened
        .append_event(&project, "reasoning.completed", json!({}))
        .await
        .unwrap();
    assert_eq!(event["seq"], 4);
    assert_eq!(reopened.events(&project, 3).await.unwrap(), vec![event]);
}
