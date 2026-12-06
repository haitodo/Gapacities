use gapacities_android::dispatch_rpc_on_runtime;
use gapacities_core::{db::new_id, runtime::VaultRuntime};
use serde_json::{Value, json};

fn with_vault(test: impl FnOnce(&mut VaultRuntime, &str)) {
    let dir = std::env::temp_dir().join(format!("gap_android_object_lists_test_{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut runtime =
        VaultRuntime::open_or_create_hardware(&dir, &[0x38; 32], "test_hardware".into(), false)
            .unwrap();
    let boot = rpc(&mut runtime, "bootWorkspace", json!({}));
    test(
        &mut runtime,
        boot["bootstrap"]["activeSpace"]["id"].as_str().unwrap(),
    );
    drop(runtime);
    std::fs::remove_dir_all(dir).unwrap();
}

fn rpc(runtime: &mut VaultRuntime, method: &str, params: Value) -> Value {
    dispatch_rpc_on_runtime(runtime, method, params).unwrap()
}

fn workspace_type(runtime: &mut VaultRuntime, space_id: &str, slug: &str) -> String {
    let boot = rpc(runtime, "bootWorkspace", json!({ "spaceId": space_id }));
    boot["bootstrap"]["objectTypes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["slug"] == slug)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn create_space(runtime: &mut VaultRuntime, name: &str) -> String {
    rpc(
        runtime,
        "createSpace",
        json!({ "name": name, "icon": "notebook", "color": "#123456", "description": "" }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn list_objects(runtime: &mut VaultRuntime, space_id: &str, include_deleted: bool) -> Value {
    rpc(
        runtime,
        "listObjects",
        json!({ "spaceId": space_id, "includeDeleted": include_deleted }),
    )
}

fn object_ids<'a>(rows: &'a Value, field: &str) -> Vec<&'a str> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row[field].as_str().unwrap())
        .collect()
}

fn journal_sequence(runtime: &mut VaultRuntime) -> i64 {
    runtime
        .db()
        .unwrap()
        .conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM sync_change_log",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn type_pages_are_stable_across_identical_timestamps_and_exclude_other_types_and_spaces() {
    with_vault(|runtime, _| {
        let space = create_space(runtime, "Pagination workspace");
        let space_id = space.as_str();
        let task_type = workspace_type(runtime, space_id, "task");
        let note_type = workspace_type(runtime, space_id, "page");
        let other_space = create_space(runtime, "Other workspace");
        let other_task_type = workspace_type(runtime, &other_space, "task");
        let timestamp = "2024-07-02T12:34:56.000Z";
        let ids: Vec<String> = (0..201)
            .map(|n| format!("type-page-fixture-{n:03}"))
            .collect();

        let mut create = |sid: &str, tid: &str, id: &str| {
            let input =
                serde_json::from_value(json!({ "spaceId": sid, "typeId": tid, "title": id }))
                    .unwrap();
            runtime
                .db_mut()
                .unwrap()
                .create_object_id_with_timestamps(
                    Some(id.to_owned()),
                    input,
                    true,
                    false,
                    false,
                    None,
                    Some(timestamp),
                    Some(timestamp),
                )
                .unwrap();
        };
        // Insert in reverse ID order so SQLite's row order cannot satisfy the expected tie-break.
        for id in ids.iter().rev() {
            create(space_id, &task_type, id);
        }
        create(space_id, &note_type, "another-type-fixture");
        create(&other_space, &other_task_type, "another-space-fixture");
        create(space_id, &task_type, "trashed-fixture");
        rpc(
            runtime,
            "softDeleteObject",
            json!({ "objectId": "trashed-fixture" }),
        );

        for (offset, end) in [(0, 101), (100, 201), (200, 201), (201, 201), (100, 201)] {
            let rows = rpc(
                runtime,
                "listObjects",
                json!({
                    "spaceId": space_id, "typeId": task_type, "sortBy": "updated_at", "sortDir": "desc",
                    "limit": 101, "offset": offset,
                }),
            );
            assert_eq!(object_ids(&rows, "id"), ids[offset..end]);
        }
        assert_eq!(
            rpc(
                runtime,
                "listObjects",
                json!({
                    "spaceId": other_space, "typeId": task_type, "limit": 101, "offset": 0,
                })
            ),
            json!([])
        );
    });
}

#[test]
fn collection_pages_and_pins_use_the_active_space_and_exclude_deleted_objects() {
    with_vault(|runtime, _| {
        let space = create_space(runtime, "Collection workspace");
        let other_space = create_space(runtime, "Other workspace");
        let page_type = workspace_type(runtime, &space, "page");
        let task_type = workspace_type(runtime, &space, "task");
        let other_page_type = workspace_type(runtime, &other_space, "page");
        let collection = rpc(
            runtime,
            "createCollection",
            json!({
                "spaceId": space, "name": "Reading", "description": "", "icon": "notebook",
                "color": "#123456",
            }),
        );
        let collection_id = collection["id"].as_str().unwrap();
        let ids: Vec<String> = (0..101)
            .map(|index| format!("collection-page-fixture-{index:03}"))
            .collect();
        let timestamp = "2024-07-02T12:34:56.000Z";
        let mut create = |sid: &str, tid: &str, id: &str, collection: Option<&str>| {
            let input = serde_json::from_value(json!({
                "spaceId": sid, "typeId": tid, "title": id,
                "collectionIds": collection.into_iter().collect::<Vec<_>>(),
            }))
            .unwrap();
            runtime
                .db_mut()
                .unwrap()
                .create_object_id_with_timestamps(
                    Some(id.to_owned()),
                    input,
                    true,
                    false,
                    false,
                    None,
                    Some(timestamp),
                    Some(timestamp),
                )
                .unwrap();
        };
        for (index, id) in ids.iter().enumerate().rev() {
            let type_id = if index % 2 == 0 {
                &page_type
            } else {
                &task_type
            };
            create(&space, type_id, id, Some(collection_id));
        }
        create(&space, &page_type, "pinned-non-member", None);
        create(&space, &page_type, "deleted-member", Some(collection_id));
        create(&other_space, &other_page_type, "other-workspace-pin", None);
        for id in [
            ids[0].as_str(),
            "pinned-non-member",
            "deleted-member",
            "other-workspace-pin",
        ] {
            rpc(
                runtime,
                "updateObjectMeta",
                json!({ "id": id, "pinned": true }),
            );
        }
        rpc(
            runtime,
            "softDeleteObject",
            json!({ "objectId": "deleted-member" }),
        );

        let boot = rpc(runtime, "bootWorkspace", json!({ "spaceId": space }));
        let collections = boot["bootstrap"]["collections"].as_array().unwrap();
        assert_eq!(collections.len(), 1);
        assert_eq!(collections[0]["id"], collection_id);
        assert_eq!(collections[0]["objectCount"], 101);
        let sequence = journal_sequence(runtime);

        for (offset, end) in [(0, 101), (100, 101), (101, 101)] {
            let rows = rpc(
                runtime,
                "listObjects",
                json!({
                    "spaceId": space, "collectionId": collection_id,
                    "sortBy": "updated_at", "sortDir": "desc", "limit": 101, "offset": offset,
                }),
            );
            assert_eq!(object_ids(&rows, "id"), ids[offset..end]);
        }
        let foreign_collection = rpc(
            runtime,
            "listObjects",
            json!({
                "spaceId": other_space, "collectionId": collection_id, "limit": 101,
            }),
        );
        assert_eq!(foreign_collection, json!([]));

        let pins = rpc(
            runtime,
            "listObjects",
            json!({
                "spaceId": space, "pinnedOnly": true, "sortBy": "title", "sortDir": "asc", "limit": 101,
            }),
        );
        assert_eq!(
            object_ids(&pins, "id"),
            [ids[0].as_str(), "pinned-non-member"]
        );
        assert_eq!(journal_sequence(runtime), sequence);
    });
}

#[test]
fn scoped_trash_restore_reindexes_the_body_and_retries_without_a_second_change() {
    with_vault(|runtime, space_id| {
        let other_space = create_space(runtime, "Other workspace");
        let note_type = workspace_type(runtime, space_id, "page");
        let search = json!({ "spaceId": space_id, "query": "restorablecoral" });
        let detail = rpc(
            runtime,
            "createObject",
            json!({
                "spaceId": space_id, "typeId": note_type, "title": "Field observations",
                "initialBlocks": [{ "blockType": "paragraph", "content": "A restorablecoral sample" }],
            }),
        );
        let object_id = detail["object"]["id"].as_str().unwrap();
        assert_eq!(
            object_ids(&rpc(runtime, "searchObjects", search.clone()), "objectId"),
            [object_id]
        );
        rpc(
            runtime,
            "softDeleteObject",
            json!({ "objectId": object_id }),
        );
        let trash = list_objects(runtime, space_id, true);
        let sequence = journal_sequence(runtime);
        let error = dispatch_rpc_on_runtime(
            runtime,
            "restoreObject",
            json!({
                "spaceId": other_space, "objectId": object_id,
            }),
        )
        .unwrap_err();

        assert_eq!(error.code(), "NOT_FOUND");
        assert_eq!(journal_sequence(runtime), sequence);
        assert_eq!(object_ids(&trash, "id"), [object_id]);
        assert_eq!(list_objects(runtime, space_id, true), trash);
        assert!(!object_ids(&list_objects(runtime, space_id, false), "id").contains(&object_id));
        assert_eq!(rpc(runtime, "searchObjects", search.clone()), json!([]));

        let restore = json!({ "spaceId": space_id, "objectId": object_id });
        assert_eq!(
            rpc(runtime, "restoreObject", restore.clone())["restored"],
            true
        );
        let sequence = journal_sequence(runtime);
        assert_eq!(rpc(runtime, "restoreObject", restore)["restored"], false);
        assert_eq!(journal_sequence(runtime), sequence);
        assert_eq!(list_objects(runtime, space_id, true), json!([]));
        assert!(object_ids(&list_objects(runtime, space_id, false), "id").contains(&object_id));
        assert_eq!(
            object_ids(&rpc(runtime, "searchObjects", search), "objectId"),
            [object_id]
        );
    });
}

#[test]
fn confidential_trash_stays_deleted_until_step_up_unlock() {
    with_vault(|runtime, space_id| {
        let note_type = workspace_type(runtime, space_id, "page");
        let title = "Secret test title";
        let detail = rpc(
            runtime,
            "createObject",
            json!({ "spaceId": space_id, "typeId": note_type, "title": title }),
        );
        let object_id = detail["object"]["id"].as_str().unwrap();
        rpc(runtime, "unlockConfidentialSession", json!({}));
        rpc(
            runtime,
            "setObjectConfidential",
            json!({ "objectId": object_id, "isConfidential": true }),
        );
        rpc(
            runtime,
            "softDeleteObject",
            json!({ "objectId": object_id }),
        );
        rpc(runtime, "lockConfidentialSession", json!({}));

        let trash = list_objects(runtime, space_id, true);
        assert_eq!(object_ids(&trash, "id"), [object_id]);
        assert_eq!(trash[0]["isConfidential"], true);
        assert_ne!(trash[0]["title"], title);
        let sequence = journal_sequence(runtime);
        let params = json!({ "spaceId": space_id, "objectId": object_id });
        let error = dispatch_rpc_on_runtime(runtime, "restoreObject", params.clone()).unwrap_err();
        assert_eq!(error.code(), "VAULT_LOCKED");
        assert_eq!(journal_sequence(runtime), sequence);
        assert_eq!(list_objects(runtime, space_id, true), trash);

        rpc(runtime, "unlockConfidentialSession", json!({}));
        assert_eq!(rpc(runtime, "restoreObject", params)["restored"], true);
        let reopened = rpc(runtime, "getObjectDetail", json!({ "objectId": object_id }));
        assert_eq!(reopened["object"]["title"], title);
        assert_eq!(reopened["object"]["isConfidential"], true);
        assert_eq!(list_objects(runtime, space_id, true), json!([]));
    });
}

#[test]
fn restoring_a_duplicate_daily_note_rolls_back_without_changing_either_note() {
    with_vault(|runtime, space_id| {
        let day = json!({ "spaceId": space_id, "date": "2024-02-29" });
        let first = rpc(runtime, "getOrCreateDailyNote", day.clone());
        let deleted_id = first["object"]["id"].as_str().unwrap();
        rpc(
            runtime,
            "softDeleteObject",
            json!({ "objectId": deleted_id }),
        );
        let active = rpc(runtime, "getOrCreateDailyNote", day.clone());
        assert_ne!(active["object"]["id"], deleted_id);
        let trash = list_objects(runtime, space_id, true);
        let sequence = journal_sequence(runtime);
        let result = dispatch_rpc_on_runtime(
            runtime,
            "restoreObject",
            json!({
                "spaceId": space_id, "objectId": deleted_id,
            }),
        );

        assert!(result.is_err());
        assert_eq!(list_objects(runtime, space_id, true), trash);
        assert_eq!(journal_sequence(runtime), sequence);
        assert_eq!(rpc(runtime, "getCalendarDay", day)["dailyNote"], active);
    });
}
