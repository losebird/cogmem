//! Wiki 主题页生成作业（P6）：把既有知识确定性地整理成主题页。
//!
//! 零 LLM 铁律：全程 SQL 分组 + 字符串拼装，无任何模型参与。
//! 四类主题源：
//! - `label`：活跃记忆按 labels_json 标签分组；
//! - `crystal`：每个活跃结晶一页（含 crystallized_from 贡献记忆）；
//! - `community`：P5 `graph_node_stats` 社区（未重算时无此类主题）；
//! - `object`：本体业务对象（含 world_links 主动关系）。
//!
//! 写路径经写者 Actor，全量 DELETE+INSERT 幂等；真相源仍是上述各表，
//! 本表只存派生结果（铁律 1）。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

/// 单主题成员条目上限（防单页无限膨胀；超出部分如实标注）。
pub const MAX_MEMBERS: usize = 200;

/// 生成作业报告。
#[derive(Debug, Clone, Serialize)]
pub struct WikiGenerateReport {
    pub topics: usize,
    pub generated_at: String,
}

/// 待落库主题行（slug 在主键内唯一；kind 决定展示分组）。
struct Topic {
    slug: String,
    kind: &'static str,
    title: String,
    summary: String,
    body: String,
    source_count: i64,
}

/// 记忆轻量引用（列表/分组共用）。
#[derive(Clone)]
struct MemRef {
    id: String,
    unit_type: String,
    gist: String,
    created_at: String,
}

/// 重算主题页（写路径：经写者 Actor 调用）。全量 DELETE+INSERT，幂等。
pub fn generate(conn: &mut Connection, workspace_id: &str) -> Result<WikiGenerateReport> {
    let topics = collect(conn, workspace_id)?;
    let now = crate::store::actor::now_rfc3339();
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM wiki_topics WHERE workspace_id = ?1",
        params![workspace_id],
    )?;
    {
        let mut s = tx.prepare(
            "INSERT INTO wiki_topics
             (workspace_id, slug, kind, title, summary_md, body_md, source_count, generated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for t in &topics {
            s.execute(params![
                workspace_id,
                t.slug,
                t.kind,
                t.title,
                t.summary,
                t.body,
                t.source_count,
                now,
            ])?;
        }
    }
    tx.commit()?;
    Ok(WikiGenerateReport {
        topics: topics.len(),
        generated_at: now,
    })
}

/// 导出全部主题为单个 Markdown 文档（读路径，不需要 Actor）。
pub fn render_markdown(conn: &Connection, workspace_id: &str) -> Result<String> {
    let mut stmt = conn.prepare(
        "SELECT body_md FROM wiki_topics
         WHERE workspace_id = ?1 ORDER BY kind, title",
    )?;
    let bodies: std::result::Result<Vec<String>, _> = stmt
        .query_map(params![workspace_id], |r| r.get::<_, String>(0))?
        .collect();
    let bodies = bodies?;
    let mut out = String::from("# CogMem Wiki\n");
    if bodies.is_empty() {
        out.push_str("\n(no topics yet)\n");
        return Ok(out);
    }
    for body in bodies {
        out.push_str("\n---\n\n");
        out.push_str(&body);
    }
    Ok(out)
}

// ── 主题收集（确定性：分组键与排序固定，无随机/无时间参与内容） ────────

fn collect(conn: &Connection, workspace_id: &str) -> Result<Vec<Topic>> {
    let mut topics = Vec::new();

    // 活跃记忆 + 标签索引
    let mems = load_active_memories(conn, workspace_id)?;
    let mut labels: BTreeMap<String, Vec<MemRef>> = BTreeMap::new();
    for m in &mems {
        for lab in unit_labels(conn, workspace_id, &m.id)? {
            labels.entry(lab).or_default().push(m.clone());
        }
    }

    // 结晶边（src unit → crystal）与结晶单元
    let crystal_edges = load_crystal_edges(conn, workspace_id)?;
    let mut crystal_of_src: HashMap<String, Vec<String>> = HashMap::new();
    for (src, dst) in &crystal_edges {
        crystal_of_src.entry(src.clone()).or_default().push(dst.clone());
    }
    let crystals = load_crystals(conn, workspace_id)?;
    let crystal_gist: HashMap<String, String> =
        crystals.iter().map(|c| (c.id.clone(), c.gist.clone())).collect();

    // 1) 结晶主题（按 id 稳定排序）
    for c in &crystals {
        let sources: Vec<&MemRef> = crystal_edges
            .iter()
            .filter(|(_, dst)| dst == &c.id)
            .filter_map(|(src, _)| mems.iter().find(|m| &m.id == src))
            .collect();
        let mut body = format!("# {}\n\n", c.gist);
        body.push_str(&format!("Crystallized from {} memories.\n", sources.len()));
        if !sources.is_empty() {
            body.push_str("\n## Source memories\n");
            for m in sources.iter().take(MAX_MEMBERS) {
                body.push_str(&format!(
                    "- ({}) [{}] {}\n",
                    day(&m.created_at),
                    m.unit_type,
                    m.gist
                ));
            }
        }
        topics.push(Topic {
            slug: format!("crystal:{}", c.id),
            kind: "crystal",
            title: c.gist.clone(),
            summary: format!("{} source memories", sources.len()),
            body,
            source_count: sources.len() as i64,
        });
    }

    // 2) 标签主题（按标签字典序）
    for (lab, members) in &labels {
        let derived: BTreeSet<String> = members
            .iter()
            .flat_map(|m| crystal_of_src.get(&m.id).into_iter().flatten())
            .cloned()
            .collect();
        let mut body = format!("# {lab}\n\n");
        body.push_str(&format!(
            "{} memories · {} crystals.\n",
            members.len(),
            derived.len()
        ));
        body.push_str("\n## Memories\n");
        for m in members.iter().take(MAX_MEMBERS) {
            body.push_str(&format!(
                "- ({}) [{}] {}\n",
                day(&m.created_at),
                m.unit_type,
                m.gist
            ));
        }
        if members.len() > MAX_MEMBERS {
            body.push_str(&format!(
                "\n_showing first {MAX_MEMBERS} of {}_\n",
                members.len()
            ));
        }
        if !derived.is_empty() {
            body.push_str("\n## Crystals\n");
            for cid in &derived {
                if let Some(g) = crystal_gist.get(cid) {
                    body.push_str(&format!("- {g}\n"));
                }
            }
        }
        topics.push(Topic {
            slug: format!("label:{lab}"),
            kind: "label",
            title: lab.clone(),
            summary: format!("{} memories", members.len()),
            body,
            source_count: members.len() as i64,
        });
    }

    // 3) 社区主题（P5 派生表；未重算则自然为空）
    let comms = load_communities(conn, workspace_id)?;
    for (cid, members) in comms {
        let mut body = format!("# Community {cid}\n\n");
        body.push_str(&format!("{} members.\n", members.len()));
        body.push_str("\n## Members\n");
        for (imp, m) in members.iter().take(MAX_MEMBERS) {
            body.push_str(&format!(
                "- (importance {imp:.2}) [{}] {}\n",
                m.unit_type, m.gist
            ));
        }
        topics.push(Topic {
            slug: format!("community:{cid}"),
            kind: "community",
            title: format!("Community {cid}"),
            summary: format!("{} members", members.len()),
            body,
            source_count: members.len() as i64,
        });
    }

    // 4) 本体对象主题（按 system/name 稳定排序）
    let objs = load_objects(conn, workspace_id)?;
    let links = load_links(conn, workspace_id)?;
    for o in &objs {
        let mut body = format!("# {}\n\n", o.title);
        body.push_str(&format!("system {} · aliases: {}.\n", o.system_id, o.aliases.join(", ")));
        let mut related = Vec::new();
        for (from, to, rel) in &links {
            if from == &o.id {
                related.push(format!("{rel} → {}", name_of(&objs, to)));
            } else if to == &o.id {
                related.push(format!("{rel} ← {}", name_of(&objs, from)));
            }
        }
        related.sort();
        if !related.is_empty() {
            body.push_str("\n## Links\n");
            for r in &related {
                body.push_str(&format!("- {r}\n"));
            }
        }
        topics.push(Topic {
            slug: format!("object:{}", o.id),
            kind: "object",
            title: o.title.clone(),
            summary: format!("system {}", o.system_id),
            body,
            source_count: related.len() as i64,
        });
    }

    Ok(topics)
}

// ── 查询小工具 ─────────────────────────────────────────────────────────

fn day(created_at: &str) -> &str {
    created_at.get(..10).unwrap_or(created_at)
}

struct ObjRef {
    id: String,
    title: String,
    system_id: String,
    aliases: Vec<String>,
}

fn name_of(objs: &[ObjRef], id: &str) -> String {
    objs.iter()
        .find(|o| o.id == id)
        .map(|o| o.title.clone())
        .unwrap_or_else(|| id.to_string())
}

fn load_active_memories(conn: &Connection, ws: &str) -> Result<Vec<MemRef>> {
    let mut s = conn.prepare(
        "SELECT id, unit_type, gist, created_at FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state = 'active' AND muted = 0
         ORDER BY id",
    )?;
    let rows = s.query_map(params![ws], |r| {
        Ok(MemRef {
            id: r.get(0)?,
            unit_type: r.get(1)?,
            gist: r.get(2)?,
            created_at: r.get(3)?,
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
}

fn unit_labels(conn: &Connection, ws: &str, unit_id: &str) -> Result<Vec<String>> {
    let mut s = conn.prepare(
        "SELECT j.value FROM semantic_units s, json_each(s.labels_json) j
         WHERE s.workspace_id = ?1 AND s.id = ?2",
    )?;
    let rows = s.query_map(params![ws, unit_id], |r| Ok(r.get::<_, String>(0)?))?;
    rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
}

fn load_crystal_edges(conn: &Connection, ws: &str) -> Result<Vec<(String, String)>> {
    let mut s = conn.prepare(
        "SELECT from_id, to_id FROM cognitive_edges
         WHERE workspace_id = ?1 AND edge_family = 'crystal' ORDER BY id",
    )?;
    let rows = s.query_map(params![ws], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
}

fn load_crystals(conn: &Connection, ws: &str) -> Result<Vec<MemRef>> {
    let mut s = conn.prepare(
        "SELECT id, unit_type, gist, created_at FROM semantic_units
         WHERE workspace_id = ?1 AND unit_type = 'crystal' AND lifecycle_state = 'active'
         ORDER BY id",
    )?;
    let rows = s.query_map(params![ws], |r| {
        Ok(MemRef {
            id: r.get(0)?,
            unit_type: r.get(1)?,
            gist: r.get(2)?,
            created_at: r.get(3)?,
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
}

/// 社区成员（按重要度降序，稳定排序）。
fn load_communities(
    conn: &Connection,
    ws: &str,
) -> Result<Vec<(i64, Vec<(f64, MemRef)>)>> {
    let mut s = conn.prepare(
        "SELECT g.community_id, g.importance, s.unit_type, s.gist
         FROM graph_node_stats g
         JOIN semantic_units s ON s.id = g.node_id AND s.workspace_id = g.workspace_id
         WHERE g.workspace_id = ?1 AND g.community_id >= 0
         ORDER BY g.community_id, g.importance DESC, s.id",
    )?;
    let mut out: Vec<(i64, Vec<(f64, MemRef)>)> = Vec::new();
    for row in s.query_map(params![ws], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, f64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        let (cid, imp, utype, gist) = row?;
        let mem = MemRef {
            id: String::new(),
            unit_type: utype,
            gist,
            created_at: String::new(),
        };
        match out.last_mut() {
            Some((c, members)) if *c == cid => members.push((imp, mem)),
            _ => out.push((cid, vec![(imp, mem)])),
        }
    }
    Ok(out)
}

fn load_objects(conn: &Connection, ws: &str) -> Result<Vec<ObjRef>> {
    let mut s = conn.prepare(
        "SELECT id, display_name, name, system_id, aliases_json FROM world_objects
         WHERE workspace_id = ?1 ORDER BY system_id, name",
    )?;
    let rows = s.query_map(params![ws], |r| {
        let aliases: String = r.get(4)?;
        let parsed: Vec<String> =
            serde_json::from_str(&aliases).unwrap_or_default();
        let display: String = r.get(1)?;
        let name: String = r.get(2)?;
        Ok(ObjRef {
            id: r.get(0)?,
            title: if display.is_empty() { name } else { display },
            system_id: r.get(3)?,
            aliases: parsed,
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
}

fn load_links(conn: &Connection, ws: &str) -> Result<Vec<(String, String, String)>> {
    let mut s = conn.prepare(
        "SELECT from_object_id, to_object_id, relation FROM world_links
         WHERE workspace_id = ?1 AND status = 'active' ORDER BY id",
    )?;
    let rows = s.query_map(params![ws], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    fn conn_with_schema() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_GRAPH).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_WIKI).unwrap();
        conn
    }

    fn insert_mem(conn: &Connection, id: &str, utype: &str, gist: &str, labels: serde_json::Value) {
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, labels_json, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', ?2, ?3, ?4, 'x', 't', 'active', '2026-12-01T00:00:00Z', 't', 't')",
            params![id, utype, gist, labels.to_string()],
        )
        .unwrap();
    }

    /// 四类源齐全：标签×2、结晶×1、社区×1、对象×1（带链接）。
    #[test]
    fn generate_covers_all_four_sources_and_is_deterministic() {
        let mut conn = conn_with_schema();
        insert_mem(&conn, "m1", "fact", "CogMem uses SQLite as truth", json!(["proj", "infra"]));
        insert_mem(&conn, "m2", "learning", "SQLite WAL gives concurrency", json!(["proj"]));
        insert_mem(&conn, "m3", "crystal", "SQLite is the single truth source", json!([]));
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce1', 'ws', 'm1', 'm3', 'crystal', 'crystallized_from', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce2', 'ws', 'm2', 'm3', 'crystal', 'crystallized_from', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO graph_node_stats (workspace_id, node_id, community_id, degree, importance, updated_at)
             VALUES ('ws', 'm1', 0, 2, 1.0, 't'), ('ws', 'm2', 0, 1, 0.5, 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_objects
             (id, workspace_id, system_id, name, display_name, aliases_json, primary_key, fields_json, updated_at)
             VALUES ('o1', 'ws', 'github', 'repo', 'CogMem Repo', '[\"cogmem\"]', 'full_name', '{}', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_objects
             (id, workspace_id, system_id, name, display_name, aliases_json, primary_key, fields_json, updated_at)
             VALUES ('o2', 'ws', 'github', 'issue', 'Issues', '[]', 'number', '{}', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_links (id, workspace_id, from_object_id, to_object_id, relation, from_field, to_field, status)
             VALUES ('wl1', 'ws', 'o1', 'o2', 'tracks', 'id', 'issue_id', 'active')",
            [],
        )
        .unwrap();

        let rep = generate(&mut conn, "ws").unwrap();
        // 2 标签 + 1 结晶 + 1 社区 + 2 对象
        assert_eq!(rep.topics, 6);

        let label_body: String = conn
            .query_row(
                "SELECT body_md FROM wiki_topics WHERE workspace_id='ws' AND slug='label:proj'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(label_body.contains("CogMem uses SQLite as truth"));
        assert!(label_body.contains("SQLite WAL gives concurrency"));
        assert!(label_body.contains("SQLite is the single truth source"));
        assert!(label_body.contains("2 memories"));

        let crystal_body: String = conn
            .query_row(
                "SELECT body_md FROM wiki_topics WHERE workspace_id='ws' AND slug='crystal:m3'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(crystal_body.contains("Crystallized from 2 memories."));

        let community_body: String = conn
            .query_row(
                "SELECT body_md FROM wiki_topics WHERE workspace_id='ws' AND slug='community:0'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(community_body.contains("2 members."));

        let obj_body: String = conn
            .query_row(
                "SELECT body_md FROM wiki_topics WHERE workspace_id='ws' AND slug='object:o1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(obj_body.contains("tracks → Issues"));

        // 确定性：重跑内容一致（generated_at 可变，内容不可变）
        let snap = |c: &Connection| -> String {
            c.query_row(
                "SELECT GROUP_CONCAT(slug || '|' || title || '|' || body_md || '|' || source_count, '§')
                 FROM (SELECT * FROM wiki_topics WHERE workspace_id='ws' ORDER BY slug)",
                [],
                |r| r.get::<_, Option<String>>(0),
            )
            .unwrap()
            .unwrap_or_default()
        };
        let before = snap(&conn);
        generate(&mut conn, "ws").unwrap();
        assert_eq!(before, snap(&conn));
    }

    #[test]
    fn generate_empty_workspace_and_markdown_export() {
        let mut conn = conn_with_schema();
        let rep = generate(&mut conn, "ws").unwrap();
        assert_eq!(rep.topics, 0);
        let md = render_markdown(&conn, "ws").unwrap();
        assert!(md.contains("# CogMem Wiki"));
        assert!(md.contains("no topics yet"));

        insert_mem(&conn, "m1", "fact", "hello", json!(["greet"]));
        generate(&mut conn, "ws").unwrap();
        let md = render_markdown(&conn, "ws").unwrap();
        assert!(md.contains("# greet"));
        assert!(md.contains("hello"));
        assert!(!md.contains("no topics yet"));
    }
}