//! 文档摄取（SPEC §3.1.2 / §4.2 `POST /v1/ingest/document`）。
//!
//! 解析（[`super::doc_parser`]）→ 写前脱敏（铁律 1）→ 分块落档
//! `semantic_units`：
//! - `unit_type='context'` + **`trust_tier='untrusted_corpus'`**：外部语料
//!   强制标不可信（PRD「外部来信强制标为不可信资料，防指令注入」），
//!   ContextPack 检索命中时原样透出该信任档；
//! - 幂等：`content_sha256` 相同即跳过（重复摄取零新增）；
//! - RYOW：投影事件推 Outbox，摄取返回即可检索。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;
use crate::store::projection::ProjectionEvent;
use crate::store::redact::{redact_text, sha256_hex};

use super::doc_parser::parse_document;

#[derive(Debug, Clone, Serialize)]
pub struct IngestReport {
    pub filename: String,
    pub chunks: usize,
    pub inserted: usize,
    pub skipped_duplicate: usize,
    pub unit_ids: Vec<String>,
}

/// 摄取一份文档。`bytes` 为原始文件内容。
pub fn ingest_document(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    bytes: &[u8],
    now: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<IngestReport> {
    let chunks = parse_document(filename, bytes)?;
    let mut inserted = 0usize;
    let mut skipped = 0usize;
    let mut unit_ids = Vec::new();

    for (i, chunk) in chunks.iter().enumerate() {
        // 写前脱敏（外部语料同样过 PII 闸门）
        let (text_red, hits) = redact_text(&chunk.text);
        let sha = sha256_hex(text_red.as_bytes());

        // 幂等：同内容已在库 → 跳过
        let dup: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM semantic_units
                 WHERE workspace_id = ?1 AND content_sha256 = ?2
                   AND lifecycle_state != 'removed'",
                params![workspace_id, sha],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if dup > 0 {
            skipped += 1;
            continue;
        }

        let id = format!("su_{}", ulid::Ulid::new());
        let gist = make_gist(&chunk.title, &text_red);
        let labels = serde_json::json!(["ingest", filename]).to_string();
        let metadata = serde_json::json!({
            "filename": filename,
            "chunk_title": chunk.title,
            "chunk_index": i,
            "untrusted": true,
            "redaction_hits": hits.hits,
        })
        .to_string();
        // delta 承载块全文：FTS 投影面 = gist+delta+labels（backup::rebuild 口径），
        // 而 gist 只有标题+首行 120 字符——没有 delta 文档就只有"每块首行"可搜。
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, delta, labels_json, metadata_json,
              importance, confidence, lifecycle_state, trust_tier, origin_uri, content_sha256,
              created_at, updated_at, last_accessed_at)
             VALUES (?1, ?2, 'context', ?3, ?4, ?5, ?6, 0.4, 0.5, 'active', 'untrusted_corpus',
                     ?7, ?8, ?9, ?9, ?9)",
            params![
                id,
                workspace_id,
                gist,
                text_red,
                labels,
                metadata,
                format!("ingest://{filename}#{i}"),
                sha,
                now,
            ],
        )?;
        outbox.push(ProjectionEvent::SemanticUpsert {
            workspace_id: workspace_id.to_string(),
            id: id.clone(),
            gist: gist.clone(),
            delta: text_red.clone(),
            labels_json: labels,
        });
        inserted += 1;
        unit_ids.push(id);
    }

    Ok(IngestReport {
        filename: filename.to_string(),
        chunks: chunks.len(),
        inserted,
        skipped_duplicate: skipped,
        unit_ids,
    })
}

/// gist = 标题 + 首行摘要（检索命中面）。
fn make_gist(title: &str, text: &str) -> String {
    let first_line = text.lines().next().unwrap_or("").trim();
    let head: String = first_line.chars().take(120).collect();
    if title.is_empty() || title == head {
        head
    } else {
        format!("{title}: {head}")
    }
}

/// base64 请求体解码后摄取（server 层入口复用）。
pub fn ingest_document_b64(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    content_b64: &str,
    now: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<IngestReport> {
    let bytes = crate::store::okf::base64_decode(content_b64)?;
    ingest_document(conn, workspace_id, filename, &bytes, now, outbox)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    #[test]
    fn ingest_md_is_searchable_untrusted_and_idempotent() {
        let mut c = conn();
        let md = "# 报销制度\n\n## 发票要求\n\n报销单必须附发票影像，金额超过一万元需部门总监签批。\n";
        let mut outbox = Vec::new();
        let rep = ingest_document(&mut c, "ws", "制度.md", md.as_bytes(), "t", &mut outbox).unwrap();
        assert!(rep.inserted >= 1);
        assert_eq!(rep.chunks, rep.inserted + rep.skipped_duplicate);
        assert_eq!(outbox.len(), rep.inserted);

        // RYOW：摄取返回即可检索
        use crate::store::projection::ProjectionEngine as _;
        crate::store::backup::ensure_search_table(&c).unwrap();
        for ev in &outbox {
            crate::store::projection::FtsProjection::new()
                .apply(&c, ev)
                .unwrap();
        }
        // 注：FTS5 unicode61 不做 CJK 分词 → 用真实词元（标题「发票要求」）查询
        let hits = crate::store::backup::search(&c, "ws", "发票要求", None).unwrap();
        assert!(!hits.is_empty(), "ingested corpus must be searchable");
        assert_eq!(hits[0].trust_tier, "untrusted_corpus");

        // 幂等：重复摄取零新增
        let rep2 = ingest_document(&mut c, "ws", "制度.md", md.as_bytes(), "t", &mut outbox).unwrap();
        assert_eq!(rep2.inserted, 0);
        assert_eq!(rep2.skipped_duplicate, rep.chunks);
    }

    /// 全文可搜性：关键词在块的非首行段落也必须命中（delta 承载块全文；
    /// gist 只有标题+首行 120 字符，历史行为下中段内容全部不可搜）。
    #[test]
    fn mid_chunk_text_is_searchable() {
        let mut c = conn();
        let md = "# 制度\n\n## 第一章\n\n开头一句只是引子。\n\n中间段出现关键词 螺旋藻 密度计。\n";
        let mut outbox = Vec::new();
        let rep = ingest_document(&mut c, "ws", "制度.md", md.as_bytes(), "t", &mut outbox).unwrap();
        assert!(rep.inserted >= 1);
        // delta 落库全文
        let delta_len: i64 = c
            .query_row(
                "SELECT MAX(LENGTH(delta)) FROM semantic_units WHERE unit_type='context'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(delta_len > 0, "chunk full text must persist in delta");
        use crate::store::projection::ProjectionEngine as _;
        crate::store::backup::ensure_search_table(&c).unwrap();
        for ev in &outbox {
            crate::store::projection::FtsProjection::new()
                .apply(&c, ev)
                .unwrap();
        }
        let hits = crate::store::backup::search(&c, "ws", "螺旋藻", None).unwrap();
        assert!(!hits.is_empty(), "mid-chunk keyword must be searchable");
    }

    #[test]
    fn ingested_text_is_redacted() {
        let mut c = conn();
        let md = "# 敏感\n\n客户银行卡 6222 0202 0000 1234 567 请记录。\n";
        let mut outbox = Vec::new();
        ingest_document(&mut c, "ws", "s.md", md.as_bytes(), "t", &mut outbox).unwrap();
        let gist: String = c
            .query_row("SELECT gist FROM semantic_units", [], |r| r.get(0))
            .unwrap();
        assert!(!gist.contains("6222 0202"), "PII must be redacted before storage: {gist}");
    }
}