//! 本地 AI 工具会话 watcher（P3）：适配器注册表 + 增量扫描（内容哈希去重）。
//!
//! - 适配器为函数指针表（host + 扫描根 + parse + detect），新增宿主向
//!   [`default_registry`] 追加一项即可；当前内置 Claude Code 与 Codex；
//! - 扫描根支持环境变量覆盖（`COGMEM_CLAUDE_PROJECTS_DIR` /
//!   `COGMEM_CODEX_SESSIONS_DIR`），供测试与特殊目录布局；
//! - 增量口径：文件内容 sha256 与 threads 表 (host, path) 锚点比对，
//!   未变跳过；变化/新增经 Writer Actor 导入（单写者铁律）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::store::db::Engine;
use crate::store::redact::sha256_hex;
use crate::store::threads::{self, ImportInput, ParsedMessage, ParsedSession};
use crate::textshape::is_machine_shaped;

/// 一条宿主适配器（函数指针无捕获；新增宿主追加注册项）。
pub struct HostAdapter {
    pub host: &'static str,
    /// 扫描根目录（注册表构造时计算）。
    pub roots: Vec<PathBuf>,
    pub parse: fn(&Path, &str) -> Result<ParsedSession>,
    pub detect: fn(&Path) -> bool,
}

/// 一次扫描报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub scanned: usize,
    pub imported: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub errors: Vec<String>,
    pub at: String,
}

fn profile_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn env_root(var: &str, fallback_rel: &str) -> Vec<PathBuf> {
    if let Ok(v) = std::env::var(var) {
        if !v.is_empty() {
            return vec![PathBuf::from(v)];
        }
    }
    profile_dir().map(|p| vec![p.join(fallback_rel)]).unwrap_or_default()
}

/// 内置适配器注册表：Claude Code 项目 jsonl 与 Codex rollout jsonl。
pub fn default_registry() -> Vec<HostAdapter> {
    vec![
        HostAdapter {
            host: "claude-code",
            roots: env_root("COGMEM_CLAUDE_PROJECTS_DIR", ".claude/projects"),
            parse: parse_claude_code,
            detect: |p| has_pair(p, ".claude", "projects"),
        },
        HostAdapter {
            host: "codex",
            roots: env_root("COGMEM_CODEX_SESSIONS_DIR", ".codex/sessions"),
            parse: parse_codex,
            detect: |p| has_pair(p, ".codex", "sessions"),
        },
    ]
}

/// 路径中是否连续出现 `a/b` 两级目录名。
fn has_pair(path: &Path, a: &str, b: &str) -> bool {
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(String::from))
        .collect();
    comps.windows(2).any(|w| w[0] == a && w[1] == b)
}

/// 递归收集 `.jsonl` 文件（深度上限 8，排序保证扫描顺序确定）。
fn walk_jsonl(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_jsonl(&path, depth + 1, out);
        } else if path
            .extension()
            .map(|e| e.eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
    out.sort();
}

/// 一次增量扫描：锚点比对 → 解析变化文件 → 经 Writer Actor 导入。
pub fn scan_once(engine: &Engine, registry: &[HostAdapter]) -> Result<ScanReport> {
    let ws = engine.default_workspace();
    let mut anchors: HashMap<(String, String), String> = HashMap::new();
    {
        let conn = engine.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT source_host, source_path, content_sha256 FROM threads
              WHERE workspace_id = ?1 AND source_path != ''",
        )?;
        let rows = stmt
            .query_map(params![ws], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (h, p, s) in rows {
            anchors.insert((h, p), s);
        }
    }

    let mut report = ScanReport {
        scanned: 0,
        imported: 0,
        updated: 0,
        unchanged: 0,
        errors: Vec::new(),
        at: crate::store::actor::now_rfc3339(),
    };

    for ad in registry {
        for root in &ad.roots {
            let mut files = Vec::new();
            walk_jsonl(root, 0, &mut files);
            for file in files {
                report.scanned += 1;
                let path_str = file.to_string_lossy().into_owned();
                let content = match std::fs::read_to_string(&file) {
                    Ok(c) => c,
                    Err(e) => {
                        report.errors.push(format!("{}: {e}", file.display()));
                        continue;
                    }
                };
                let hash = sha256_hex(content.as_bytes());
                if anchors
                    .get(&(ad.host.to_string(), path_str.clone()))
                    .map(|s| *s == hash)
                    .unwrap_or(false)
                {
                    report.unchanged += 1;
                    continue;
                }
                let parsed = match (ad.parse)(&file, &content) {
                    Ok(p) => p,
                    Err(e) => {
                        report.errors.push(format!("{}: {e}", file.display()));
                        continue;
                    }
                };
                let input = ImportInput {
                    host: ad.host.to_string(),
                    session_id: parsed.session_id,
                    source_path: path_str.clone(),
                    content_sha256: hash,
                    title: parsed.title,
                    project: parsed.project,
                    first_at: parsed.first_at,
                    last_at: parsed.last_at,
                    messages: parsed.messages,
                };
                let ws_in = ws.clone();
                let res = engine.writer().write_json(move |conn| {
                    let rep = threads::import_session(conn, &ws_in, &input)?;
                    serde_json::to_value(rep).map_err(Into::into)
                });
                match res {
                    Ok(v) => {
                        let rep: threads::ImportReport = serde_json::from_value(v)?;
                        match rep.status.as_str() {
                            "imported" => report.imported += 1,
                            "updated" => report.updated += 1,
                            _ => report.unchanged += 1,
                        }
                    }
                    Err(e) => report.errors.push(format!("{}: {e}", file.display())),
                }
            }
        }
    }
    Ok(report)
}

/// 从消息 content（字符串或块数组）提取文本块。
fn extract_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn parent_name(path: &Path) -> String {
    path.parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Claude Code：`~/.claude/projects/<slug>/<session>.jsonl`。
/// 仅取 user/assistant 消息行的文本块；summary 行作标题候选；
/// queue-operation 等非消息行跳过。
pub fn parse_claude_code(path: &Path, content: &str) -> Result<ParsedSession> {
    let stem = file_stem(path);
    let mut session_id = String::new();
    let mut summary_title: Option<String> = None;
    let mut first_user: Option<String> = None;
    let mut messages: Vec<ParsedMessage> = Vec::new();
    let mut first_at = String::new();
    let mut last_at = String::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if session_id.is_empty() {
            session_id = v
                .get("sessionId")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
        }
        let ts = v.get("timestamp").and_then(|t| t.as_str()).unwrap_or("");
        match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "summary" => {
                let sum = v.get("summary").and_then(|s| s.as_str()).unwrap_or("");
                if summary_title.is_none() && !is_machine_shaped(sum) {
                    summary_title = Some(sum.to_string());
                }
            }
            "user" | "assistant" => {
                let role = v
                    .get("message")
                    .and_then(|m| m.get("role"))
                    .and_then(|r| r.as_str())
                    .unwrap_or("")
                    .to_string();
                let text = extract_text(v.get("message").and_then(|m| m.get("content")));
                if text.trim().is_empty() {
                    continue;
                }
                // 机器形态首条（environment_context/续会话样板等）不作标题候选
                if role == "user" && first_user.is_none() && !is_machine_shaped(&text) {
                    first_user = Some(text.clone());
                }
                if first_at.is_empty() {
                    first_at = ts.to_string();
                }
                if ts > last_at.as_str() {
                    last_at = ts.to_string();
                }
                messages.push(ParsedMessage {
                    role,
                    content: text,
                    created_at: ts.to_string(),
                });
            }
            _ => {}
        }
    }

    if session_id.is_empty() {
        session_id = stem.clone();
    }
    let title = summary_title
        .or(first_user)
        .map(|t| t.chars().take(80).collect())
        .unwrap_or(stem);
    if first_at.is_empty() {
        first_at = last_at.clone();
    }
    Ok(ParsedSession {
        session_id,
        title,
        project: parent_name(path),
        first_at,
        last_at,
        messages,
    })
}

/// Codex：`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`。
/// session_meta 取 id/cwd；仅取 response_item 的 message 行；
/// event_msg 与 response_item 重复，跳过。
pub fn parse_codex(path: &Path, content: &str) -> Result<ParsedSession> {
    let stem = file_stem(path);
    let mut session_id = String::new();
    let mut project = String::new();
    let mut first_user: Option<String> = None;
    let mut messages: Vec<ParsedMessage> = Vec::new();
    let mut first_at = String::new();
    let mut last_at = String::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let ts = v.get("timestamp").and_then(|t| t.as_str()).unwrap_or("");
        match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "session_meta" => {
                let p = v.get("payload");
                session_id = p
                    .and_then(|p| p.get("id"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                project = p
                    .and_then(|p| p.get("cwd"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                if first_at.is_empty() {
                    first_at = p
                        .and_then(|p| p.get("timestamp"))
                        .and_then(|s| s.as_str())
                        .unwrap_or(ts)
                        .to_string();
                }
            }
            "response_item" => {
                let p = v.get("payload");
                if p.and_then(|p| p.get("type")).and_then(|t| t.as_str()) != Some("message") {
                    continue;
                }
                let role = p
                    .and_then(|p| p.get("role"))
                    .and_then(|r| r.as_str())
                    .unwrap_or("")
                    .to_string();
                let text = extract_text(p.and_then(|p| p.get("content")));
                if text.trim().is_empty() {
                    continue;
                }
                // 机器形态首条（environment_context/续会话样板等）不作标题候选
                if role == "user" && first_user.is_none() && !is_machine_shaped(&text) {
                    first_user = Some(text.clone());
                }
                if first_at.is_empty() {
                    first_at = ts.to_string();
                }
                if ts > last_at.as_str() {
                    last_at = ts.to_string();
                }
                messages.push(ParsedMessage {
                    role,
                    content: text,
                    created_at: ts.to_string(),
                });
            }
            _ => {}
        }
    }

    if session_id.is_empty() {
        session_id = stem.clone();
    }
    let title = first_user
        .map(|t| t.chars().take(80).collect())
        .unwrap_or(stem);
    if first_at.is_empty() {
        first_at = last_at.clone();
    }
    Ok(ParsedSession {
        session_id,
        title,
        project,
        first_at,
        last_at,
        messages,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn title_skips_machine_shaped_first_user() {
        let path = std::path::Path::new("/x/.claude/projects/demo/sess1.jsonl");
        let content = concat!(
            r#"{"sessionId":"s1","type":"user","timestamp":"t1","message":{"role":"user","content":"<environment_context>
  <cwd>E:\proj</cwd>
</environment_context>"}}"#,
            "
",
            r#"{"sessionId":"s1","type":"user","timestamp":"t2","message":{"role":"user","content":"帮我看看这个项目"}}"#,
        );
        let parsed = parse_claude_code(path, content).unwrap();
        assert_eq!(parsed.title, "帮我看看这个项目");
    }

    use super::*;

    fn claude_fixture(lines: usize, tag: &str) -> String {
        let mut out = String::new();
        out.push_str(
            r#"{"type":"queue-operation","operation":"enqueue","timestamp":"2026-12-01T10:00:00.000Z"}"#,
        );
        out.push('\n');
        for i in 0..lines {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            out.push_str(
                &serde_json::json!({
                    "type": role,
                    "timestamp": format!("2026-12-01T10:{:02}:00.000Z", i),
                    "sessionId": format!("sess-{tag}"),
                    "message": { "role": role, "content": format!("{tag} msg {i}") }
                })
                .to_string(),
            );
            out.push('\n');
        }
        out
    }

    #[test]
    fn scan_incremental_dedup() {
        let dir = std::env::temp_dir().join(format!("cogmem-watcher-{}", ulid::Ulid::new()));
        let root = dir.join("projects").join("demo-proj");
        std::fs::create_dir_all(&root).unwrap();
        let f1 = root.join("sess-1.jsonl");
        let f2 = root.join("sess-2.jsonl");
        std::fs::write(&f1, claude_fixture(3, "one")).unwrap();
        std::fs::write(&f2, claude_fixture(2, "two")).unwrap();

        let engine = Engine::open(&dir).unwrap();
        let registry = vec![HostAdapter {
            host: "claude-code",
            roots: vec![root.clone()],
            parse: parse_claude_code,
            detect: |p| has_pair(p, ".claude", "projects"),
        }];

        let rep = scan_once(&engine, &registry).unwrap();
        assert_eq!(rep.scanned, 2);
        assert_eq!(rep.imported, 2);
        assert!(rep.errors.is_empty());

        // 二次扫描：锚点哈希未变 → 全部 unchanged
        let rep = scan_once(&engine, &registry).unwrap();
        assert_eq!(rep.unchanged, 2);
        assert_eq!(rep.imported, 0);
        assert_eq!(rep.updated, 0);

        // 追加一行 → 仅该文件 updated
        std::fs::write(&f1, claude_fixture(4, "one")).unwrap();
        let rep = scan_once(&engine, &registry).unwrap();
        assert_eq!(rep.updated, 1);
        assert_eq!(rep.unchanged, 1);
        assert_eq!(rep.imported, 0);

        drop(engine);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parses_claude_code_layout() {
        let dir = std::env::temp_dir().join(format!("cogmem-parse-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("E--memory").join("sess-9.jsonl");
        std::fs::create_dir_all(dir.join("E--memory")).unwrap();
        let mut content = claude_fixture(2, "nine");
        content.insert_str(
            0,
            "{\"type\":\"summary\",\"summary\":\"报销单审批\",\"leafUuid\":\"x\"}\n",
        );
        std::fs::write(&path, &content).unwrap();

        let s = parse_claude_code(&path, &content).unwrap();
        assert_eq!(s.session_id, "sess-nine");
        assert_eq!(s.title, "报销单审批");
        assert_eq!(s.project, "E--memory");
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.messages[0].role, "user");
        assert!(s.messages[0].content.contains("nine msg 0"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parses_codex_layout() {
        let content = [
            serde_json::json!({
                "timestamp": "2026-03-08T13:51:29.477Z",
                "type": "session_meta",
                "payload": {"id": "019ccdb7-x", "cwd": "E:\\Download", "timestamp": "2026-03-08T13:50:59.113Z"}
            })
            .to_string(),
            serde_json::json!({
                "timestamp": "2026-03-08T13:51:30.000Z",
                "type": "response_item",
                "payload": {"type": "message", "role": "user",
                            "content": [{"type": "input_text", "text": "codex hello"}]}
            })
            .to_string(),
            serde_json::json!({
                "timestamp": "2026-03-08T13:51:31.000Z",
                "type": "response_item",
                "payload": {"type": "function_call", "name": "shell"}
            })
            .to_string(),
            serde_json::json!({
                "timestamp": "2026-03-08T13:51:32.000Z",
                "type": "event_msg",
                "payload": {"type": "agent_message", "message": "dup of response_item"}
            })
            .to_string(),
        ]
        .join("\n");

        let dir = std::env::temp_dir().join(format!("cogmem-codex-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-x.jsonl");
        std::fs::write(&path, &content).unwrap();

        let s = parse_codex(&path, &content).unwrap();
        assert_eq!(s.session_id, "019ccdb7-x");
        assert_eq!(s.project, "E:\\Download");
        assert_eq!(s.title, "codex hello");
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].role, "user");
        std::fs::remove_dir_all(&dir).ok();
    }
}