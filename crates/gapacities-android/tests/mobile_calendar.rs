use gapacities_android::dispatch_rpc_on_runtime;
use gapacities_core::{db::new_id, runtime::VaultRuntime};
use serde_json::{Value, json};

fn with_vault(test: impl FnOnce(&mut VaultRuntime, &str)) {
    let dir = std::env::temp_dir().join(format!("gap_android_calendar_test_{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut runtime =
        VaultRuntime::open_or_create_hardware(&dir, &[0x77; 32], "test_hardware".into(), false)
            .unwrap();
    let boot = rpc(&mut runtime, "bootWorkspace", json!({}));
    let space_id = boot["bootstrap"]["activeSpace"]["id"].as_str().unwrap();
    test(&mut runtime, space_id);
    drop(runtime);
    std::fs::remove_dir_all(dir).unwrap();
}

fn rpc(runtime: &mut VaultRuntime, method: &str, params: Value) -> Value {
    dispatch_rpc_on_runtime(runtime, method, params).unwrap()
}

fn daily_note_or_draft(runtime: &mut VaultRuntime, space_id: &str, date: &str) -> Value {
    rpc(
        runtime,
        "getDailyNoteOrDraft",
        json!({ "spaceId": space_id, "date": date }),
    )
}

fn create_input(draft: &Value, initial_blocks: Value) -> Value {
    let object = &draft["object"];
    json!({
        "spaceId": object["spaceId"],
        "typeId": object["typeId"],
        "dailyDate": object["dailyDate"],
        "title": object["title"],
        "initialBlocks": initial_blocks,
    })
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
fn opening_unedited_daily_notes_leaves_calendar_and_sync_journal_unchanged() {
    with_vault(|runtime, space_id| {
        let today = "2024-02-29";
        let activity_params = json!({ "spaceId": space_id, "today": today });
        let activity_before = rpc(runtime, "getHomeActivity", activity_params.clone());
        let sequence_before = journal_sequence(runtime);

        for date in [today, "2024-02-28", today] {
            let draft = daily_note_or_draft(runtime, space_id, date);
            assert_eq!(draft["object"]["id"], "");
            assert_eq!(draft["object"]["revision"], 0);
            assert_eq!(draft["object"]["dailyDate"], date);
            let day = rpc(
                runtime,
                "getCalendarDay",
                json!({ "spaceId": space_id, "date": date }),
            );
            assert!(day["dailyNote"].is_null());
        }

        assert_eq!(journal_sequence(runtime), sequence_before);
        assert_eq!(
            rpc(runtime, "getHomeActivity", activity_params),
            activity_before
        );
    });
}

#[test]
fn first_daily_body_edit_survives_reopen_and_stale_create_retry() {
    with_vault(|runtime, space_id| {
        let date = "2024-02-29";
        let draft = daily_note_or_draft(runtime, space_id, date);
        let stale_draft = daily_note_or_draft(runtime, space_id, date);
        assert_eq!(stale_draft["object"]["id"], "");

        let body = json!([{ "blockType": "paragraph", "content": "First entry" }]);
        let input = create_input(&draft, body);
        let result = rpc(runtime, "createDailyNoteFromDraft", input.clone());
        let detail = &result["detail"];
        assert_eq!(result["created"], true);
        assert!(!detail["object"]["id"].as_str().unwrap().is_empty());
        assert_eq!(detail["object"]["revision"], 1);
        assert_eq!(detail["blocks"][0]["content"], "First entry");

        let sequence = journal_sequence(runtime);
        let stale_body = json!([{ "blockType": "paragraph", "content": "Concurrent draft" }]);
        let stale_input = create_input(&stale_draft, stale_body);
        for retry in [input, stale_input] {
            let repeated = rpc(runtime, "createDailyNoteFromDraft", retry);
            assert_eq!(repeated["created"], false);
            assert_eq!(&repeated["detail"], detail);
        }
        assert_eq!(journal_sequence(runtime), sequence);
        assert_eq!(&daily_note_or_draft(runtime, space_id, date), detail);
    });
}

#[test]
fn first_daily_metadata_edit_persists_in_initial_revision() {
    with_vault(|runtime, space_id| {
        let date = "2024-02-29";
        let draft = daily_note_or_draft(runtime, space_id, date);
        let mut input = create_input(&draft, json!([]));
        input["title"] = json!("A leap-day note");
        input["subtitle"] = json!("Metadata only");
        input["pinned"] = json!(true);
        input["wideMode"] = json!(true);

        let result = rpc(runtime, "createDailyNoteFromDraft", input);
        let reopened = daily_note_or_draft(runtime, space_id, date);
        assert_eq!(result["created"], true);
        assert_eq!(reopened, result["detail"]);
        assert_eq!(reopened["object"]["title"], "A leap-day note");
        assert_eq!(reopened["object"]["subtitle"], "Metadata only");
        assert_eq!(reopened["object"]["pinned"], true);
        assert_eq!(reopened["object"]["wideMode"], true);
        assert_eq!(reopened["object"]["revision"], 1);
        assert_eq!(reopened["object"]["wordCount"], 0);
    });
}

#[test]
fn home_activity_is_scoped_to_space_and_explicit_calendar_date() {
    with_vault(|runtime, _| {
        let today = "2024-02-29";
        let active_space = rpc(
            runtime,
            "createSpace",
            json!({ "name": "Dashboard space", "icon": "notebook", "color": "#123456", "description": "" }),
        );
        let space_id = active_space["id"].as_str().unwrap();
        let other_space = rpc(
            runtime,
            "createSpace",
            json!({ "name": "Other space", "icon": "notebook", "color": "#123456", "description": "" }),
        );
        let other_id = other_space["id"].as_str().unwrap();
        let params = json!({ "spaceId": space_id, "today": today });
        let empty = rpc(runtime, "getHomeActivity", params.clone());
        assert_eq!(empty["today"], today);
        assert_eq!(empty["availableYears"], json!([2024]));
        for field in [
            "activityDays",
            "recentCreated",
            "recentUpdated",
            "openTasks",
            "onThisDay",
        ] {
            assert_eq!(empty[field], json!([]), "{field}");
        }
        for field in [
            "totalObjects",
            "createdThisWeek",
            "createdThisMonth",
            "currentStreak",
            "longestStreak",
            "activeDaysLastYear",
            "totalWords",
            "totalLinks",
            "openTaskCount",
            "dueTodayTaskCount",
        ] {
            assert_eq!(empty[field], 0, "{field}");
        }
        assert_eq!(empty["todayDailyHasContent"], false);
        assert_eq!(
            empty.as_object().unwrap().get("rediscover"),
            Some(&Value::Null)
        );

        let mut local_note_ids = Vec::new();
        for (sid, date, content) in [
            (space_id, "2023-12-31", "Prior year entry"),
            (space_id, today, ""),
            (space_id, "2024-03-01", "Future entry"),
            (other_id, "2024-02-28", "Other space entry"),
        ] {
            let draft = daily_note_or_draft(runtime, sid, date);
            let blocks = json!([{ "blockType": "paragraph", "content": content }]);
            let note = rpc(
                runtime,
                "createDailyNoteFromDraft",
                create_input(&draft, blocks),
            );
            if sid == space_id {
                local_note_ids.push(note["detail"]["object"]["id"].clone());
            }
        }

        let home = rpc(runtime, "getHomeActivity", params.clone());
        let days = home["activityDays"].as_array().unwrap();
        assert_eq!(home["today"], today);
        assert_eq!(home["availableYears"], json!([2024, 2023]));
        assert_eq!(days.len(), 2);
        assert!(days.contains(&json!({
            "date": "2023-12-31", "createdCount": 0, "updatedCount": 0,
            "hasDailyNote": true, "dailyHasContent": true, "totalScore": 1,
        })));
        assert!(days.contains(&json!({
            "date": today, "createdCount": 0, "updatedCount": 0,
            "hasDailyNote": true, "dailyHasContent": false, "totalScore": 0,
        })));
        assert_eq!(home["totalObjects"], 3);
        assert_eq!(home["totalWords"], 5);
        assert_eq!(home["currentStreak"], 0);
        assert_eq!(home["longestStreak"], 1);
        assert_eq!(home["activeDaysLastYear"], 1);
        assert_eq!(home["todayDailyHasContent"], false);
        for section in ["recentCreated", "recentUpdated"] {
            let items = home[section].as_array().unwrap();
            assert_eq!(items.len(), local_note_ids.len());
            assert!(
                items
                    .iter()
                    .all(|item| local_note_ids.contains(&item["id"]))
            );
        }

        let mut task_ids = Vec::new();
        for sid in [space_id, other_id] {
            let boot = rpc(runtime, "bootWorkspace", json!({ "spaceId": sid }));
            let task_type = boot["bootstrap"]["objectTypes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["slug"] == "task")
                .unwrap();
            let task = rpc(
                runtime,
                "createObject",
                json!({
                    "spaceId": sid, "typeId": task_type["id"], "title": "Due on leap day",
                    "properties": { "dueDate": today, "priority": "high" },
                }),
            );
            task_ids.push(task["object"]["id"].clone());
        }
        let sequence = journal_sequence(runtime);
        let home = rpc(runtime, "getHomeActivity", params);
        assert_eq!(home["openTaskCount"], 1);
        assert_eq!(home["dueTodayTaskCount"], 1);
        let tasks = home["openTasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["objectId"], task_ids[0]);
        assert_eq!(tasks[0]["dueDate"], today);
        assert_eq!(journal_sequence(runtime), sequence);
    });
}
