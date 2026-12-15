//! 文档摄取（SPEC §3.1.2 / §4.2 `POST /v1/ingest/document`）。
//!
//! 解析（[`super::doc_parser`]）→ 写前脱敏（铁律 1）→ 分块落档
//! `semantic_units`：
//! - `unit_type='context'` + **`trust_tier='untrusted_corpus'`**：外部语料
//!   强制标不可信（PRD「外部来信强制标为不可信资料，防指令注入」），
//!   ContextPack 检索命中时原样透出该信任档；
//! - 幂等：`content_sha256` 相同即跳过（重复摄取零新增）；
//! - RYOW：投影事件推 Outbox，摄取返回即可检索。

use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{CogMemError, Result};
use crate::store::projection::ProjectionEvent;
use crate::store::redact::{redact_text, sha256_hex};

use super::doc_parser::{parse_document, DocChunk};

#[derive(Debug, Clone, Serialize)]
pub struct IngestReport {
    pub filename: String,
    pub chunks: usize,
    pub inserted: usize,
    pub skipped_duplicate: usize,
    pub unit_ids: Vec<String>,
}

/// 文档级治理元数据（PRD P0「文档分级导入」：生效期与废止替代关系）。
/// serde：视觉任务续跑需把 DocMeta 快照进 vision_tasks.meta_json 再还原。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DocMeta {
    /// 生效起点（ISO-8601；None = 立即生效）
    pub effective_from: Option<String>,
    /// 生效终点（ISO-8601；None = 长期有效；过期在检索期屏蔽）
    pub effective_to: Option<String>,
    /// 废止替代的旧文档（id 或 filename → 旧文档 status='superseded'）
    pub supersedes: Option<String>,
    /// 摄取来源：'local' | 'parser-service' | 'vlm'
    pub origin: Option<String>,
    /// 源文件路径（2026-12-15 原文链接功能）：原文不入库（铁律 1 脱敏），
    /// 只登记路径，「打开原文」经 daemon ShellExecute 打开。CLI ingest 自动
    /// 携带绝对路径；控制台上传拿不到路径（浏览器安全模型）→ 手动补录。
    /// `#[serde(default)]`：视觉任务 meta_json 旧快照（无此字段）可还原。
    #[serde(default)]
    pub source_path: Option<String>,
}

/// 摄取一份文档（无治理元数据）。`bytes` 为原始文件内容。
pub fn ingest_document(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    bytes: &[u8],
    now: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<IngestReport> {
    ingest_document_with_meta(conn, workspace_id, filename, bytes, now, outbox, None)
}

/// 摄取一份文档（带治理元数据）。注册表先行：废止替代旧文档、
/// upsert 本文档行；chunk 的 metadata 携带 document_id 供检索期屏蔽。
pub fn ingest_document_with_meta(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    bytes: &[u8],
    now: &str,
    outbox: &mut Vec<ProjectionEvent>,
    meta: Option<&DocMeta>,
) -> Result<IngestReport> {
    let chunks = parse_document(filename, bytes)?;
    // 重复语料闸门（2026-12-11 真案：整页平铺水印被解析器与正文交错抽出，
    // 标题行塌缩到同一短词组 → 22 块重复垃圾入档）。整篇清晰拒绝而非静默
    // 丢块：治理可见、操作者据此决定重导源（铁律 8 同律）。
    if is_repetitive_corpus(&chunks) {
        return Err(CogMemError::Invalid(format!(
            "repetitive corpus: {} sections parsed but titles collapse onto a repeated short phrase (watermark/banner artifact in source); re-export without tiled banners/watermarks",
            chunks.len()
        )));
    }
    let doc_id = upsert_document_registry(conn, workspace_id, filename, now, meta)?;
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
            "document_id": doc_id,
            // L1 认识论归因：文档块 = 不可信语料入档
            "epistemics": { "speaker": "document", "adoption": "ingested",
                             "basis": { "document_id": doc_id } },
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

/// 文档注册表 upsert（每次摄取都登记，保证 list/屏蔽口径统一）：
/// - `supersedes` 命中旧文档（id 或 filename）→ 旧文档 status='superseded'；
/// - 本文档行按 (workspace, filename) 唯一 upsert，status 回到 'active'；
/// - 生效期比较在检索查询期惰性执行（009 迁移注释）。
fn upsert_document_registry(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    now: &str,
    meta: Option<&DocMeta>,
) -> Result<String> {
    if let Some(m) = meta {
        if let Some(sup) = m
            .supersedes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            conn.execute(
                "UPDATE ingested_documents SET status = 'superseded', updated_at = ?3
                  WHERE workspace_id = ?1 AND status = 'active' AND (id = ?2 OR filename = ?2)",
                params![workspace_id, sup, now],
            )?;
        }
    }
    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM ingested_documents WHERE workspace_id = ?1 AND filename = ?2",
            params![workspace_id, filename],
            |r| r.get(0),
        )
        .ok();
    // 同 filename 重摄取复用原 id（chunk 关联不漂移）
    let doc_id = existing.unwrap_or_else(|| format!("doc_{}", ulid::Ulid::new()));
    let (from, to, sup, origin, src) = match meta {
        Some(m) => (
            m.effective_from.clone(),
            m.effective_to.clone(),
            m.supersedes.clone(),
            m.origin.clone().unwrap_or_else(|| "local".into()),
            m.source_path.clone(),
        ),
        None => (None, None, None, "local".to_string(), None),
    };
    conn.execute(
        "INSERT INTO ingested_documents
           (id, workspace_id, filename, status, effective_from, effective_to,
            supersedes_id, origin, source_path, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'active', ?4, ?5, ?6, ?7, ?8, ?9, ?9)
         ON CONFLICT(workspace_id, filename) DO UPDATE SET
           status = 'active',
           effective_from = excluded.effective_from,
           effective_to = excluded.effective_to,
           supersedes_id = excluded.supersedes_id,
           origin = excluded.origin,
           source_path = COALESCE(excluded.source_path, ingested_documents.source_path),
           updated_at = excluded.updated_at",
        params![doc_id, workspace_id, filename, from, to, sup, origin, src, now],
    )?;
    Ok(doc_id)
}

/// 重复语料判定（闸门单一真相）：≥3 块 且 ≥30% 块共用同一标题 且 该标题
/// ≥6 字符 且 该标题在「标题+正文」重构源中出现 ≥3 次。四信号共同指向
/// 一类产物：平铺水印/重复横幅被解析器当正文抽出（标题行重复 + 词组渗入
/// 正文）。确定性、零 LLM、无随机（与底座铁律一致）。
///
/// 边界（如实记录）：≥30% 节共用同一 ≥6 字符标题的文档即使正文合法也
/// 会被拒绝——拒绝是可见错误而非静默丢失，操作者据此判断；单块退化的
/// 文档不覆盖（无逐节标题信号可依据）。
fn is_repetitive_corpus(chunks: &[DocChunk]) -> bool {
    if chunks.len() < 3 {
        return false;
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for c in chunks {
        *counts.entry(c.title.as_str()).or_insert(0) += 1;
    }
    let Some((top, n)) = counts.into_iter().max_by_key(|(_, n)| *n) else {
        return false;
    };
    if n * 10 < chunks.len() * 3 || top.chars().count() < 6 {
        return false;
    }
    let source: String = chunks
        .iter()
        .map(|c| format!("{}\n{}\n", c.title, c.text))
        .collect();
    source.matches(top).count() >= 3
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
    ingest_document_b64_with_meta(conn, workspace_id, filename, content_b64, now, outbox, None)
}

/// base64 请求体解码后摄取（带治理元数据；Writer Actor 入口）。
pub fn ingest_document_b64_with_meta(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    content_b64: &str,
    now: &str,
    outbox: &mut Vec<ProjectionEvent>,
    meta: Option<&DocMeta>,
) -> Result<IngestReport> {
    let bytes = crate::store::okf::base64_decode(content_b64)?;
    ingest_document_with_meta(conn, workspace_id, filename, &bytes, now, outbox, meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_DOC_SOURCE_PATH).unwrap();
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
        // 溯源必须结构化透出，不能依赖 snippet 截断碰运气（回归：溯源曾只以
        // labels 文本混在正文里，snippet 窗口切掉后调用方无从知道出处）
        assert_eq!(
            hits[0].source.as_deref(),
            Some("制度.md"),
            "ingested hit must carry its source document"
        );

        // 幂等：重复摄取零新增
        let rep2 = ingest_document(&mut c, "ws", "制度.md", md.as_bytes(), "t", &mut outbox).unwrap();
        assert_eq!(rep2.inserted, 0);
        assert_eq!(rep2.skipped_duplicate, rep.chunks);
    }

    /// 回归：溯源标签不得进 FTS 投影面。文件名里的词元若不在正文中，
    /// 就不该因为 labels 被拼进正文而命中——否则 BM25 在奖励「文件名匹配」
    /// 而非内容相关性，且溯源会污染 snippet。溯源改由 SearchHit::source 透出。
    #[test]
    fn source_label_does_not_pollute_fts_matching() {
        let mut c = conn();

        // 文件名含 ZEBRALIBRARY，正文完全不含该词元
        let md = "# 报销要求\n\n报销单必须附发票影像。\n";
        let mut outbox = Vec::new();
        let rep = ingest_document(&mut c, "ws", "ZEBRALIBRARY.md", md.as_bytes(), "t", &mut outbox)
            .unwrap();
        assert!(rep.inserted >= 1);

        use crate::store::projection::ProjectionEngine as _;
        crate::store::backup::ensure_search_table(&c).unwrap();
        for ev in &outbox {
            crate::store::projection::FtsProjection::new()
                .apply(&c, ev)
                .unwrap();
        }

        let by_label = crate::store::backup::search(&c, "ws", "ZEBRALIBRARY", None).unwrap();
        assert!(
            by_label.is_empty(),
            "filename token must not match via the source label; got {} hits",
            by_label.len()
        );

        // 正文词元照常可检，且溯源仍结构化可得
        let by_content = crate::store::backup::search(&c, "ws", "发票影像", None).unwrap();
        assert!(!by_content.is_empty(), "body token must still match");
        assert_eq!(by_content[0].source.as_deref(), Some("ZEBRALIBRARY.md"));
    }

    /// A5 文档分级导入：废止替代（supersedes）与生效期（惰性过期）在检索期屏蔽；
    /// 无日期文档不受影响。
    #[test]
    fn document_supersede_and_effective_window_filter_search() {
        let mut c = conn();
        let mut outbox = Vec::new();
        crate::store::backup::ensure_search_table(&c).unwrap();
        use crate::store::projection::ProjectionEngine as _;
        let apply = |c: &Connection, outbox: &Vec<ProjectionEvent>| {
            for ev in outbox {
                crate::store::projection::FtsProjection::new().apply(c, ev).unwrap();
            }
        };

        // A：无日期 → 可见
        let a = "# 甲制度\n\n## 总则\n\n甲规则关键词是甲规则甲。\n";
        ingest_document(&mut c, "ws", "a.md", a.as_bytes(), "t", &mut outbox).unwrap();
        apply(&c, &outbox);
        assert!(!crate::store::backup::search(&c, "ws", "甲规则", None).unwrap().is_empty());

        // B 废止替代 A → A 屏蔽、B 可见
        let b = "# 乙制度\n\n## 总则\n\n乙规则关键词是乙规则乙。\n";
        let meta_b = DocMeta {
            supersedes: Some("a.md".into()),
            ..Default::default()
        };
        ingest_document_with_meta(&mut c, "ws", "b.md", b.as_bytes(), "t", &mut outbox, Some(&meta_b))
            .unwrap();
        apply(&c, &outbox);
        assert!(
            crate::store::backup::search(&c, "ws", "甲规则", None).unwrap().is_empty(),
            "superseded document must be blocked"
        );
        assert!(!crate::store::backup::search(&c, "ws", "乙规则", None).unwrap().is_empty());

        // C：已过期（effective_to 在过去）→ 屏蔽
        let cc = "# 丙制度\n\n## 总则\n\n丙规则关键词是丙规则丙。\n";
        let meta_c = DocMeta {
            effective_from: Some("2020-01-01T00:00:00Z".into()),
            effective_to: Some("2024-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        ingest_document_with_meta(&mut c, "ws", "c.md", cc.as_bytes(), "t", &mut outbox, Some(&meta_c))
            .unwrap();
        apply(&c, &outbox);
        assert!(
            crate::store::backup::search(&c, "ws", "丙规则", None).unwrap().is_empty(),
            "expired document must be blocked"
        );

        // D：未生效（effective_from 在未来）→ 屏蔽
        let d = "# 丁制度\n\n## 总则\n\n丁规则关键词是丁规则丁。\n";
        let meta_d = DocMeta {
            effective_from: Some("2030-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        ingest_document_with_meta(&mut c, "ws", "d.md", d.as_bytes(), "t", &mut outbox, Some(&meta_d))
            .unwrap();
        apply(&c, &outbox);
        assert!(
            crate::store::backup::search(&c, "ws", "丁规则", None).unwrap().is_empty(),
            "not-yet-effective document must be blocked"
        );

        // 注册表状态：a 被显式 supersede；过期/未生效行仍 active（查询期判定，惰性）
        let st: Vec<(String, String)> = {
            let mut s = c
                .prepare("SELECT filename, status FROM ingested_documents WHERE workspace_id='ws' ORDER BY filename")
                .unwrap();
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<std::result::Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            st,
            vec![
                ("a.md".to_string(), "superseded".to_string()),
                ("b.md".to_string(), "active".to_string()),
                ("c.md".to_string(), "active".to_string()),
                ("d.md".to_string(), "active".to_string()),
            ]
        );
    }

    /// 迁移韧性：注册表行缺失（009 前导出包恢复/历史数据）时旧文档块
    /// 不得被检索屏蔽——过滤是宽容口径（仅注册行明示屏蔽才拦）。
    #[test]
    fn missing_registry_row_does_not_block_search() {
        let mut c = conn();
        let mut outbox = Vec::new();
        crate::store::backup::ensure_search_table(&c).unwrap();
        use crate::store::projection::ProjectionEngine as _;
        let md = "# Epsilon\n\nepsilon keyword epsilonkey\n";
        ingest_document(&mut c, "ws", "e.md", md.as_bytes(), "t", &mut outbox).unwrap();
        for ev in &outbox {
            crate::store::projection::FtsProjection::new().apply(&c, ev).unwrap();
        }
        assert!(!crate::store::backup::search(&c, "ws", "epsilonkey", None).unwrap().is_empty());
        // 模拟导出恢复后注册表行丢失
        c.execute("DELETE FROM ingested_documents WHERE workspace_id='ws'", [])
            .unwrap();
        let hits = crate::store::backup::search(&c, "ws", "epsilonkey", None).unwrap();
        assert!(
            !hits.is_empty(),
            "chunks must stay visible when registry row is missing"
        );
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

    /// 水印/横幅产物（2026-12-11 真案形态）：平铺词组渗入正文、标题行塌缩
    /// 到同一短词组 → 整篇清晰拒绝，零注册、零落块、零事件。
    #[test]
    fn watermarked_banner_corpus_is_rejected() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let banner = "卷屋科技 五十倍";
        let mut md = String::new();
        for i in 0..6 {
            md.push_str(&format!(
                "## {banner}\n设计{i}卷屋科技 五十倍测试{i}倍卷屋科技 五十倍反馈{i}滞后卷屋科技\n"
            ));
        }
        let e = ingest_document(&mut c, "ws", "deck.md", md.as_bytes(), "t", &mut outbox)
            .expect_err("banner corpus must be rejected");
        assert!(e.to_string().contains("repetitive corpus"), "{e}");
        assert!(outbox.is_empty());
        let units: i64 = c
            .query_row("SELECT COUNT(*) FROM semantic_units", [], |r| r.get(0))
            .unwrap();
        assert_eq!(units, 0);
        let docs: i64 = c
            .query_row("SELECT COUNT(*) FROM ingested_documents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(docs, 0, "rejected doc must not register");
    }

    /// 对照：标题各异的多节文档不受闸门影响（闸门只命中标题塌缩形态）。
    #[test]
    fn diverse_title_sections_still_ingest() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let md = "# 制度\n\n## 总则\n\n甲规则关键词甲。\n\n## 报销\n\n报销单须附发票影像。\n\n## 红线\n\n采购关键字触发预检人类兜底。\n";
        let rep = ingest_document(&mut c, "ws", "d.md", md.as_bytes(), "t", &mut outbox).unwrap();
        assert!(rep.inserted >= 3, "{:?}", rep);
        assert_eq!(rep.skipped_duplicate + rep.inserted, rep.chunks);
    }

    /// 边界：仅 2 块同标题（<3）不触发闸门——短文档无逐节信号依据。
    #[test]
    fn two_same_title_chunks_not_gated() {
        let mut c = conn();
        let mut outbox = Vec::new();
        let md = "## 卷屋科技 五十倍说明\n\n第一段内容卷屋科技 五十倍卷屋科技 五十倍。\n\n## 卷屋科技 五十倍说明\n\n第二段内容卷屋科技 五十倍卷屋科技 五十倍。\n";
        let rep = ingest_document(&mut c, "ws", "s.md", md.as_bytes(), "t", &mut outbox).unwrap();
        assert_eq!(rep.inserted, 2, "{:?}", rep);
    }

    /// 源路径登记（2026-12-15 原文链接功能）：摄取携带 source_path → 注册表
    /// 落列；重摄取不带路径 → COALESCE 保旧值（已登记路径不因重导丢失）；
    /// 带新路径 → 更新。
    #[test]
    fn source_path_is_registered_and_preserved_on_reingest() {
        let mut c = conn();
        let md = "# 源路径\n\n源路径关键词 srctp 正文。\n";
        let mut outbox = Vec::new();
        let meta = DocMeta {
            source_path: Some("D:\\docs\\srctp.md".into()),
            ..Default::default()
        };
        ingest_document_with_meta(&mut c, "ws", "srctp.md", md.as_bytes(), "t", &mut outbox, Some(&meta))
            .unwrap();
        let sp: Option<String> = c
            .query_row(
                "SELECT source_path FROM ingested_documents WHERE filename = 'srctp.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sp.as_deref(), Some("D:\\docs\\srctp.md"), "{sp:?}");

        // 重摄取不带路径（如控制台重导）：旧路径保留
        ingest_document(&mut c, "ws", "srctp.md", md.as_bytes(), "t", &mut outbox).unwrap();
        let sp2: Option<String> = c
            .query_row(
                "SELECT source_path FROM ingested_documents WHERE filename = 'srctp.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sp2.as_deref(), Some("D:\\docs\\srctp.md"), "path must survive re-ingest: {sp2:?}");

        // 带新路径重摄取：更新
        let meta2 = DocMeta {
            source_path: Some("E:\\moved\\srctp.md".into()),
            ..Default::default()
        };
        ingest_document_with_meta(&mut c, "ws", "srctp.md", md.as_bytes(), "t", &mut outbox, Some(&meta2))
            .unwrap();
        let sp3: Option<String> = c
            .query_row(
                "SELECT source_path FROM ingested_documents WHERE filename = 'srctp.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sp3.as_deref(), Some("E:\\moved\\srctp.md"), "{sp3:?}");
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