//! Embedding 层（SPEC §3.1.2 三级降级）。2026-12-10 用户拍板「API embeddings
//! 方案」后的分层：
//! - **API 档（已实现）**：HTTP 客户端聚合在 cogmem-server `embed_api`
//!   （OpenAI 兼容 `POST {base}/embeddings`）；本模块只做纯存储与召回，
//!   core 不触网（零新增依赖，铁律 8：无凭据时一切降级为纯 BM25）。
//! - **fastembed 本地档（平台阻塞）**：optional feature `local-embed`，
//!   windows-gnu 无 ONNX Runtime 预编译产物，登记偏差。
//! - **BM25/FTS5 档（默认）**：`store::backup::search`，恒可用。
//!
//! 查询向量经 [`QueryEmbedding`] 由服务端传入
//! `store::backup::search_with_query_embedding` 做 RRF 融合；本模块的
//! [`vector_recall`] 与 BM25 侧共用同一文档屏蔽口径（宽容过滤）与情景
//! 衰减口径（衰减乘入余弦，越旧越沉底）。

use rusqlite::{Connection, params};

use crate::error::Result;

/// 查询向量（服务端 API 客户端算好传入；core 不触网）。
#[derive(Debug, Clone)]
pub struct QueryEmbedding {
    pub vec: Vec<f32>,
    pub model_id: String,
}

/// 向量召回命中：score = 余弦 × 情景衰减因子（event 型单元；规则/事实
/// 不衰减——铁律 2 同口径）。
#[derive(Debug, Clone)]
pub struct VectorHit {
    pub unit_id: String,
    pub score: f64,
    pub gist: String,
    pub trust_tier: String,
    pub lifecycle: String,
}

/// f32 小端序编码（入库）。
pub fn encode_vec(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// f32 小端序解码；长度非 4 的倍数 → None（脏数据防御，调用方跳过）。
pub fn decode_vec(b: &[u8]) -> Option<Vec<f32>> {
    if b.is_empty() || b.len() % 4 != 0 {
        return None;
    }
    Some(
        b.chunks(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    )
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for i in 0..a.len() {
        dot += a[i] as f64 * b[i] as f64;
        na += (a[i] as f64) * (a[i] as f64);
        nb += (b[i] as f64) * (b[i] as f64);
    }
    if na <= 0.0 || nb <= 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

/// 向量召回：同 model_id 向量参与（换模型后旧向量天然失效）；文档屏蔽
/// 与 `backup::search` 同口径（宽容过滤：仅注册行明示屏蔽才拦）；muted/
/// superseded/removed 单元排除（向量层是增强面，过滤宁严勿松）——superseded
/// 必须同滤（SPEC 混合检索口径）：BM25 侧靠 supersede 时 SemanticRemove 删
/// FTS 行，向量侧 embedding 行不删，不滤则演化后旧版本仍被召回。情景衰减
/// 乘入 score。
pub fn vector_recall(
    conn: &Connection,
    workspace_id: &str,
    qvec: &QueryEmbedding,
    now: &str,
    overfetch: i64,
) -> Result<Vec<VectorHit>> {
    let mut stmt = conn.prepare(
        "SELECT su.id, su.gist, su.trust_tier, su.lifecycle_state,
                su.unit_type, su.created_at, ue.vec, ue.dims
           FROM unit_embeddings ue
           JOIN semantic_units su
             ON su.id = ue.unit_id AND su.workspace_id = ue.workspace_id
          WHERE ue.workspace_id = ?1 AND ue.model_id = ?2
            AND su.lifecycle_state IN ('active','draft') AND su.muted = 0
            AND (COALESCE(json_extract(su.metadata_json, '$.document_id'), '') = ''
                 OR NOT EXISTS (
                      SELECT 1 FROM ingested_documents d
                       WHERE d.id = json_extract(su.metadata_json, '$.document_id')
                         AND (d.status <> 'active'
                              OR (d.effective_from IS NOT NULL AND d.effective_from > ?3)
                              OR (d.effective_to IS NOT NULL AND d.effective_to <= ?3))))
          LIMIT ?4",
    )?;
    let rows: Vec<VectorHit> = stmt
        .query_map(params![workspace_id, qvec.model_id, now, overfetch], |r| {
            let unit_id: String = r.get(0)?;
            let gist: String = r.get(1)?;
            let trust_tier: String = r.get(2)?;
            let lifecycle: String = r.get(3)?;
            let unit_type: String = r.get(4)?;
            let created_at: String = r.get(5)?;
            let blob: Vec<u8> = r.get(6)?;
            let dims: i64 = r.get(7)?;
            let Some(vec) = decode_vec(&blob) else {
                return Ok(None);
            };
            if vec.len() as i64 != dims {
                return Ok(None); // dims 与实际不符 = 脏数据，跳过
            }
            let mut score = cosine(&vec, &qvec.vec);
            // 铁律 2 同口径：只有情景内容（event 型）随时间衰减，衰减只降不升
            if unit_type == "event" {
                score *= crate::store::backup::episodic_decay_factor(&created_at);
            }
            Ok(Some(VectorHit {
                unit_id,
                score,
                gist,
                trust_tier,
                lifecycle,
            }))
        })?
        .filter_map(|r| r.ok().flatten())
        .filter(|h| h.score > 0.0)
        .collect();
    let mut rows = rows;
    rows.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows.truncate(overfetch.max(0) as usize);
    Ok(rows)
}

/// 缺当前模型向量的活跃单元（active 且未静音）→ (unit_id, 嵌入文本)。
/// 嵌入文本 = gist + delta 前 2000 字符（文档 chunk 全文在 delta）。
/// NOT EXISTS 按 (unit_id, model_id) 判定：换模型后旧向量单元自动重嵌。
pub fn units_missing_vectors(
    conn: &Connection,
    workspace_id: &str,
    model_id: &str,
    limit: i64,
) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT su.id, su.gist || char(10) || substr(su.delta, 1, 2000)
           FROM semantic_units su
          WHERE su.workspace_id = ?1 AND su.lifecycle_state = 'active' AND su.muted = 0
            AND NOT EXISTS (
                  SELECT 1 FROM unit_embeddings ue
                   WHERE ue.unit_id = su.id AND ue.model_id = ?2)
          ORDER BY su.created_at DESC LIMIT ?3",
    )?;
    let rows = stmt
        .query_map(params![workspace_id, model_id, limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// 写入/覆盖单元向量（PK unit_id：换模型即覆盖，存储有界）。
pub fn upsert_embedding(
    conn: &Connection,
    unit_id: &str,
    workspace_id: &str,
    model_id: &str,
    vec: &[f32],
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO unit_embeddings
           (unit_id, workspace_id, model_id, dims, vec, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(unit_id) DO UPDATE SET
           workspace_id = excluded.workspace_id,
           model_id = excluded.model_id,
           dims = excluded.dims,
           vec = excluded.vec,
           created_at = excluded.created_at",
        params![
            unit_id,
            workspace_id,
            model_id,
            vec.len() as i64,
            encode_vec(vec),
            now,
        ],
    )?;
    Ok(())
}

/// 覆盖率（diagnostics）：(当前模型已向量化的单元数, 活跃未静音总数)。
pub fn embedding_coverage(conn: &Connection, model_id: &str) -> Result<(i64, i64)> {
    let row = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM unit_embeddings WHERE model_id = ?1),
                (SELECT COUNT(*) FROM semantic_units
                  WHERE lifecycle_state = 'active' AND muted = 0)",
        params![model_id],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_EMBED).unwrap();
        c
    }

    fn seed_unit(c: &Connection, id: &str, gist: &str, unit_type: &str, created: &str) {
        c.execute(
            "INSERT INTO semantic_units
               (id, workspace_id, unit_type, gist, delta, content_sha256, origin_uri,
                lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', ?2, ?3, '', 'x', 't', 'active', ?4, ?4, ?4)",
            rusqlite::params![id, unit_type, gist, created],
        )
        .unwrap();
    }

    #[test]
    fn vec_codec_roundtrip_and_dirty_data_guard() {
        let v = vec![1.5f32, -2.25, 0.0, f32::MAX];
        let enc = encode_vec(&v);
        assert_eq!(enc.len(), 16);
        assert_eq!(decode_vec(&enc).unwrap(), v);
        assert!(decode_vec(&[1, 2, 3]).is_none(), "非 4 倍数 = 脏数据");
        assert!(decode_vec(&[]).is_none());
    }

    #[test]
    fn missing_vectors_and_model_switch() {
        let c = conn();
        seed_unit(&c, "su_1", "记忆一", "fact", "2026-12-01T00:00:00.000Z");
        seed_unit(&c, "su_2", "记忆二", "fact", "2026-12-02T00:00:00.000Z");
        // 初始：两个单元都缺 m1 向量
        let miss = units_missing_vectors(&c, "ws", "m1", 10).unwrap();
        assert_eq!(miss.len(), 2);
        assert!(miss[0].1.contains("记忆"), "嵌入文本 = gist+delta");
        // 嵌入 su_1（m1）→ 只剩 su_2 缺
        upsert_embedding(&c, "su_1", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        let miss = units_missing_vectors(&c, "ws", "m1", 10).unwrap();
        assert_eq!(miss.len(), 1);
        assert_eq!(miss[0].0, "su_2");
        // 换模型 m2：su_1 的 m1 向量不算数 → 两个都缺（重嵌后覆盖）
        let miss = units_missing_vectors(&c, "ws", "m2", 10).unwrap();
        assert_eq!(miss.len(), 2);
        upsert_embedding(&c, "su_1", "ws", "m2", &[0.0, 1.0], "t").unwrap();
        assert_eq!(units_missing_vectors(&c, "ws", "m2", 10).unwrap().len(), 1);
        // 覆盖语义：su_1 两次 upsert 仍只有一行（PK unit_id，换模型即覆盖）
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM unit_embeddings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "PK unit_id：模型切换覆盖旧向量，不累积");
        let (cov, total) = embedding_coverage(&c, "m2").unwrap();
        assert_eq!((cov, total), (1, 2));
    }

    #[test]
    fn recall_same_model_only_and_orthogonal_excluded() {
        let c = conn();
        seed_unit(&c, "su_a", "甲", "fact", "2026-12-01T00:00:00.000Z");
        seed_unit(&c, "su_b", "乙", "fact", "2026-12-02T00:00:00.000Z");
        upsert_embedding(&c, "su_a", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        upsert_embedding(&c, "su_b", "ws", "m1", &[0.0, 1.0], "t").unwrap();
        let q = QueryEmbedding {
            vec: vec![0.0, 1.0],
            model_id: "m1".into(),
        };
        let hits = vector_recall(&c, "ws", &q, "2026-12-10T00:00:00.000Z", 10).unwrap();
        assert_eq!(hits.len(), 1, "正交向量不召回（score>0 过滤）");
        assert_eq!(hits[0].unit_id, "su_b");
        // 换模型查询：m1 向量不参与 m2 召回
        let q2 = QueryEmbedding {
            vec: vec![0.0, 1.0],
            model_id: "m2".into(),
        };
        assert!(vector_recall(&c, "ws", &q2, "2026-12-10T00:00:00.000Z", 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn recall_honors_document_block_and_muted() {
        let c = conn();
        // 文档 chunk：过期文档 → 向量召回同样屏蔽（与 BM25 同口径）
        c.execute(
            "INSERT INTO semantic_units
               (id, workspace_id, unit_type, gist, delta, metadata_json, content_sha256,
                origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('su_doc', 'ws', 'context', '过期 chunk', '',
                     '{\"document_id\": \"doc_old\"}', 'x', 't', 'active',
                     '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO ingested_documents
               (id, workspace_id, filename, status, effective_from, effective_to,
                supersedes_id, origin, created_at, updated_at)
             VALUES ('doc_old', 'ws', 'old.md', 'active', '2020-01-01T00:00:00.000Z',
                     '2024-01-01T00:00:00.000Z', NULL, 'local', 't', 't')",
            [],
        )
        .unwrap();
        upsert_embedding(&c, "su_doc", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        // 静音单元：向量层排除（宁严勿松）
        seed_unit(&c, "su_muted", "静音", "fact", "2026-12-01T00:00:00.000Z");
        c.execute("UPDATE semantic_units SET muted = 1 WHERE id = 'su_muted'", [])
            .unwrap();
        upsert_embedding(&c, "su_muted", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        let q = QueryEmbedding {
            vec: vec![1.0, 0.0],
            model_id: "m1".into(),
        };
        let hits = vector_recall(&c, "ws", &q, "2026-12-10T00:00:00.000Z", 10).unwrap();
        assert!(
            hits.is_empty(),
            "过期文档 chunk 与静音单元都不得进向量召回: {hits:?}"
        );
    }

    /// superseded 泄漏防护（SPEC 混合检索口径）：演化替代后的旧版本不得进
    /// 向量召回——BM25 侧靠 SemanticRemove 删 FTS 行，向量侧 embedding 行
    /// 不删，必须 SQL 同滤，否则旧规持续被召回（evolves 警告的形态）。
    #[test]
    fn recall_excludes_superseded_units() {
        let c = conn();
        seed_unit(&c, "su_old", "旧规则", "fact", "2026-12-01T00:00:00.000Z");
        seed_unit(&c, "su_new", "新规则", "fact", "2026-12-02T00:00:00.000Z");
        upsert_embedding(&c, "su_old", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        upsert_embedding(&c, "su_new", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        // 演化替代：旧 → superseded（embedding 行保留——存储不删，召回过滤）
        c.execute(
            "UPDATE semantic_units
                SET lifecycle_state = 'superseded', superseded_by = 'su_new'
              WHERE id = 'su_old'",
            [],
        )
        .unwrap();
        let q = QueryEmbedding {
            vec: vec![1.0, 0.0],
            model_id: "m1".into(),
        };
        let hits = vector_recall(&c, "ws", &q, "2026-12-10T00:00:00.000Z", 10).unwrap();
        let ids: Vec<&str> = hits.iter().map(|h| h.unit_id.as_str()).collect();
        assert!(ids.contains(&"su_new"), "新规则应召回: {ids:?}");
        assert!(
            !ids.contains(&"su_old"),
            "superseded 旧版不得进向量召回: {ids:?}"
        );
    }

    #[test]
    fn recall_decays_old_episodic_not_semantic() {
        let c = conn();
        let now = chrono::Utc::now();
        let old = (now - chrono::Duration::days(90))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let fresh = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        // 两条完全同向（cos=1）：旧 event 衰减 0.125 → 沉底；新 fact 不衰减
        seed_unit(&c, "su_old_event", "旧情景", "event", &old);
        seed_unit(&c, "su_new_fact", "新规则", "fact", &fresh);
        upsert_embedding(&c, "su_old_event", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        upsert_embedding(&c, "su_new_fact", "ws", "m1", &[1.0, 0.0], "t").unwrap();
        let q = QueryEmbedding {
            vec: vec![1.0, 0.0],
            model_id: "m1".into(),
        };
        let hits = vector_recall(&c, "ws", &q, &fresh, 10).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].unit_id, "su_new_fact", "衰减只降不升：旧情景沉底");
        assert!(
            hits[0].score > hits[1].score * 4.0,
            "90 天 ≈ 0.125 倍: {} vs {}",
            hits[0].score,
            hits[1].score
        );
    }
}