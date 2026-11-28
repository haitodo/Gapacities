use std::collections::{HashMap, HashSet};

use rusqlite::params;

use crate::db::{decrypt_field_or_placeholder, Database};
use crate::error::AppResult;
use crate::models::{GraphEdge, GraphNode, GraphPayload};
use crate::security;

pub fn build_graph(
    db: &Database,
    space_id: &str,
    center_object_id: Option<&str>,
    include_tags: bool,
    include_daily: bool,
    include_highlights: bool,
    dek: Option<&[u8; 32]>,
) -> AppResult<GraphPayload> {
    if let Some(center) = center_object_id {
        return build_local_graph(
            db,
            space_id,
            center,
            include_tags,
            include_daily,
            include_highlights,
            dek,
        );
    }

    let mut nodes: HashMap<String, GraphNode> = HashMap::new();
    let mut edges: Vec<GraphEdge> = Vec::new();

    // 1. Load active objects (filter daily notes / highlights directly in SQL when excluded)
    {
        let mut where_extra = String::new();
        if !include_daily {
            where_extra.push_str(" AND ot.slug != 'daily_note'");
        }
        if !include_highlights {
            where_extra.push_str(" AND ot.slug != 'highlight'");
        }
        let sql = format!(
            "SELECT o.id, o.title, o.type_id, ot.name, ot.color, o.created_at, o.daily_date, o.is_confidential
             FROM objects o
             JOIN object_types ot ON ot.id = o.type_id
             WHERE o.space_id = ?1 AND o.deleted_at IS NULL{where_extra}"
        );
        let mut stmt = db.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![space_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)? != 0,
            ))
        })?;
        for r in rows {
            let (id, raw_title, type_id, type_name, color, created_at, daily_date, is_conf) = r?;
            let title = decode_graph_title(dek, &id, raw_title, is_conf);
            nodes.insert(
                id.clone(),
                GraphNode {
                    id,
                    label: title,
                    kind: "object".into(),
                    type_id,
                    type_name,
                    color,
                    degree: 0,
                    created_at,
                    daily_date,
                },
            );
        }
    }

    // 2. Load object-to-object links
    {
        let mut stmt = db.conn.prepare_cached(
            "SELECT DISTINCT source_object_id, target_object_id, link_kind
             FROM object_links
             WHERE space_id = ?1",
        )?;
        let rows = stmt.query_map(params![space_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for r in rows {
            let (src, dst, kind) = r?;
            if src != dst && nodes.contains_key(&src) && nodes.contains_key(&dst) {
                edges.push(GraphEdge {
                    source: src,
                    target: dst,
                    kind,
                });
            }
        }
    }

    // 3. Optionally include only tags actually attached to active objects
    if include_tags {
        let mut tstmt = db.conn.prepare_cached(
            "SELECT DISTINCT t.id, t.name, t.color, t.created_at
             FROM tags t
             JOIN object_tags ot ON ot.tag_id = t.id
             JOIN objects o ON o.id = ot.object_id
             WHERE t.space_id = ?1 AND o.deleted_at IS NULL",
        )?;
        let trows = tstmt.query_map(params![space_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in trows {
            let (tid, name, color, created_at) = r?;
            let node_id = format!("tag:{tid}");
            nodes.insert(
                node_id.clone(),
                GraphNode {
                    id: node_id,
                    label: format!("#{name}"),
                    kind: "tag".into(),
                    type_id: "tag".into(),
                    type_name: "Tag".into(),
                    color,
                    degree: 0,
                    created_at,
                    daily_date: None,
                },
            );
        }

        let mut estmt = db.conn.prepare_cached(
            "SELECT ot.object_id, ot.tag_id
             FROM object_tags ot
             JOIN objects o ON o.id = ot.object_id
             WHERE o.space_id = ?1 AND o.deleted_at IS NULL",
        )?;
        let erows = estmt.query_map(params![space_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for r in erows {
            let (oid, tid) = r?;
            let tag_node_id = format!("tag:{tid}");
            if nodes.contains_key(&oid) && nodes.contains_key(&tag_node_id) {
                edges.push(GraphEdge {
                    source: oid,
                    target: tag_node_id,
                    kind: "tag".into(),
                });
            }
        }
    }

    Ok(finalize_graph(nodes, edges))
}

/// Targeted 1-hop neighborhood query for Local Graph view (O(degree), chunked `IN` clauses safe for huge hubs).
fn build_local_graph(
    db: &Database,
    space_id: &str,
    center: &str,
    include_tags: bool,
    include_daily: bool,
    include_highlights: bool,
    dek: Option<&[u8; 32]>,
) -> AppResult<GraphPayload> {
    const CHUNK_SIZE: usize = 450;

    let mut candidate_ids: HashSet<String> = HashSet::new();
    candidate_ids.insert(center.to_string());

    {
        let mut stmt = db.conn.prepare_cached(
            "SELECT target_object_id FROM object_links WHERE space_id = ?1 AND source_object_id = ?2
             UNION
             SELECT source_object_id FROM object_links WHERE space_id = ?1 AND target_object_id = ?2",
        )?;
        let rows = stmt.query_map(params![space_id, center], |r| r.get::<_, String>(0))?;
        for r in rows {
            candidate_ids.insert(r?);
        }
    }

    let id_vec: Vec<&str> = candidate_ids.iter().map(|s| s.as_str()).collect();
    let mut nodes: HashMap<String, GraphNode> = HashMap::with_capacity(id_vec.len());

    for chunk in id_vec.chunks(CHUNK_SIZE) {
        let placeholders = (2..=chunk.len() + 1)
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT o.id, o.title, o.type_id, ot.name, ot.color, ot.slug, o.created_at, o.daily_date, o.is_confidential
             FROM objects o
             JOIN object_types ot ON ot.id = o.type_id
             WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND o.id IN ({placeholders})"
        );
        let mut stmt = db.conn.prepare(&sql)?;
        let param_iter = std::iter::once(space_id).chain(chunk.iter().copied());
        let rows = stmt.query_map(rusqlite::params_from_iter(param_iter), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, i64>(8)? != 0,
            ))
        })?;
        for r in rows {
            let (id, raw_title, type_id, type_name, color, slug, created_at, daily_date, is_conf) = r?;
            if !include_daily && slug == "daily_note" && id != center {
                continue;
            }
            if !include_highlights && slug == "highlight" && id != center {
                continue;
            }
            let title = decode_graph_title(dek, &id, raw_title, is_conf);
            nodes.insert(
                id.clone(),
                GraphNode {
                    id,
                    label: title,
                    kind: "object".into(),
                    type_id,
                    type_name,
                    color,
                    degree: 0,
                    created_at,
                    daily_date,
                },
            );
        }
    }

    if !nodes.contains_key(center) {
        return Ok(GraphPayload {
            nodes: Vec::new(),
            edges: Vec::new(),
        });
    }

    let kept_ids: Vec<String> = nodes.keys().cloned().collect();
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut seen_edges: HashSet<(String, String, String)> = HashSet::new();

    for chunk in kept_ids.chunks(CHUNK_SIZE) {
        let kept_ph = (2..=chunk.len() + 1)
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT DISTINCT source_object_id, target_object_id, link_kind
             FROM object_links
             WHERE space_id = ?1 AND source_object_id IN ({kept_ph})"
        );
        let mut stmt = db.conn.prepare(&sql)?;
        let param_iter = std::iter::once(space_id).chain(chunk.iter().map(String::as_str));
        let rows = stmt.query_map(rusqlite::params_from_iter(param_iter), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for r in rows {
            let (src, dst, kind) = r?;
            if src != dst
                && nodes.contains_key(&dst)
                && seen_edges.insert((src.clone(), dst.clone(), kind.clone()))
            {
                edges.push(GraphEdge {
                    source: src,
                    target: dst,
                    kind,
                });
            }
        }
    }

    if include_tags {
        let mut center_tag_ids: Vec<String> = Vec::new();
        {
            let mut tstmt = db.conn.prepare_cached(
                "SELECT t.id, t.name, t.color, t.created_at
                 FROM tags t
                 JOIN object_tags ot ON ot.tag_id = t.id
                 WHERE t.space_id = ?1 AND ot.object_id = ?2",
            )?;
            let trows = tstmt.query_map(params![space_id, center], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for r in trows {
                let (tid, name, color, created_at) = r?;
                center_tag_ids.push(tid.clone());
                let node_id = format!("tag:{tid}");
                nodes.insert(
                    node_id.clone(),
                    GraphNode {
                        id: node_id,
                        label: format!("#{name}"),
                        kind: "tag".into(),
                        type_id: "tag".into(),
                        type_name: "Tag".into(),
                        color,
                        degree: 0,
                        created_at,
                        daily_date: None,
                    },
                );
            }
        }

        if !center_tag_ids.is_empty() {
            // Query via `idx_object_tags_tag` instead of fetching all tags of all neighbors
            for tag_chunk in center_tag_ids.chunks(CHUNK_SIZE) {
                let tag_ph = (1..=tag_chunk.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "SELECT object_id, tag_id FROM object_tags WHERE tag_id IN ({tag_ph})"
                );
                let mut estmt = db.conn.prepare(&sql)?;
                let erows = estmt.query_map(
                    rusqlite::params_from_iter(tag_chunk.iter().map(String::as_str)),
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )?;
                for r in erows {
                    let (oid, tid) = r?;
                    if nodes.contains_key(&oid) {
                        edges.push(GraphEdge {
                            source: oid,
                            target: format!("tag:{tid}"),
                            kind: "tag".into(),
                        });
                    }
                }
            }
        }
    }

    Ok(finalize_graph(nodes, edges))
}

fn decode_graph_title(dek: Option<&[u8; 32]>, id: &str, raw_title: String, is_conf: bool) -> String {
    if is_conf && raw_title.starts_with(security::ENCRYPTED_PREFIX) {
        decrypt_field_or_placeholder(dek, id, "title", &raw_title, "[Encrypted Object]")
    } else {
        raw_title
    }
}

fn finalize_graph(mut nodes: HashMap<String, GraphNode>, edges: Vec<GraphEdge>) -> GraphPayload {
    for e in &edges {
        if let Some(n) = nodes.get_mut(&e.source) {
            n.degree += 1;
        }
        if let Some(n) = nodes.get_mut(&e.target) {
            n.degree += 1;
        }
    }

    let mut node_vec: Vec<GraphNode> = nodes
        .into_values()
        .filter(|n| n.kind != "tag" || n.degree > 0)
        .collect();
    // Deterministic ordering across runs even when multiple objects share the same timestamp
    node_vec.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });

    GraphPayload {
        nodes: node_vec,
        edges,
    }
}
