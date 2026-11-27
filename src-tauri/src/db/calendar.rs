use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{Datelike, NaiveDate};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;

use super::helpers::{
    compute_streaks, decrypt_field_if_encrypted, decrypt_field_or_placeholder,
    encrypt_field_if_conf, finalize_object_summary, format_daily_title, iso_to_local_ymd,
    local_today_ymd, map_raw_object_summary, now_iso, pick_rediscover_index, strip_inline_markdown,
    sub_one_month_clamped,
};
use super::Database;

impl Database {
    // ---------- Calendar & Daily Notes ----------

    pub fn get_or_create_daily_note(
        &mut self,
        space_id: &str,
        date: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let valid_date = security::validate_date_yyyy_mm_dd(date)?;
        let existing_id: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM objects WHERE space_id = ?1 AND daily_date = ?2 AND deleted_at IS NULL",
                params![space_id, valid_date],
                |r| r.get(0),
            )
            .optional()?;

        if let Some(id) = existing_id {
            return self.get_object_detail(&id, dek);
        }

        let (daily_type_id, ui_json): (String, String) = self.conn.query_row(
            "SELECT id, ui_config_json FROM object_types WHERE space_id = ?1 AND slug = 'daily_note' LIMIT 1",
            params![space_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

        let auto_apply = serde_json::from_str::<Value>(&ui_json)
            .ok()
            .and_then(|v| v.get("autoApplyDailyTemplate").and_then(|b| b.as_bool()))
            .unwrap_or(false);

        if auto_apply
            && let Some(tpl_id) = self.resolve_effective_default_template_id(
                space_id,
                &daily_type_id,
                Some(&valid_date),
            )?
        {
            return self.create_object_from_template(
                &tpl_id,
                Some(format_daily_title(&valid_date)),
                Some(valid_date),
                dek,
            );
        }

        self.create_object(
            CreateObjectInput {
                space_id: space_id.to_string(),
                type_id: daily_type_id,
                title: format_daily_title(&valid_date),
                subtitle: Some(String::new()),
                icon: Some("calendar".into()),
                cover_color: Some("#D97706".into()),
                cover_media_id: None,
                daily_date: Some(valid_date),
                properties: Some(json!({})),
                tag_ids: Some(vec![]),
                collection_ids: Some(vec![]),
                initial_blocks: Some(vec![BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "paragraph".into(),
                    content: String::new(),
                    props: json!({}),
                }]),
            },
            dek,
        )
    }

    pub fn get_calendar_range(
        &self,
        space_id: &str,
        start_date: &str,
        end_date: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<CalendarDaySummary>> {
        let s = security::validate_date_yyyy_mm_dd(start_date)?;
        let e = security::validate_date_yyyy_mm_dd(end_date)?;

        let mut map: HashMap<String, CalendarDaySummary> = HashMap::new();
        fn ensure_day(
            m: &mut HashMap<String, CalendarDaySummary>,
            date: String,
        ) -> &mut CalendarDaySummary {
            m.entry(date.clone()).or_insert(CalendarDaySummary {
                date,
                daily_note_id: None,
                has_daily_content: false,
                created_count: 0,
                reference_count: 0,
                open_task_count: 0,
            })
        }

        // 1. Daily notes in range
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT daily_date, id, word_count FROM objects
                 WHERE space_id = ?1 AND deleted_at IS NULL
                   AND daily_date >= ?2 AND daily_date <= ?3",
            )?;
            let rows = stmt.query_map(params![space_id, s, e], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
            })?;
            for r in rows {
                let (date, id, wc) = r?;
                let entry = ensure_day(&mut map, date);
                entry.daily_note_id = Some(id);
                entry.has_daily_content = wc > 0;
            }
        }

        // 2. Objects created per local calendar day (`created_day` avoids UTC midnight off-by-one!)
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT created_day, COUNT(*) FROM objects
                 WHERE space_id = ?1 AND deleted_at IS NULL AND daily_date IS NULL
                   AND created_day >= ?2 AND created_day <= ?3
                 GROUP BY created_day",
            )?;
            let rows = stmt.query_map(params![space_id, s, e], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            for r in rows {
                let (date, cnt) = r?;
                let entry = ensure_day(&mut map, date);
                entry.created_count = cnt;
            }
        }

        // 3. Date references per day (distinct non-daily objects referencing a date via links to Daily Note OR date properties)
        {
            let mut ref_pairs: HashMap<String, HashSet<String>> = HashMap::new();

            // 3a. Links targeting a Daily Note in range
            let mut lstmt = self.conn.prepare_cached(
                "SELECT dn.daily_date, l.source_object_id
                 FROM object_links l
                 JOIN objects dn ON dn.id = l.target_object_id
                 JOIN objects src ON src.id = l.source_object_id
                 WHERE l.space_id = ?1 AND dn.deleted_at IS NULL AND src.deleted_at IS NULL
                   AND src.daily_date IS NULL
                   AND dn.daily_date >= ?2 AND dn.daily_date <= ?3",
            )?;
            let lrows = lstmt.query_map(params![space_id, s, e], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for r in lrows {
                let (date, oid) = r?;
                ref_pairs.entry(date).or_default().insert(oid);
            }

            // 3b. Plaintext JSON date properties in range via json_each (skip empty or dash-less JSON)
            let mut pstmt = self.conn.prepare_cached(
                "SELECT je.value, o.id
                 FROM objects o, json_each(o.properties_json) je
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND o.daily_date IS NULL
                   AND o.is_confidential = 0
                   AND o.properties_json != '{}'
                   AND instr(o.properties_json, '-') > 0
                   AND json_valid(o.properties_json)
                   AND typeof(je.value) = 'text'
                   AND length(je.value) = 10
                   AND je.value >= ?2 AND je.value <= ?3",
            )?;
            let prows = pstmt.query_map(params![space_id, s, e], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for r in prows {
                let (date, oid) = r?;
                if chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").is_ok() {
                    ref_pairs.entry(date).or_default().insert(oid);
                }
            }

            // 3c. Decrypted confidential object properties (when unlocked; uses idx_objects_confidential)
            if dek.is_some() {
                let mut cstmt = self.conn.prepare_cached(
                    "SELECT id, properties_json FROM objects
                     WHERE space_id = ?1 AND deleted_at IS NULL AND daily_date IS NULL AND is_confidential = 1",
                )?;
                let crows = cstmt.query_map(params![space_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                for r in crows {
                    let (oid, raw_props) = r?;
                    if let Ok(plain) = decrypt_field_if_encrypted(dek, &oid, "properties", &raw_props)
                        && let Ok(Value::Object(obj_map)) = serde_json::from_str::<Value>(&plain)
                    {
                        for v in obj_map.values() {
                            if let Some(ds) = v.as_str()
                                && ds.len() == 10
                                && ds >= s.as_str()
                                && ds <= e.as_str()
                                && chrono::NaiveDate::parse_from_str(ds, "%Y-%m-%d").is_ok()
                            {
                                ref_pairs.entry(ds.to_string()).or_default().insert(oid.clone());
                            }
                        }
                    }
                }
            }

            for (date, oids) in ref_pairs {
                let entry = ensure_day(&mut map, date);
                entry.reference_count = oids.len() as i64;
            }
        }

        // 4. Open tasks due on dates in range (SQL-prefiltered for non-confidential rows to skip completed & out-of-range todos)
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT b.object_id, b.props_json, o.daily_date, o.is_confidential
                 FROM blocks b
                 JOIN objects o ON o.id = b.object_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND b.block_type = 'todo'
                   AND (
                     o.is_confidential = 1
                     OR (
                       COALESCE(json_extract(b.props_json, '$.checked'), 0) = 0
                       AND COALESCE(NULLIF(json_extract(b.props_json, '$.dueDate'), ''), o.daily_date) >= ?2
                       AND COALESCE(NULLIF(json_extract(b.props_json, '$.dueDate'), ''), o.daily_date) <= ?3
                     )
                   )",
            )?;
            let rows = stmt.query_map(params![space_id, s, e], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)? != 0,
                ))
            })?;
            for r in rows {
                let (oid, raw_props, ddate, is_conf) = r?;
                let props_str = if is_conf && raw_props.starts_with(security::ENCRYPTED_PREFIX) {
                    match decrypt_field_if_encrypted(dek, &oid, "block_props", &raw_props) {
                        Ok(p) => p,
                        Err(_) => continue,
                    }
                } else {
                    raw_props
                };
                let props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
                let checked = props.get("checked").and_then(|v| v.as_bool()).unwrap_or(false);
                if checked {
                    continue;
                }
                let due = props
                    .get("dueDate")
                    .and_then(|v| v.as_str())
                    .filter(|d| !d.is_empty())
                    .map(|d| d.to_string())
                    .or(ddate);
                if let Some(d) = due
                    && d >= s
                    && d <= e
                {
                    ensure_day(&mut map, d).open_task_count += 1;
                }
            }

            // Standalone Task objects (SQL-prefiltered for non-confidential rows)
            let mut tstmt = self.conn.prepare_cached(
                "SELECT o.id, o.properties_json, o.is_confidential
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND ot.slug = 'task'
                   AND (
                     o.is_confidential = 1
                     OR (
                       COALESCE(json_extract(o.properties_json, '$.completed'), 0) = 0
                       AND json_extract(o.properties_json, '$.dueDate') >= ?2
                       AND json_extract(o.properties_json, '$.dueDate') <= ?3
                     )
                   )",
            )?;
            let trows = tstmt.query_map(params![space_id, s, e], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            })?;
            for r in trows {
                let (oid, raw_props, is_conf) = r?;
                let props_str = if is_conf && raw_props.starts_with(security::ENCRYPTED_PREFIX) {
                    match decrypt_field_if_encrypted(dek, &oid, "properties", &raw_props) {
                        Ok(p) => p,
                        Err(_) => continue,
                    }
                } else {
                    raw_props
                };
                let props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
                let completed = props.get("completed").and_then(|v| v.as_bool()).unwrap_or(false);
                if completed {
                    continue;
                }
                if let Some(d) = props.get("dueDate").and_then(|v| v.as_str())
                    && d >= s.as_str()
                    && d <= e.as_str()
                {
                    ensure_day(&mut map, d.to_string()).open_task_count += 1;
                }
            }
        }

        let mut list: Vec<CalendarDaySummary> = map.into_values().collect();
        list.sort_by(|a, b| a.date.cmp(&b.date));
        Ok(list)
    }

    pub fn get_calendar_day(
        &self,
        space_id: &str,
        date: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<CalendarDayDetail> {
        let valid_date = security::validate_date_yyyy_mm_dd(date)?;
        let daily_id: Option<String> = self
            .conn
            .prepare_cached(
                "SELECT id FROM objects WHERE space_id = ?1 AND daily_date = ?2 AND deleted_at IS NULL",
            )?
            .query_row(params![space_id, valid_date], |r| r.get(0))
            .optional()?;

        let daily_note = match daily_id {
            Some(ref id) => Some(self.get_object_detail(id, dek)?),
            None => None,
        };

        // Created today in local calendar date (`created_day`, excluding daily notes)
        let mut created_today: Vec<ObjectSummary> = Vec::new();
        {
            let mut created_stmt = self.conn.prepare_cached(
                "SELECT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                        o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                        o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                        o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                        0 AS bl_cnt,
                        o.revision, o.created_day, o.created_at, o.updated_at
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND o.daily_date IS NULL
                   AND o.created_day = ?2
                 ORDER BY o.created_at DESC",
            )?;
            for r in created_stmt.query_map(params![space_id, valid_date], map_raw_object_summary)? {
                created_today.push(finalize_object_summary(r?, dek)?);
            }
        }
        self.hydrate_object_summaries(&mut created_today)?;

        // Preload source IDs linking to this day's Daily Note once (eliminates N+1 confidential check!)
        let linked_to_daily: HashSet<String> = if let Some(ref did) = daily_id {
            let mut lstmt = self.conn.prepare_cached(
                "SELECT DISTINCT source_object_id FROM object_links WHERE target_object_id = ?1",
            )?;
            let rows = lstmt.query_map(params![did], |r| r.get::<_, String>(0))?;
            let mut set = HashSet::new();
            for r in rows {
                set.insert(r?);
            }
            set
        } else {
            HashSet::new()
        };

        // Objects referencing this date (via properties like dueDate / meetingDate, or links to daily note)
        let mut date_references: Vec<ObjectSummary> = Vec::new();
        {
            let mut ref_stmt = self.conn.prepare_cached(
                "SELECT DISTINCT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                        o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                        o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                        o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                        0 AS bl_cnt,
                        o.revision, o.created_day, o.created_at, o.updated_at
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND o.daily_date IS NULL
                   AND (
                     o.is_confidential = 1
                     OR (instr(o.properties_json, ?2) > 0 AND json_valid(o.properties_json) AND EXISTS (
                       SELECT 1 FROM json_each(o.properties_json) je
                       WHERE typeof(je.value) = 'text' AND je.value = ?2
                     ))
                     OR EXISTS (
                       SELECT 1 FROM object_links l
                       JOIN objects dn ON dn.id = l.target_object_id
                       WHERE l.source_object_id = o.id AND dn.daily_date = ?2 AND dn.deleted_at IS NULL
                     )
                   )
                 ORDER BY o.updated_at DESC",
            )?;
            for r in ref_stmt.query_map(params![space_id, valid_date], map_raw_object_summary)? {
                let obj = finalize_object_summary(r?, dek)?;
                if obj.is_confidential {
                    let prop_match = obj
                        .properties
                        .as_object()
                        .map(|m| m.values().any(|v| v.as_str() == Some(valid_date.as_str())))
                        .unwrap_or(false);
                    if !prop_match && !linked_to_daily.contains(&obj.id) {
                        continue;
                    }
                }
                date_references.push(obj);
            }
        }
        self.hydrate_object_summaries(&mut date_references)?;

        Ok(CalendarDayDetail {
            date: valid_date,
            daily_note,
            created_today,
            date_references,
        })
    }

    // ---------- Space Dashboard / Home Analytics ----------

    pub fn get_space_dashboard(
        &self,
        space_id: &str,
        today_override: Option<&str>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<SpaceDashboard> {
        let today_str = match today_override {
            Some(d) => security::validate_date_yyyy_mm_dd(d)?,
            None => local_today_ymd(),
        };
        let today_date = NaiveDate::parse_from_str(&today_str, "%Y-%m-%d")
            .map_err(|_| AppError::Validation("Invalid date format".into()))?;
        let today_ce = today_date.num_days_from_ce();

        let year_start_str = NaiveDate::from_num_days_from_ce_opt(today_ce - 364)
            .unwrap_or(today_date)
            .format("%Y-%m-%d")
            .to_string();
        let this_week_start = NaiveDate::from_num_days_from_ce_opt(today_ce - 6)
            .unwrap_or(today_date)
            .format("%Y-%m-%d")
            .to_string();
        let last_week_start = NaiveDate::from_num_days_from_ce_opt(today_ce - 13)
            .unwrap_or(today_date)
            .format("%Y-%m-%d")
            .to_string();
        let last_week_end = NaiveDate::from_num_days_from_ce_opt(today_ce - 7)
            .unwrap_or(today_date)
            .format("%Y-%m-%d")
            .to_string();
        let this_month_start = format!("{:04}-{:02}-01", today_date.year(), today_date.month());

        let total_links: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*)
                 FROM object_links l
                 JOIN objects s ON s.id = l.source_object_id
                 JOIN objects t ON t.id = l.target_object_id
                 WHERE l.space_id = ?1 AND s.deleted_at IS NULL AND t.deleted_at IS NULL",
            )?
            .query_row(params![space_id], |r| r.get(0))?;

        // 1-3 + 6 combined: Single lightweight scan over `objects` + single `object_revisions` scan
        // (replaces 9 separate `objects` table scans!).
        let mut day_map: HashMap<String, DashboardActivityDay> = HashMap::new();
        fn ensure_activity(
            m: &mut HashMap<String, DashboardActivityDay>,
            date: String,
        ) -> &mut DashboardActivityDay {
            m.entry(date.clone())
                .or_insert_with(|| DashboardActivityDay {
                    date,
                    created_count: 0,
                    updated_count: 0,
                    has_daily_note: false,
                    daily_has_content: false,
                    total_score: 0,
                })
        }

        // Revision sessions first so we can deduplicate against `objects.updated_at` in the single objects pass
        let mut rev_obj_days: HashSet<(String, String)> = HashSet::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT r.object_id, r.created_at
                 FROM object_revisions r
                 JOIN objects o ON o.id = r.object_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL",
            )?;
            for r in stmt.query_map(params![space_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (oid, ts) = r?;
                if let Some(local_day) = iso_to_local_ymd(&ts)
                    && local_day <= today_str
                {
                    ensure_activity(&mut day_map, local_day.clone()).updated_count += 1;
                    rev_obj_days.insert((oid, local_day));
                }
            }
        }

        let cutoff_date = NaiveDate::from_num_days_from_ce_opt(today_ce - 30).unwrap_or(today_date);
        let cutoff_iso = format!("{}T00:00:00Z", cutoff_date.format("%Y-%m-%d"));

        let mut total_objects: i64 = 0;
        let mut total_words: i64 = 0;
        let mut created_this_week: i64 = 0;
        let mut created_last_week: i64 = 0;
        let mut created_this_month: i64 = 0;
        let mut type_week_map: HashMap<String, i64> = HashMap::new();
        let mut type_activity_map: HashMap<String, (Option<String>, Option<String>)> =
            HashMap::new();
        let mut today_daily_note_id: Option<String> = None;
        let mut today_daily_has_content = false;
        let mut rediscover_candidates: Vec<String> = Vec::new();

        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, type_id, created_day, created_at, updated_at, revision, daily_date, word_count
                 FROM objects
                 WHERE space_id = ?1 AND deleted_at IS NULL
                 ORDER BY id ASC",
            )?;
            for r in stmt.query_map(params![space_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })? {
                let (oid, type_id, created_day, created_at, updated_at, revision, daily_date, wc) = r?;
                total_objects += 1;
                total_words += wc;

                {
                    let (max_created, max_updated) = type_activity_map
                        .entry(type_id.clone())
                        .or_insert((None, None));
                    if max_created.as_deref().is_none_or(|cur| created_at.as_str() > cur) {
                        *max_created = Some(created_at);
                    }
                    if max_updated.as_deref().is_none_or(|cur| updated_at.as_str() > cur) {
                        *max_updated = Some(updated_at.clone());
                    }
                }

                if created_day >= this_week_start && created_day <= today_str {
                    created_this_week += 1;
                    *type_week_map.entry(type_id).or_insert(0) += 1;
                } else if created_day >= last_week_start && created_day <= last_week_end {
                    created_last_week += 1;
                }
                if created_day >= this_month_start && created_day <= today_str {
                    created_this_month += 1;
                }

                if let Some(ref ddate) = daily_date {
                    let has_content = wc > 0;
                    if ddate == &today_str {
                        today_daily_note_id = Some(oid.clone());
                        today_daily_has_content = has_content;
                    }
                    if ddate <= &today_str {
                        let entry = ensure_activity(&mut day_map, ddate.clone());
                        entry.has_daily_note = true;
                        entry.daily_has_content = entry.daily_has_content || has_content;
                    }
                } else {
                    if created_day <= today_str {
                        ensure_activity(&mut day_map, created_day.clone()).created_count += 1;
                    }
                    if wc >= 15 && updated_at < cutoff_iso {
                        rediscover_candidates.push(oid.clone());
                    }
                }

                if let Some(upd_day) = iso_to_local_ymd(&updated_at)
                    && upd_day <= today_str
                {
                    let edited = revision > 1
                        || upd_day != created_day
                        || (daily_date.is_some() && wc > 0);
                    if edited && !rev_obj_days.contains(&(oid, upd_day.clone())) {
                        ensure_activity(&mut day_map, upd_day).updated_count += 1;
                    }
                }
            }
        }

        let type_weekly_counts: Vec<TypeWeeklyCount> = type_week_map
            .into_iter()
            .map(|(type_id, created_this_week)| TypeWeeklyCount {
                type_id,
                created_this_week,
            })
            .collect();

        let type_last_activities: Vec<TypeLastActivity> = type_activity_map
            .into_iter()
            .map(|(type_id, (last_created_at, last_updated_at))| TypeLastActivity {
                type_id,
                last_created_at,
                last_updated_at,
            })
            .collect();

        // Compute total_score per day + active date set for streaks & last-year summary
        let mut active_dates: HashSet<String> = HashSet::new();
        for entry in day_map.values_mut() {
            let daily_pt = if entry.daily_has_content { 1 } else { 0 };
            entry.total_score = entry.created_count + entry.updated_count + daily_pt;
            if entry.total_score > 0 && entry.date <= today_str {
                active_dates.insert(entry.date.clone());
            }
        }

        let (current_streak, longest_streak, active_today) =
            compute_streaks(&active_dates, today_date);

        let active_days_last_year = active_dates
            .iter()
            .filter(|d| d.as_str() >= year_start_str.as_str() && d.as_str() <= today_str.as_str())
            .count() as i64;

        let current_year = today_date.year();
        let mut years_set: BTreeSet<i32> = BTreeSet::new();
        years_set.insert(current_year);

        let mut activity_days: Vec<DashboardActivityDay> = day_map
            .into_values()
            .filter(|d| d.date <= today_str && (d.total_score > 0 || d.has_daily_note))
            .inspect(|d| {
                if let Some(y_str) = d.date.get(0..4)
                    && let Ok(y) = y_str.parse::<i32>()
                    && y <= current_year
                {
                    years_set.insert(y);
                }
            })
            .collect();
        activity_days.sort_by(|a, b| a.date.cmp(&b.date));
        let available_years: Vec<i32> = years_set.into_iter().rev().collect();

        // 4. Recent Created, Recent Updated, and Pinned Objects
        let recent_created = self.list_objects(
            ListObjectsFilter {
                space_id: space_id.to_string(),
                type_id: None,
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: None,
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: Some("created_at".into()),
                sort_dir: Some("desc".into()),
                limit: Some(12),
                offset: None,
            },
            dek,
        )?;

        let recent_updated = self.list_objects(
            ListObjectsFilter {
                space_id: space_id.to_string(),
                type_id: None,
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: None,
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: Some("updated_at".into()),
                sort_dir: Some("desc".into()),
                limit: Some(12),
                offset: None,
            },
            dek,
        )?;

        let pinned_objects = self.list_objects(
            ListObjectsFilter {
                space_id: space_id.to_string(),
                type_id: None,
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: Some(true),
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: Some("updated_at".into()),
                sort_dir: Some("desc".into()),
                limit: Some(12),
                offset: None,
            },
            dek,
        )?;

        // 5. On This Day (prior years same MM-DD; fallback to 1 month ago)
        let mut on_this_day: Vec<OnThisDayItem> = Vec::new();
        {
            let mm_dd = &today_str[4..]; // "-MM-DD"
            let like_pattern = format!("____{mm_dd}");
            let mut yearly_raw: Vec<ObjectSummary> = Vec::new();
            {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                            o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                            o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                            o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                            0 AS bl_cnt,
                            o.revision, o.created_day, o.created_at, o.updated_at
                     FROM objects o
                     JOIN object_types ot ON ot.id = o.type_id
                     WHERE o.space_id = ?1 AND o.deleted_at IS NULL
                       AND (
                         (o.daily_date IS NOT NULL AND o.daily_date LIKE ?2 AND o.daily_date < ?3 AND o.word_count > 0)
                         OR (o.daily_date IS NULL AND o.created_day LIKE ?2 AND o.created_day < ?3)
                       )
                     ORDER BY COALESCE(o.daily_date, o.created_day) DESC, o.word_count DESC
                     LIMIT 12",
                )?;
                for r in stmt.query_map(
                    params![space_id, like_pattern, today_str],
                    map_raw_object_summary,
                )? {
                    yearly_raw.push(finalize_object_summary(r?, dek)?);
                }
            }
            self.hydrate_object_summaries(&mut yearly_raw)?;

            let today_year = today_date.year() as i64;
            for obj in yearly_raw {
                let ref_date = obj.daily_date.as_deref().unwrap_or(&obj.created_day);
                if let Some(y_str) = ref_date.get(0..4)
                    && let Ok(y) = y_str.parse::<i64>()
                {
                    let diff = today_year - y;
                    if diff >= 1 {
                        on_this_day.push(OnThisDayItem {
                            label_kind: "years_ago".into(),
                            years_ago: diff,
                            object: obj,
                        });
                    }
                }
            }
            on_this_day.sort_by(|a, b| {
                a.years_ago
                    .cmp(&b.years_ago)
                    .then_with(|| b.object.daily_date.is_some().cmp(&a.object.daily_date.is_some()))
                    .then_with(|| b.object.word_count.cmp(&a.object.word_count))
            });
            on_this_day.truncate(6);

            if on_this_day.is_empty() {
                let one_month_ago = sub_one_month_clamped(today_date)
                    .format("%Y-%m-%d")
                    .to_string();
                let mut month_raw: Vec<ObjectSummary> = Vec::new();
                {
                    let mut stmt = self.conn.prepare_cached(
                        "SELECT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                                o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                                o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                                o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                                0 AS bl_cnt,
                                o.revision, o.created_day, o.created_at, o.updated_at
                         FROM objects o
                         JOIN object_types ot ON ot.id = o.type_id
                         WHERE o.space_id = ?1 AND o.deleted_at IS NULL
                           AND (
                             (o.daily_date = ?2 AND o.word_count > 0)
                             OR (o.daily_date IS NULL AND o.created_day = ?2)
                           )
                         ORDER BY (o.daily_date IS NOT NULL) DESC, o.word_count DESC, o.updated_at DESC
                         LIMIT 6",
                    )?;
                    for r in stmt.query_map(
                        params![space_id, one_month_ago],
                        map_raw_object_summary,
                    )? {
                        month_raw.push(finalize_object_summary(r?, dek)?);
                    }
                }
                self.hydrate_object_summaries(&mut month_raw)?;
                for obj in month_raw {
                    on_this_day.push(OnThisDayItem {
                        label_kind: "one_month_ago".into(),
                        years_ago: 0,
                        object: obj,
                    });
                }
            }
        }

        // 6. Rediscover (reuses candidates already gathered in the single objects scan above!)
        let rediscover: Option<ObjectSummary> =
            pick_rediscover_index(&today_str, rediscover_candidates.len())
                .and_then(|idx| self.get_object_summary(&rediscover_candidates[idx], dek).ok());

        // 7. Open tasks count + priority-sorted preview (SQL pre-filters completed tasks!)
        let mut open_tasks: Vec<AggregatedTask> = self.list_tasks_filtered(space_id, dek, true)?;
        let open_task_count = open_tasks.len() as i64;
        let due_today_task_count = open_tasks
            .iter()
            .filter(|t| t.due_date.as_deref().is_some_and(|d| d <= today_str.as_str()))
            .count() as i64;

        let prio_rank = |p: &str| match p {
            "high" => 0,
            "medium" => 1,
            _ => 2,
        };
        open_tasks.sort_by(|a, b| {
            let a_due = a.due_date.as_deref();
            let b_due = b.due_date.as_deref();
            let a_urgent = a_due.is_some_and(|d| d <= today_str.as_str());
            let b_urgent = b_due.is_some_and(|d| d <= today_str.as_str());
            b_urgent
                .cmp(&a_urgent)
                .then_with(|| match (a_due, b_due) {
                    (Some(da), Some(db)) => da.cmp(db),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                })
                .then_with(|| prio_rank(&a.priority).cmp(&prio_rank(&b.priority)))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        open_tasks.truncate(6);

        Ok(SpaceDashboard {
            space_id: space_id.to_string(),
            today: today_str,
            total_objects,
            total_words,
            total_links,
            open_task_count,
            due_today_task_count,
            created_this_week,
            created_last_week,
            created_this_month,
            active_days_last_year,
            current_streak,
            longest_streak,
            active_today,
            today_daily_note_id,
            today_daily_has_content,
            available_years,
            activity_days,
            type_weekly_counts,
            type_last_activities,
            recent_created,
            recent_updated,
            pinned_objects,
            on_this_day,
            rediscover,
            open_tasks,
        })
    }

    // ---------- Tasks Aggregation ----------

    pub fn list_tasks(&self, space_id: &str, dek: Option<&[u8; 32]>) -> AppResult<Vec<AggregatedTask>> {
        self.list_tasks_filtered(space_id, dek, false)
    }

    pub fn list_tasks_filtered(
        &self,
        space_id: &str,
        dek: Option<&[u8; 32]>,
        only_open: bool,
    ) -> AppResult<Vec<AggregatedTask>> {
        let mut tasks = Vec::new();

        // 1. Inline todo blocks from all active objects
        {
            let sql = if only_open {
                "SELECT b.id, b.object_id, o.title, ot.name, ot.icon, ot.color, o.daily_date,
                        b.content, b.props_json, b.updated_at, o.is_confidential
                 FROM blocks b
                 JOIN objects o ON o.id = b.object_id
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND b.block_type = 'todo'
                   AND (o.is_confidential = 1 OR COALESCE(json_extract(b.props_json, '$.checked'), 0) = 0)
                 ORDER BY b.updated_at DESC"
            } else {
                "SELECT b.id, b.object_id, o.title, ot.name, ot.icon, ot.color, o.daily_date,
                        b.content, b.props_json, b.updated_at, o.is_confidential
                 FROM blocks b
                 JOIN objects o ON o.id = b.object_id
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND b.block_type = 'todo'
                 ORDER BY b.updated_at DESC"
            };
            let mut stmt = self.conn.prepare_cached(sql)?;
            let rows = stmt.query_map(params![space_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, i64>(10)? != 0,
                ))
            })?;
            for r in rows {
                let (bid, oid, raw_otitle, tname, ticon, tcolor, ddate, raw_content, raw_props_str, updated, is_conf) = r?;
                let props_str = if is_conf && raw_props_str.starts_with(security::ENCRYPTED_PREFIX) {
                    decrypt_field_or_placeholder(dek, &oid, "block_props", &raw_props_str, "{}")
                } else {
                    raw_props_str
                };
                let props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
                let completed = props
                    .get("checked")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if only_open && completed {
                    continue;
                }
                let otitle = if is_conf && raw_otitle.starts_with(security::ENCRYPTED_PREFIX) {
                    decrypt_field_or_placeholder(dek, &oid, "title", &raw_otitle, "[Encrypted Object]")
                } else {
                    raw_otitle
                };
                let content = if is_conf && raw_content.starts_with(security::ENCRYPTED_PREFIX) {
                    decrypt_field_or_placeholder(dek, &oid, "block_content", &raw_content, "[Encrypted Task]")
                } else {
                    raw_content
                };
                let due_date = props
                    .get("dueDate")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .or_else(|| ddate.clone());
                let priority = props
                    .get("priority")
                    .and_then(|v| v.as_str())
                    .unwrap_or("medium")
                    .to_lowercase();
                let clean = strip_inline_markdown(&content);
                if clean.trim().is_empty() {
                    continue;
                }
                tasks.push(AggregatedTask {
                    id: format!("blk:{bid}"),
                    source: "block".into(),
                    object_id: oid,
                    object_title: otitle,
                    object_type_name: tname,
                    object_type_icon: ticon,
                    object_type_color: tcolor,
                    daily_date: ddate,
                    block_id: Some(bid),
                    text: clean,
                    completed,
                    due_date,
                    priority,
                    updated_at: updated,
                });
            }
        }

        // 2. Standalone Task objects
        {
            let sql = if only_open {
                "SELECT o.id, o.title, ot.name, ot.icon, ot.color, o.properties_json, o.updated_at, o.is_confidential
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND ot.slug = 'task'
                   AND (o.is_confidential = 1 OR COALESCE(json_extract(o.properties_json, '$.completed'), 0) = 0)
                 ORDER BY o.updated_at DESC"
            } else {
                "SELECT o.id, o.title, ot.name, ot.icon, ot.color, o.properties_json, o.updated_at, o.is_confidential
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND ot.slug = 'task'
                 ORDER BY o.updated_at DESC"
            };
            let mut stmt = self.conn.prepare_cached(sql)?;
            let rows = stmt.query_map(params![space_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)? != 0,
                ))
            })?;
            for r in rows {
                let (oid, raw_title, tname, ticon, tcolor, raw_props_str, updated, is_conf) = r?;
                let props_str = if is_conf && raw_props_str.starts_with(security::ENCRYPTED_PREFIX) {
                    decrypt_field_or_placeholder(dek, &oid, "properties", &raw_props_str, "{}")
                } else {
                    raw_props_str
                };
                let props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
                let completed = props
                    .get("completed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if only_open && completed {
                    continue;
                }
                let title = if is_conf && raw_title.starts_with(security::ENCRYPTED_PREFIX) {
                    decrypt_field_or_placeholder(dek, &oid, "title", &raw_title, "[Encrypted Task]")
                } else {
                    raw_title
                };
                let due_date = props
                    .get("dueDate")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let priority = props
                    .get("priority")
                    .and_then(|v| v.as_str())
                    .unwrap_or("medium")
                    .to_lowercase();
                tasks.push(AggregatedTask {
                    id: format!("obj:{oid}"),
                    source: "task_object".into(),
                    object_id: oid,
                    object_title: title.clone(),
                    object_type_name: tname,
                    object_type_icon: ticon,
                    object_type_color: tcolor,
                    daily_date: None,
                    block_id: None,
                    text: title,
                    completed,
                    due_date,
                    priority,
                    updated_at: updated,
                });
            }
        }

        Ok(tasks)
    }

    pub fn toggle_task(
        &mut self,
        source: &str,
        object_id: &str,
        block_id: Option<&str>,
        completed: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<()> {
        let now = now_iso();
        let hlc = self.hlc.tick();
        let (space_id, is_conf): (String, bool) = self
            .conn
            .prepare_cached("SELECT space_id, is_confidential FROM objects WHERE id = ?1")?
            .query_row(params![object_id], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? != 0))
            })?;
        if is_conf && dek.is_none() {
            return Err(AppError::VaultLocked);
        }

        if source == "block" {
            let bid = block_id.ok_or_else(|| AppError::Validation("Missing block_id".into()))?;
            let raw_props_str: String = self
                .conn
                .prepare_cached("SELECT props_json FROM blocks WHERE id = ?1 AND object_id = ?2")?
                .query_row(params![bid, object_id], |r| r.get(0))?;
            let plain_props = decrypt_field_if_encrypted(dek, object_id, "block_props", &raw_props_str)?;
            let mut props: Value = serde_json::from_str(&plain_props).unwrap_or_else(|_| json!({}));
            if let Some(map) = props.as_object_mut() {
                map.insert("checked".into(), Value::Bool(completed));
            }
            let stored_props = encrypt_field_if_conf(
                is_conf,
                dek,
                object_id,
                "block_props",
                &props.to_string(),
            )?;
            let tx = self.conn.transaction()?;
            tx.prepare_cached(
                "UPDATE blocks SET props_json = ?1, hlc = ?2, updated_at = ?3 WHERE id = ?4",
            )?
            .execute(params![stored_props, &hlc, now, bid])?;
            tx.prepare_cached(
                "UPDATE objects SET revision = revision + 1, hlc = ?1, updated_at = ?2 WHERE id = ?3",
            )?
            .execute(params![&hlc, now, object_id])?;
            crate::sync_primitives::record_sync_change_conn(
                &tx,
                "block",
                bid,
                Some(&space_id),
                crate::sync_primitives::ChangeOp::Upsert,
                &hlc,
            )?;
            crate::sync_primitives::record_sync_change_conn(
                &tx,
                "object",
                object_id,
                Some(&space_id),
                crate::sync_primitives::ChangeOp::Upsert,
                &hlc,
            )?;
            tx.commit()?;
        } else {
            let (raw_props_str, raw_phlcs): (String, String) = self
                .conn
                .prepare_cached("SELECT properties_json, prop_hlcs_json FROM objects WHERE id = ?1")?
                .query_row(params![object_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let plain_props = decrypt_field_if_encrypted(dek, object_id, "properties", &raw_props_str)?;
            let mut props: Value = serde_json::from_str(&plain_props).unwrap_or_else(|_| json!({}));
            if let Some(map) = props.as_object_mut() {
                map.insert("completed".into(), Value::Bool(completed));
            }
            let mut phlcs: std::collections::BTreeMap<String, String> =
                serde_json::from_str(&raw_phlcs).unwrap_or_default();
            phlcs.insert("completed".into(), hlc.clone());
            let phlcs_str = serde_json::to_string(&phlcs)?;
            let stored_props = encrypt_field_if_conf(
                is_conf,
                dek,
                object_id,
                "properties",
                &props.to_string(),
            )?;
            let tx = self.conn.transaction()?;
            tx.prepare_cached(
                "UPDATE objects SET properties_json = ?1, prop_hlcs_json = ?2, revision = revision + 1, hlc = ?3, updated_at = ?4 WHERE id = ?5",
            )?
            .execute(params![stored_props, phlcs_str, &hlc, now, object_id])?;
            crate::sync_primitives::record_sync_change_conn(
                &tx,
                "object",
                object_id,
                Some(&space_id),
                crate::sync_primitives::ChangeOp::Upsert,
                &hlc,
            )?;
            tx.commit()?;
        }
        Ok(())
    }
}
