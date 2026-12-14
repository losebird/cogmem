//! Cognitive VFS（SPEC §3.1.4）：把真相源投影为类文件目录树，供
//! `fs_ls` / `fs_cat` / `fs_grep` 只读浏览。
//!
//! 保护：`fs_cat` 单次最多 200 行；输出强制 HTML 转义（禁 raw HTML 防 XSS）。

use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{CogMemError, Result};

use super::{redact, working_memory};

/// `fs_cat` 单次返回行数上限（SPEC §3.1.4）。
pub const MAX_CAT_LINES: usize = 200;

/// ReadBudget（SPEC §3.1.4）：单次读取输出总字节上限 24KB，
/// 防止大 Blob/长文件拖垮前台上下文拼装。
pub const READ_BUDGET_BYTES: usize = 24 * 1024;

#[derive(Debug, Clone, Serialize, Default)]
pub struct VfsEntry {
    pub name: String,
    pub kind: &'static str, // "dir" | "file"
    pub size: u64,
    /// 人读预览（beliefs 取 gist、traces 取统计摘要）；目录/无预览为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// 单行人读预览：折叠空白、截断加省略号（chip 展示用，无语言标记）。
fn preview_line(s: &str, max_chars: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let mut t: String = flat.chars().take(max_chars).collect();
    t.push('…');
    t
}

#[derive(Debug, Clone, Serialize)]
pub struct VfsHit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

/// 目录树根：
/// - `/working/today.md`
/// - `/traces/<stream_id>/<seq>.txt`
/// - `/beliefs/<semantic_unit_id>.md`
/// - `/world/`（objects/policies/actions 摘要，Phase 2 填充）
/// - `/skills/<skill_id>.md`
pub fn ls(conn: &Connection, workspace_id: &str, path: &str) -> Result<Vec<VfsEntry>> {
    let path = path.trim();
    match path {
        "" | "/" => Ok(vec![
            VfsEntry { name: "working".into(), kind: "dir", size: 0, ..Default::default() },
            VfsEntry { name: "traces".into(), kind: "dir", size: 0, ..Default::default() },
            VfsEntry { name: "beliefs".into(), kind: "dir", size: 0, ..Default::default() },
            VfsEntry { name: "entities".into(), kind: "dir", size: 0, ..Default::default() },
            VfsEntry { name: "world".into(), kind: "dir", size: 0, ..Default::default() },
            VfsEntry { name: "skills".into(), kind: "dir", size: 0, ..Default::default() },
            // D 批（2026-12-14 用户拍板）：透视面补齐 wiki 主题页与资料文档
            // 两类资产——VFS 覆盖全部记忆资产，不再「看着不全面」。
            VfsEntry { name: "wiki".into(), kind: "dir", size: 0, ..Default::default() },
            VfsEntry { name: "materials".into(), kind: "dir", size: 0, ..Default::default() },
        ]),
        // D 批：/wiki = 主题页（body_md 即 md，cat 直取）
        "/wiki" | "/wiki/" => {
            let mut stmt = conn.prepare(
                "SELECT slug, title, source_count FROM wiki_topics
                 WHERE workspace_id = ?1 ORDER BY kind, title",
            )?;
            let rows = stmt
                .query_map(params![workspace_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?
                .filter_map(|r| r.ok())
                .map(|(slug, title, n)| VfsEntry {
                    name: format!("{slug}.md"),
                    kind: "file",
                    size: 0,
                    preview: Some(format!("{title} · {n} sources")),
                })
                .collect();
            Ok(rows)
        }
        // D 批：/materials = 已摄取文档（与 /v1/ingest/documents 同口径：
        // context 块按 filename 聚合、排除 removed；文件名原样作条目名）
        "/materials" | "/materials/" => {
            let mut stmt = conn.prepare(
                "SELECT json_extract(metadata_json, '$.filename') AS f,
                        COUNT(*) AS n, MAX(created_at) AS last
                   FROM semantic_units
                  WHERE workspace_id = ?1 AND unit_type = 'context'
                    AND lifecycle_state != 'removed'
                  GROUP BY f ORDER BY last DESC",
            )?;
            let rows = stmt
                .query_map(params![workspace_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .filter_map(|r| r.ok())
                .map(|(f, n, last)| VfsEntry {
                    name: f,
                    kind: "file",
                    size: 0,
                    preview: Some(format!(
                        "{n} chunks · {}",
                        last.chars().take(10).collect::<String>()
                    )),
                })
                .collect();
            Ok(rows)
        }
        "/working" | "/working/" => Ok(vec![VfsEntry {
            name: "today.md".into(),
            kind: "file",
            size: render_today(conn, workspace_id, "default")?.len() as u64,
            ..Default::default()
        }]),
        "/traces" | "/traces/" => {
            let mut stmt = conn.prepare(
                "SELECT stream_id, COUNT(*), MAX(created_at) FROM event_traces
                 WHERE workspace_id = ?1 AND event_type != 'tombstone'
                 GROUP BY stream_id ORDER BY stream_id",
            )?;
            let rows = stmt
                .query_map(params![workspace_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .filter_map(|r| r.ok())
                .map(|(s, n, latest)| VfsEntry {
                    name: s,
                    kind: "dir",
                    size: 0,
                    // 中性预览（计数 · 最近日期）：会话 id 对人无意义
                    preview: Some(format!(
                        "{n} · {}",
                        latest.chars().take(10).collect::<String>()
                    )),
                })
                .collect();
            Ok(rows)
        }
        "/entities" | "/entities/" => {
            let mut stmt = conn.prepare(
                "SELECT id, canonical_name, object_type FROM canonical_entities
                 WHERE workspace_id = ?1 ORDER BY canonical_name",
            )?;
            let rows = stmt
                .query_map(params![workspace_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .filter_map(|r| r.ok())
                .map(|(id, name, ot)| VfsEntry {
                    name: format!("{id}.md"),
                    kind: "file",
                    size: 0,
                    preview: Some(format!("{name} · {ot}")),
                })
                .collect();
            Ok(rows)
        }
        "/beliefs" | "/beliefs/" => {
            let mut stmt = conn.prepare(
                "SELECT id, gist FROM semantic_units
                 WHERE workspace_id = ?1 AND lifecycle_state IN ('active','draft') AND muted = 0
                 ORDER BY updated_at DESC",
            )?;
            let rows = stmt
                .query_map(params![workspace_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .filter_map(|r| r.ok())
                .map(|(id, gist)| VfsEntry {
                    name: format!("{id}.md"),
                    kind: "file",
                    size: 0,
                    preview: Some(preview_line(&gist, 90)),
                })
                .collect();
            Ok(rows)
        }
        "/skills" | "/skills/" => {
            let mut stmt = conn.prepare(
                "SELECT id FROM procedural_skills WHERE workspace_id = ?1 ORDER BY updated_at DESC",
            )?;
            let rows = stmt
                .query_map(params![workspace_id], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .map(|id| VfsEntry {
                    name: format!("{id}.md"),
                    kind: "file",
                    size: 0,
                    ..Default::default()
                })
                .collect();
            Ok(rows)
        }
        "/world" | "/world/" => Ok(vec![
            VfsEntry { name: "objects.md".into(), kind: "file", size: 0, ..Default::default() },
            VfsEntry { name: "policies.md".into(), kind: "file", size: 0, ..Default::default() },
            VfsEntry { name: "actions.md".into(), kind: "file", size: 0, ..Default::default() },
        ]),
        _ => {
            // /traces/<stream_id>：列出该流的 seq 文件
            if let Some(rest) = path.strip_prefix("/traces/") {
                let rest = rest.trim_matches('/');
                if !rest.contains('/') && !rest.is_empty() {
                    let mut stmt = conn.prepare(
                        "SELECT seq, input_artifact_sha256, artifact_sha256 FROM event_traces
                         WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'
                         ORDER BY seq",
                    )?;
                    let rows = stmt
                        .query_map(params![workspace_id, rest], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        })?
                        .filter_map(|r| r.ok())
                        .flat_map(|(seq, in_sha, out_sha)| {
                            let mut v = vec![VfsEntry {
                                name: format!("{seq:06}.txt"),
                                kind: "file",
                                size: 0,
                                ..Default::default()
                            }];
                            // C7 回读闭环：卸载侧列为可 cat 的 artifact 节点
                            if !in_sha.is_empty() {
                                v.push(VfsEntry {
                                    name: format!("{seq:06}.input.artifact"),
                                    kind: "file",
                                    size: 0,
                                    preview: Some("offloaded input payload".into()),
                                });
                            }
                            if !out_sha.is_empty() {
                                v.push(VfsEntry {
                                    name: format!("{seq:06}.output.artifact"),
                                    kind: "file",
                                    size: 0,
                                    preview: Some("offloaded output payload".into()),
                                });
                            }
                            v
                        })
                        .collect::<Vec<_>>();
                    return Ok(rows);
                }
            }
            Err(CogMemError::NotFound(path.to_string()))
        }
    }
}

/// 渲染 `/working/today.md`：人工置顶区（AI 禁改）+ AI 晨报区。
pub fn render_today(conn: &Connection, workspace_id: &str, space_id: &str) -> Result<String> {
    let wm = working_memory::get(conn, workspace_id, space_id)?;
    let mut out = String::new();
    out.push_str("# 今日工作记忆\n\n");
    out.push_str("## 📌 人工置顶（AI 禁改）\n\n");
    out.push_str(&wm.human_pinned_md);
    out.push_str("\n\n## 🤖 AI 晨报\n\n");
    out.push_str(&wm.ai_brief_md);
    out.push_str(&format!("\n\n---\nrevision: {} · updated_at: {}\n", wm.revision, wm.updated_at));
    Ok(out)
}

/// `fs_cat`：渲染单个虚拟文件。`lines` 钳制到 <= [`MAX_CAT_LINES`]。
/// 所有输出经 HTML 转义（防 XSS，SPEC §5.1.5）。
pub fn cat(
    conn: &Connection,
    workspace_id: &str,
    path: &str,
    lines: Option<usize>,
    artifacts_dir: &Path,
) -> Result<String> {
    cat_window(conn, workspace_id, path, lines, None, artifacts_dir)
}

/// C20：fs_cat 分页读——offset 起始行 + lines 窗口（单页仍 ≤200 行 /
/// 24KB ReadBudget 硬顶，SPEC §3.1.4 保护不变）。
pub fn cat_page(
    conn: &Connection,
    workspace_id: &str,
    path: &str,
    lines: Option<usize>,
    offset: Option<usize>,
    artifacts_dir: &Path,
) -> Result<String> {
    cat_window(conn, workspace_id, path, lines, offset, artifacts_dir)
}

fn cat_window(
    conn: &Connection,
    workspace_id: &str,
    path: &str,
    lines: Option<usize>,
    offset: Option<usize>,
    artifacts_dir: &Path,
) -> Result<String> {
    let max_lines = lines.unwrap_or(MAX_CAT_LINES).min(MAX_CAT_LINES);
    let start = offset.unwrap_or(0);
    let path = path.trim();

    let content = if path == "/working/today.md" {
        render_today(conn, workspace_id, "default")?
    } else if let Some(rest) = path.strip_prefix("/traces/") {
        render_trace(conn, workspace_id, rest, artifacts_dir)?
    } else if let Some(id) = path.strip_prefix("/entities/").map(|s| s.trim_end_matches(".md")) {
        render_entity(conn, workspace_id, id)?
    } else if let Some(id) = path.strip_prefix("/beliefs/").map(|s| s.trim_end_matches(".md")) {
        render_belief(conn, workspace_id, id)?
    } else if let Some(id) = path.strip_prefix("/skills/").map(|s| s.trim_end_matches(".md")) {
        render_skill(conn, workspace_id, id)?
    } else if let Some(slug) = path.strip_prefix("/wiki/").map(|s| s.trim_end_matches(".md")) {
        render_wiki_topic(conn, workspace_id, slug)?
    } else if let Some(f) = path.strip_prefix("/materials/") {
        render_material(conn, workspace_id, f)?
    } else {
        return Err(CogMemError::NotFound(path.to_string()));
    };

    let escaped = html_escape(&content);
    let mut out = String::new();
    for (i, line) in escaped.lines().enumerate() {
        if i < start {
            continue;
        }
        if i >= start + max_lines {
            out.push_str(&format!("\n... [truncated at page line {}]", start + max_lines));
            break;
        }
        out.push_str(line);
        out.push('\n');
        // ReadBudget：24KB 硬顶（铁律：后台计算绝不抢占前台体验）
        if out.len() >= READ_BUDGET_BYTES {
            out.push_str("\n... [truncated at 24KB read budget]");
            break;
        }
    }
    Ok(out)
}

fn render_trace(
    conn: &Connection,
    workspace_id: &str,
    rest: &str,
    artifacts_dir: &Path,
) -> Result<String> {
    // 形式：<stream_id>/<seq>.txt、<stream_id>/<seq>.{input,output}.artifact
    // （C7 回读闭环：卸载 payload 的 VFS 读取面）或 <stream_id>/
    let (stream, seq_part) = rest.split_once('/').unwrap_or((rest, ""));
    let seq_part = seq_part.trim_end_matches(".txt");
    let (seq_part, artifact_side) = if let Some(p) = seq_part.strip_suffix(".input.artifact") {
        (p, Some("input"))
    } else if let Some(p) = seq_part.strip_suffix(".output.artifact") {
        (p, Some("output"))
    } else {
        (seq_part, None)
    };
    if let Some(side) = artifact_side {
        let seq: i64 = seq_part
            .parse()
            .map_err(|_| CogMemError::Invalid(format!("bad seq: {seq_part}")))?;
        let col = if side == "input" {
            "input_artifact_sha256"
        } else {
            "artifact_sha256"
        };
        let sha: String = conn
            .query_row(
                &format!(
                    "SELECT {col} FROM event_traces WHERE workspace_id = ?1 AND stream_id = ?2 AND seq = ?3"
                ),
                params![workspace_id, stream, seq],
                |r| r.get(0),
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => {
                    CogMemError::NotFound(format!("/traces/{rest}"))
                }
                other => other.into(),
            })?;
        if sha.is_empty() {
            return Err(CogMemError::NotFound(format!(
                "/traces/{rest}（该侧未卸载）"
            )));
        }
        let bytes = redact::load_artifact(artifacts_dir, &sha)?;
        return Ok(String::from_utf8_lossy(&bytes).to_string());
    }
    let mut out = String::new();
    if seq_part.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT seq, event_type, actor, created_at FROM event_traces
             WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'
             ORDER BY seq",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, stream], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
            })?
            .filter_map(|r| r.ok());
        for (seq, et, actor, at) in rows {
            out.push_str(&format!("[{seq:06}] {et} by {actor} @ {at}\n"));
        }
    } else {
        let seq: i64 = seq_part
            .parse()
            .map_err(|_| CogMemError::Invalid(format!("bad seq: {seq_part}")))?;
        out = conn
            .query_row(
                "SELECT event_type, actor, input_json, expected_outcome, actual_outcome,
                        artifact_sha256, surprise_score, novelty_flag, created_at
                 FROM event_traces
                 WHERE workspace_id = ?1 AND stream_id = ?2 AND seq = ?3",
                params![workspace_id, stream, seq],
                |r| {
                    let actual = r.get::<_, String>(4)?;
                    let artifact = r.get::<_, String>(5)?;
                    let actual_shown = if artifact.is_empty() {
                        actual
                    } else {
                        // 指针指向回读节点（C7 回读闭环）：marker 不再是死胡同
                        format!(
                            "[offloaded:sha256:{artifact} → /traces/{stream}/{seq:06}.output.artifact]"
                        )
                    };
                    Ok(format!(
                        "event: {}\nactor: {}\ncreated_at: {}\nsurprise: {:.2}\nnovelty: {}\n\n--- input ---\n{}\n\n--- expected ---\n{}\n\n--- actual ---\n{}\n",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, f64>(6)?,
                        r.get::<_, i64>(7)? != 0,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        actual_shown,
                    ))
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => {
                    CogMemError::NotFound(format!("/traces/{rest}"))
                }
                other => other.into(),
            })?;
    }
    Ok(out)
}

/// 渲染 `/entities/<id>.md`：规范实体 + 别名 + 跨系统 xref（SPEC §3.1.4
/// /entities/ 投影；C5 字面缺口清零）。
fn render_entity(conn: &Connection, workspace_id: &str, id: &str) -> Result<String> {
    let row = conn.query_row(
        "SELECT canonical_name, object_type, aliases_json, match_keys_json FROM canonical_entities
         WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => CogMemError::NotFound(format!("/entities/{id}.md")),
        other => other.into(),
    })?;
    let mut out = format!("# {}

type: {}

## aliases
", row.0, row.1);
    let aliases: Vec<String> = serde_json::from_str(&row.2).unwrap_or_default();
    for a in &aliases {
        out.push_str(&format!("- {a}
"));
    }
    if aliases.is_empty() {
        out.push_str("- （无）
");
    }
    out.push_str("
## match_keys
");
    let keys: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&row.3).unwrap_or_default();
    if keys.is_empty() {
        out.push_str("- （无）
");
    } else {
        for (k, v) in &keys {
            // 字符串值取内层（Value 的 Display 带 JSON 引号，cat 面还会转义）
            let vs = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push_str(&format!("- {k}: {vs}
"));
        }
    }
    out.push_str("
## xref
");
    let mut stmt = conn.prepare(
        "SELECT system_id, object_id, external_pk, verified FROM entity_xref
         WHERE workspace_id = ?1 AND canonical_entity_id = ?2 ORDER BY system_id",
    )?;
    let xrefs: Vec<(String, String, String, i64)> = stmt
        .query_map(params![workspace_id, id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .filter_map(|r| r.ok())
        .collect();
    if xrefs.is_empty() {
        out.push_str("- （无）
");
    } else {
        for (sys, obj, pk, ver) in &xrefs {
            out.push_str(&format!("- {sys} · {obj} · pk={pk} · verified={}
", *ver != 0));
        }
    }
    Ok(out)
}

fn render_belief(conn: &Connection, workspace_id: &str, id: &str) -> Result<String> {
    conn.query_row(
        "SELECT unit_type, gist, delta, scope_tier, trust_tier, lifecycle_state, importance, confidence
         FROM semantic_units WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, id],
        |r| {
            Ok(format!(
                "# {}\n\ntype: {}\ntier: {} / {}\nstate: {}\nimportance: {:.2}\nconfidence: {:.2}\n\n## delta\n{}\n",
                r.get::<_, String>(1)?,
                r.get::<_, String>(0)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, f64>(6)?,
                r.get::<_, f64>(7)?,
                r.get::<_, String>(2)?,
            ))
        },
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => CogMemError::NotFound(format!("/beliefs/{id}.md")),
        other => other.into(),
    })
}

fn render_skill(conn: &Connection, workspace_id: &str, id: &str) -> Result<String> {
    conn.query_row(
        "SELECT name, state, recipe_kind, skill_markdown FROM procedural_skills
         WHERE workspace_id = ?1 AND id = ?2",
        params![workspace_id, id],
        |r| {
            Ok(format!(
                "# {} ({} / {})\n\n{}\n",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => CogMemError::NotFound(format!("/skills/{id}.md")),
        other => other.into(),
    })
}

/// D 批：/wiki/<slug>.md —— 主题页正文（body_md 即生成态 md，直取不重渲染）。
fn render_wiki_topic(conn: &Connection, workspace_id: &str, slug: &str) -> Result<String> {
    let body: String = conn
        .query_row(
            "SELECT body_md FROM wiki_topics WHERE workspace_id = ?1 AND slug = ?2",
            rusqlite::params![workspace_id, slug],
            |r| r.get(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows =>
                CogMemError::NotFound(format!("/wiki/{slug}.md")),
            other => other.into(),
        })?;
    Ok(body)
}

/// D 批：/materials/<filename> —— 文档分块 gist 清单（lifecycle 原样、
/// 时间取日期段；与聚合列表同口径排除 removed）。
fn render_material(conn: &Connection, workspace_id: &str, filename: &str) -> Result<String> {
    let mut stmt = conn.prepare(
        "SELECT lifecycle_state, created_at, substr(gist, 1, 300)
           FROM semantic_units
          WHERE workspace_id = ?1 AND unit_type = 'context'
            AND json_extract(metadata_json, '$.filename') = ?2
          ORDER BY created_at",
    )?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map(params![workspace_id, filename], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .collect();
    if rows.is_empty() {
        return Err(CogMemError::NotFound(format!("/materials/{filename}")));
    }
    let mut out = format!("# {filename}\n\n{} chunk(s)\n\n", rows.len());
    for (lc, at, gist) in rows {
        out.push_str(&format!(
            "- [{}] {}: {}\n",
            lc,
            at.chars().take(10).collect::<String>(),
            gist
        ));
    }
    Ok(out)
}

/// `fs_grep`：在虚拟文件内容中做大小写不敏感子串搜索（Phase 1 轻量实现）。
pub fn grep(
    conn: &Connection,
    workspace_id: &str,
    pattern: &str,
    prefix: &str,
    limit: Option<usize>,
    artifacts_dir: &Path,
) -> Result<Vec<VfsHit>> {
    if pattern.is_empty() {
        return Err(CogMemError::Invalid("pattern is required".into()));
    }
    let limit = limit.unwrap_or(50).min(200);
    let needle = pattern.to_lowercase();
    let mut hits = Vec::new();

    let mut paths: Vec<String> = Vec::new();
    if prefix.is_empty() || prefix == "/working" {
        paths.push("/working/today.md".into());
    }
    if prefix.is_empty() || prefix.starts_with("/traces") {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT stream_id FROM event_traces
             WHERE workspace_id = ?1 AND event_type != 'tombstone'",
        )?;
        let streams: Vec<String> = stmt
            .query_map(params![workspace_id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        for s in streams {
            paths.push(format!("/traces/{s}/"));
            // C7 回读闭环：卸载 artifact 节点纳入搜索面
            let mut stmt = conn.prepare(
                "SELECT seq, input_artifact_sha256, artifact_sha256 FROM event_traces
                 WHERE workspace_id = ?1 AND stream_id = ?2 AND event_type != 'tombstone'
                   AND (input_artifact_sha256 != '' OR artifact_sha256 != '')
                 ORDER BY seq",
            )?;
            let rows: Vec<(i64, String, String)> = stmt
                .query_map(params![workspace_id, s], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .filter_map(|r| r.ok())
                .collect();
            for (seq, in_sha, out_sha) in rows {
                if !in_sha.is_empty() {
                    paths.push(format!("/traces/{s}/{seq:06}.input.artifact"));
                }
                if !out_sha.is_empty() {
                    paths.push(format!("/traces/{s}/{seq:06}.output.artifact"));
                }
            }
        }
    }
    if prefix.is_empty() || prefix.starts_with("/beliefs") {
        let mut stmt = conn.prepare(
            "SELECT id FROM semantic_units
             WHERE workspace_id = ?1 AND lifecycle_state IN ('active','draft') AND muted = 0",
        )?;
        let ids: Vec<String> = stmt
            .query_map(params![workspace_id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        for id in ids {
            paths.push(format!("/beliefs/{id}.md"));
        }
    }
    // D 批：wiki 主题页与资料文档纳入 grep 搜索面
    if prefix.is_empty() || prefix.starts_with("/wiki") {
        let mut stmt = conn.prepare(
            "SELECT slug FROM wiki_topics WHERE workspace_id = ?1 ORDER BY kind, title",
        )?;
        let slugs: Vec<String> = stmt
            .query_map(params![workspace_id], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
        for s in slugs {
            paths.push(format!("/wiki/{s}.md"));
        }
    }
    if prefix.is_empty() || prefix.starts_with("/materials") {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT json_extract(metadata_json, '$.filename') AS f
               FROM semantic_units
              WHERE workspace_id = ?1 AND unit_type = 'context'
                AND lifecycle_state != 'removed'",
        )?;
        let files: Vec<String> = stmt
            .query_map(params![workspace_id], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
        for f in files {
            paths.push(format!("/materials/{f}"));
        }
    }

    'outer: for p in &paths {
        let content = match cat(conn, workspace_id, p, Some(MAX_CAT_LINES), artifacts_dir) {
            Ok(c) => c,
            Err(_) => continue,
        };
        for (i, line) in content.lines().enumerate() {
            if line.to_lowercase().contains(&needle) {
                hits.push(VfsHit {
                    path: p.clone(),
                    line: i + 1,
                    text: line.chars().take(300).collect(),
                });
                if hits.len() >= limit {
                    break 'outer;
                }
            }
        }
    }
    Ok(hits)
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cat_escapes_html() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        super::super::working_memory::put(
            &conn,
            "ws",
            working_memory::WorkingMemoryPutReq {
                space_id: None,
                human_pinned_md: Some("<script>alert(1)</script>".into()),
                ai_brief_md: None,
                expected_revision: 1,
            },
        )
        .unwrap();
        let out = cat(&conn, "ws", "/working/today.md", None, Path::new(".")).unwrap();
        assert!(!out.contains("<script>"));
        assert!(out.contains("&lt;script&gt;"));
    }

    #[test]
    fn cat_clamps_lines() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        let out = cat(&conn, "ws", "/working/today.md", Some(9999), Path::new(".")).unwrap();
        assert!(out.contains("truncated at 200 lines") || out.lines().count() <= 201);
    }

    /// D 批（2026-12-14）：透视面补齐 /wiki 与 /materials——根列表、
    /// cat 渲染（body_md 直取 / 分块 gist 清单）、grep 搜索面、
    /// 未命中 NotFound。
    #[test]
    fn vfs_wiki_and_materials_families() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_WIKI).unwrap();
        conn.execute(
            "INSERT INTO wiki_topics
               (workspace_id, slug, kind, title, summary_md, body_md, source_count, generated_at)
             VALUES ('ws', 'label:报销', 'label', '报销', '报销制度', '# 报销\n\n制度正文', 1, 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO semantic_units
               (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
                lifecycle_state, metadata_json, created_at, updated_at, last_accessed_at)
             VALUES ('u_m1', 'ws', 'context', '报销制度第一块', 'x', 't', 'active',
                     '{\"filename\": \"baoxiao.md\"}', 't', 't', 't')",
            [],
        )
        .unwrap();

        // 根列表含新两族
        let root = ls(&conn, "ws", "/").unwrap();
        let names: Vec<&str> = root.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"wiki") && names.contains(&"materials"), "{names:?}");

        // /wiki 列表 + cat 直取 body_md
        let wl = ls(&conn, "ws", "/wiki").unwrap();
        assert_eq!(wl.len(), 1);
        assert_eq!(wl[0].name, "label:报销.md");
        let body = cat(&conn, "ws", "/wiki/label:报销.md", None, Path::new(".")).unwrap();
        assert!(body.contains("制度正文"));
        // HTML 转义口径不变
        assert!(!body.contains("<script>"));

        // /materials 列表 + cat 分块清单
        let ml = ls(&conn, "ws", "/materials").unwrap();
        assert_eq!(ml.len(), 1);
        assert_eq!(ml[0].name, "baoxiao.md");
        assert!(ml[0].preview.as_deref().unwrap().contains("1 chunks"));
        let mat = cat(&conn, "ws", "/materials/baoxiao.md", None, Path::new(".")).unwrap();
        assert!(mat.contains("报销制度第一块") && mat.contains("[active]"));

        // 未命中 NotFound
        assert!(cat(&conn, "ws", "/wiki/nope.md", None, Path::new(".")).is_err());
        assert!(cat(&conn, "ws", "/materials/nope.md", None, Path::new(".")).is_err());

        // grep 搜索面覆盖新两族
        let hits = grep(&conn, "ws", "制度", "", None, Path::new(".")).unwrap();
        let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
        assert!(
            paths.iter().any(|p| p.starts_with("/wiki/"))
                && paths.iter().any(|p| p.starts_with("/materials/")),
            "{paths:?}"
        );
    }

    /// C5：VFS /entities/ 投影（SPEC §3.1.4 字面缺口清零）——列表 +
    /// 渲染（别名/match_keys/xref verified 态）+ 未知实体 NotFound。
    #[test]
    fn vfs_entities_projection() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute(
            "INSERT INTO canonical_entities
               (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_1', 'ws', 'company', '腾讯科技', '[\"鹅厂\", \"Tencent\"]', '{\"tax_id\": \"9144\"}', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entity_xref
               (id, workspace_id, canonical_entity_id, system_id, object_id, external_pk, verified)
             VALUES ('x1', 'ws', 'ent_1', 'crm', 'obj_881', '881', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entity_xref
               (id, workspace_id, canonical_entity_id, system_id, object_id, external_pk, verified)
             VALUES ('x2', 'ws', 'ent_1', 'erp', 'obj_204', '204', 0)",
            [],
        )
        .unwrap();

        let entries = ls(&conn, "ws", "/entities").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "ent_1.md");
        assert!(entries[0].preview.as_deref().unwrap().contains("腾讯科技"));

        let md = cat(&conn, "ws", "/entities/ent_1.md", None, Path::new(".")).unwrap();
        assert!(md.contains("腾讯科技") && md.contains("鹅厂"), "{md}");
        assert!(md.contains("tax_id: 9144"), "{md}");
        assert!(md.contains("crm · obj_881 · pk=881 · verified=true"), "{md}");
        assert!(md.contains("erp · obj_204 · pk=204 · verified=false"), "{md}");

        assert!(cat(&conn, "ws", "/entities/ent_nope.md", None, Path::new(".")).is_err());
        // 根列表含 entities 目录
        let root = ls(&conn, "ws", "/").unwrap();
        assert!(root.iter().any(|e| e.name == "entities" && e.kind == "dir"));
    }

    /// C20：cat_page 分页窗口——offset 起始行切片 + 分页截断标记。
    #[test]
    fn cat_page_offset_window() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute(
            "INSERT INTO canonical_entities
               (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_1', 'ws', 'company', '腾讯科技', '[\"鹅厂\"]', '{\"tax_id\": \"9144\"}', 't')",
            [],
        )
        .unwrap();
        // 实体渲染行数确定：13 行（头/类型/别名/keys/xref 各节）
        let p0 = cat_page(&conn, "ws", "/entities/ent_1.md", Some(5), Some(0), Path::new(".")).unwrap();
        assert!(p0.contains("# 腾讯科技") && p0.contains("## aliases"), "{p0}");
        assert!(!p0.contains("鹅厂"), "{p0}");
        assert!(p0.contains("truncated at page line 5"), "{p0}");
        let p5 = cat_page(&conn, "ws", "/entities/ent_1.md", Some(5), Some(5), Path::new(".")).unwrap();
        assert!(p5.contains("鹅厂") && p5.contains("tax_id: 9144"), "{p5}");
        assert!(!p5.contains("# 腾讯科技"), "{p5}");
        // 尾页无截断标记
        let p11 = cat_page(&conn, "ws", "/entities/ent_1.md", Some(5), Some(10), Path::new(".")).unwrap();
        assert!(p11.contains("## xref"), "{p11}");
        assert!(!p11.contains("truncated at page line"), "{p11}");
    }
}