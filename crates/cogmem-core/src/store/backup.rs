//! 索引重建与 BM25 检索降级（SPEC §0.2 铁律 1/8、§3.1.2、§7 KPI「删除索引后重建恢复率 100%」）。
//!
//! FTS5 虚拟表 `search_fts` 是纯投影：真相源永远是 `event_traces` / `semantic_units`。
//! 删除或损坏后 `rebuild()` 可从真相源 100% 重建；Zero-LLM/无向量模型时
//! BM25（FTS5 `bm25()`）即检索降级路径。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;

#[derive(Debug, Clone, Serialize)]
pub struct RebuildReport {
    pub semantic_units: i64,
    pub traces: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub kind: &'static str, // "semantic" | "trace"
    pub ref_id: String,
    pub workspace_id: String,
    pub snippet: String,
    pub rank: f64,
    /// 语义记忆的真实信任档（ingest 语料 = untrusted_corpus；
    /// trace 与自有记忆 = verified_memory）。防指令注入的透出面。
    pub trust_tier: String,
    /// 生命周期标记（active / draft / n/a）：draft = 待批审入档，
    /// 可见但未生效；宿主可据此提示用户去批审面板入档。
    pub lifecycle: String,
    /// 命中来源（摄取文档的文件名 / trace 的来源标识）。溯源是结构化元数据，
    /// 不再依赖 snippet 截断碰运气暴露；无来源（自有语义记忆）为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 经 memory_bridges 跨区桥接命中的来源工作区（自有命中为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_bridge: Option<String>,
    /// 经实体锚定辅助召回的 canonical entity 名（原生 BM25/向量命中为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_entity: Option<String>,
}

/// `raw`（UNINDEXED）存原文供 snippet 展示；`content` 存 CJK bigram 化文本供匹配。
const FTS_DDL: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS search_fts USING fts5(
  kind UNINDEXED,
  ref_id UNINDEXED,
  workspace_id UNINDEXED,
  content,
  raw UNINDEXED,
  tokenize = 'unicode61 remove_diacritics 2'
);
";

/// 仅保证 search_fts 表存在（不重建数据）。Engine::open 同步调用，
/// 消除"open 返回后立即读检索"与 actor 异步版本守卫重建之间的竞态窗口
/// （窗口期内读到空索引而非 no-such-table 500）。
/// 旧 schema（无 raw 列，v1）在此 DROP 重建为空表，全量重投交给版本守卫。
pub fn ensure_search_table(conn: &Connection) -> Result<()> {
    let exists: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'search_fts'",
        [],
        |r| r.get(0),
    )?;
    if exists > 0 {
        let has_raw: i64 = conn.query_row(
            "SELECT count(*) FROM pragma_table_info('search_fts') WHERE name = 'raw'",
            [],
            |r| r.get(0),
        )?;
        if has_raw == 0 {
            // 清空即版本归零：user_version 锚复位，版本守卫据此全量重投
            conn.execute_batch("DROP TABLE IF EXISTS search_fts; PRAGMA user_version = 0;")?;
        }
    }
    conn.execute_batch(FTS_DDL)?;
    Ok(())
}

/// CJK 字符判定（统一表意文字 + 扩展A + 兼容 + 假名 + 谚文音节）。
pub fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{3040}'..='\u{30FF}'
        | '\u{AC00}'..='\u{D7AF}')
}

/// CJK 段 → 重叠 bigram（单字段成单 token）。
fn bigrams_of(run: &str) -> Vec<String> {
    let chars: Vec<char> = run.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    if chars.len() == 1 {
        return vec![chars.iter().collect()];
    }
    chars.windows(2).map(|w| w.iter().collect()).collect()
}

fn flush_cjk_run(run: &mut String, out: &mut String) {
    if run.is_empty() {
        return;
    }
    for t in bigrams_of(run) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&t);
    }
    run.clear();
}

/// 字面 JSON 转义序列还原为它**表示**的字符。
///
/// tool 输出常被整份 JSON 二次转义后存入 `actual_outcome`，于是文本里出现
/// 字面的反斜杠 + n 两个字符。FTS 分词时反斜杠是分隔符、而 `n` 是字母数字，
/// 于是 `\nPORT` 被粘成单个 token `nPORT`——搜 `PORT` 永远搜不到。
///
/// 这不是边角情形：`tool_result` 占生产库 2857 条 trace 的 2767 条（97%），
/// 其 dominant 形态就是转义 JSON，所以**几乎所有紧跟 `\n` 的词都不可检索**。
///
/// 转义序列本来就是换行/引号/反斜杠的**编码**，索引层应当看到它们表示的内容。
/// 只还原会破坏分词的几种（`\n` `\r` `\t`），其余原样保留。
fn unescape_for_index(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('n') | Some('r') | Some('t') => {
                chars.next();
                out.push(' '); // 统一成空白：换行类转义在此只是词边界
            }
            // `\\` `\"` `\/` 等：吃掉反斜杠保留后者，避免分隔符粘连
            Some(_) => {
                chars.next();
            }
            None => out.push(c),
        }
    }
    out
}

/// CJK bigram 化（索引与查询共用）：unicode61 不分词 CJK（连续汉字整段成
/// 单 token），中文子串查询（「报销」命中「报销单超过5000元」）在 v1 永不匹配。
/// v2 起索引时把 CJK 段切成重叠 bigram、查询时同法扩展，恢复中文子串检索。
pub fn fts_content(text: &str) -> String {
    // 先还原字面转义序列，否则 `\nPORT` 会粘成 token `nPORT`（见 unescape_for_index）
    let text = unescape_for_index(text);
    let mut out = String::with_capacity(text.len() * 2);
    let mut run = String::new(); // 连续 CJK 段
    let mut word = String::new(); // 连续非 CJK 段（整词保留，unicode61 自行分词）
    for ch in text.chars() {
        if is_cjk(ch) {
            if !word.is_empty() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&word);
                word.clear();
            }
            run.push(ch);
        } else {
            flush_cjk_run(&mut run, &mut out);
            word.push(ch);
        }
    }
    flush_cjk_run(&mut run, &mut out);
    if !word.is_empty() && !out.is_empty() {
        out.push(' ');
    }
    out.push_str(&word);
    out
}

/// 查询分词：ASCII 词原样；含 CJK 的词按段切 bigram（单字段成单 token）。
pub fn query_tokens(query: &str) -> Vec<String> {
    let mut toks = Vec::new();
    for w in query.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if w.is_empty() {
            continue;
        }
        if w.chars().any(is_cjk) {
            let mut run = String::new();
            for ch in w.chars() {
                if is_cjk(ch) {
                    run.push(ch);
                } else {
                    toks.extend(bigrams_of(&run));
                    run.clear();
                    toks.push(ch.to_string());
                }
            }
            toks.extend(bigrams_of(&run));
        } else {
            toks.push(w.to_string());
        }
    }
    toks
}

/// snippet：从原文取命中 token 附近的窗口（bigram 文本不适合直接展示）。
fn make_snippet(raw: &str, tokens: &[String]) -> String {
    for t in tokens {
        if let Some(byte_pos) = raw.find(t.as_str()) {
            let chars: Vec<char> = raw.chars().collect();
            let before = raw[..byte_pos].chars().count();
            let start = before.saturating_sub(20);
            let end = (start + 80).min(chars.len());
            return chars[start..end].iter().collect();
        }
    }
    raw.chars().take(80).collect()
}

/// 从真相源全量重建 FTS 投影（幂等：先 DROP 再 INSERT）。
/// content 经 CJK bigram 化，raw 存原文（snippet 展示用）。
pub fn rebuild(conn: &Connection) -> Result<RebuildReport> {
    conn.execute_batch("DROP TABLE IF EXISTS search_fts;")?;
    conn.execute_batch(FTS_DDL)?;

    let insert = |conn: &Connection, kind: &str, id: &str, ws: &str, raw: &str| -> Result<()> {
        conn.execute(
            "INSERT INTO search_fts (kind, ref_id, workspace_id, content, raw)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, id, ws, fts_content(raw), raw],
        )?;
        Ok(())
    };

    let mut semantic = 0i64;
    {
        let mut st = conn.prepare(
            "SELECT id, workspace_id, gist, coalesce(delta, ''), coalesce(labels_json, '{}')
             FROM semantic_units
             WHERE lifecycle_state IN ('active', 'draft') AND muted = 0",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (id, ws, gist, delta, _labels) = row?;
            // labels 不进投影面：溯源是元数据，混入正文会让「搜文件名」额外抬高
            // BM25 分（奖励文件名匹配而非内容相关性），且污染 snippet。
            // 溯源改由 SearchHit::source 结构化透出（见 search 的 sj 联表）。
            insert(conn, "semantic", &id, &ws, &format!("{gist} {delta}"))?;
            semantic += 1;
        }
    }

    let mut traces = 0i64;
    {
        // 三个内容字段各自分配预算后拼接，不再用 coalesce 只取一个。
        //
        // 旧写法 `coalesce(actual_outcome, expected_outcome, input_json)` 在
        // actual_outcome 非空时让 input_json 完全不进索引——实测 2857 条 trace
        // 里 2767 条（97%）如此，agent 会话「执行过什么命令、传了什么参数」
        // 因此不可检索。这与文档块的 labels 混入正文是同一种缺陷：结构化
        // 信息被压成单一字符串再索引。
        //
        // 与 labels 的区别：labels 是元数据，混进来会奖励「文件名匹配」而非
        // 内容相关性，故须剔除；而 input/expected/actual 都是真实内容，
        // 搜任一者都正当，故应并存。
        //
        // 预算按字段切分而非共享一个总额，否则长 actual_outcome 会挤掉
        // input_json——那正是旧 bug 的另一种形态。
        let mut st = conn.prepare(
            "SELECT id, workspace_id,
                    trim(
                      substr(coalesce(input_json, ''), 1, 1024) || ' ' ||
                      substr(coalesce(expected_outcome, ''), 1, 512) || ' ' ||
                      substr(coalesce(actual_outcome, ''), 1, 1024)
                    )
             FROM event_traces
             WHERE event_type != 'tombstone'",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, ws, raw) = row?;
            insert(conn, "trace", &id, &ws, &raw)?;
            traces += 1;
        }
    }

    Ok(RebuildReport {
        semantic_units: semantic,
        traces,
    })
}

/// Episodic 30 天半衰期衰减因子（SPEC §0.2 铁律 2）：age=0 → 1.0，
/// 30 天 → 0.5，90 天 → 0.125。解析失败/未来时间 → 1.0（fail-open 不衰减）。
/// 只作用于情景内容（trace 命中与 `unit_type='event'` 语义单元）；
/// 语义规则/技能永不因时间衰减（铁律 2 另一半）。
pub fn episodic_decay_factor(created_at: &str) -> f64 {
    const HALF_LIFE_DAYS: f64 = 30.0;
    let Ok(ts) = chrono::DateTime::parse_from_rfc3339(created_at) else {
        return 1.0;
    };
    let age_days =
        (chrono::Utc::now() - ts.with_timezone(&chrono::Utc)).num_seconds() as f64 / 86_400.0;
    if age_days <= 0.0 {
        return 1.0;
    }
    0.5f64.powf(age_days / HALF_LIFE_DAYS)
}

/// BM25 检索（FTS5 内置排名；无模型降级路径）。
/// 情景命中（trace / event 型语义单元）按 30 天半衰期衰减参与排序
/// （负 rank × decay 向 0 收缩，越旧越沉底）；语义规则不衰减。衰减只降不升，
/// 故 SQL 侧超采后在 Rust 侧重排截断，保证 LIMIT 语义按衰减后口径。
/// 实体辅助检索的尾部补召回上限（查询命中实体时锚定单元最多补这么多条）。
const ENTITY_EXPANSION_CAP: usize = 10;

pub fn search(
    conn: &Connection,
    workspace_id: &str,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<SearchHit>> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let limit = limit.unwrap_or(20).min(100);
    // 查询分词与索引同法（CJK bigram）；FTS5 MATCH 双引号包裹各词元
    let tokens = query_tokens(query);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let match_expr = tokens
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" AND ");

    let mut stmt = conn.prepare(
        "SELECT search_fts.kind, search_fts.ref_id, search_fts.workspace_id, search_fts.raw,
                bm25(search_fts, 0.1, 0.1, 0.1, 1.0, 0.1) AS rank,
                CASE WHEN search_fts.kind = 'semantic'
                     THEN COALESCE((SELECT s.trust_tier FROM semantic_units s
                                     WHERE s.id = search_fts.ref_id
                                       AND s.workspace_id = search_fts.workspace_id),
                                   'verified_memory')
                     ELSE 'verified_memory' END,
                -- 生命周期标记：draft（待审入档）也对检索可见，宿主/控制台据此提示
                CASE WHEN search_fts.kind = 'semantic'
                     THEN COALESCE((SELECT s.lifecycle_state FROM semantic_units s
                                     WHERE s.id = search_fts.ref_id
                                       AND s.workspace_id = search_fts.workspace_id),
                                   'n/a')
                     ELSE 'n/a' END,
                -- 铁律 2 衰减输入：语义单元类型 + 情景内容年龄（trace 或 event 单元）
                CASE WHEN search_fts.kind = 'semantic'
                     THEN COALESCE((SELECT s.unit_type FROM semantic_units s
                                     WHERE s.id = search_fts.ref_id
                                       AND s.workspace_id = search_fts.workspace_id),
                                   '')
                     ELSE '' END,
                COALESCE((SELECT t.created_at FROM event_traces t
                           WHERE t.id = search_fts.ref_id
                             AND t.workspace_id = search_fts.workspace_id),
                         (SELECT s.created_at FROM semantic_units s
                           WHERE s.id = search_fts.ref_id
                             AND s.workspace_id = search_fts.workspace_id),
                         '')
                -- 溯源（末列，与行映射 index 9 对齐）。结构化透出，不再依赖
                -- snippet 截断碰运气暴露。
                --   semantic：摄取文档的文件名（metadata_json.filename，
                --             origin_uri 兜底）；自有语义记忆为 NULL。
                --   trace   ：`caller_id@stream_id`（哪次会话、哪个宿主）。
                --             event_traces.origin_uri 对真实数据恒为空串，
                --             不能像 semantic 那样兜底，故直接拼这两个字段。
                ,CASE WHEN search_fts.kind = 'semantic'
                     THEN COALESCE(
                       (SELECT json_extract(s.metadata_json, '$.filename') FROM semantic_units s
                         WHERE s.id = search_fts.ref_id
                           AND s.workspace_id = search_fts.workspace_id),
                       (SELECT s.origin_uri FROM semantic_units s
                         WHERE s.id = search_fts.ref_id
                           AND s.workspace_id = search_fts.workspace_id))
                     ELSE (SELECT CASE
                                   WHEN COALESCE(t.caller_id, '') = '' THEN t.stream_id
                                   ELSE t.caller_id || '@' || t.stream_id
                               END
                             FROM event_traces t
                            WHERE t.id = search_fts.ref_id
                              AND t.workspace_id = search_fts.workspace_id)
                END
         FROM search_fts
         LEFT JOIN semantic_units sj
                ON sj.id = search_fts.ref_id
               AND sj.workspace_id = search_fts.workspace_id
         WHERE search_fts MATCH ?1 AND search_fts.workspace_id = ?2
           -- 文档级生效期/废止替代屏蔽（PRD P0「检索时自动屏蔽过期文件」）：
           -- 仅当注册表行存在且明示屏蔽（superseded / 已过期 / 未生效）时
           -- 排除 chunk；注册表行缺失（009 前导出包恢复/历史数据）→ 不屏蔽，
           -- 避免换机迁移后旧文档整体不可见。查询期比较 = 惰性过期，RYOW 安全。
           AND (
             search_fts.kind <> 'semantic'
             OR COALESCE(json_extract(sj.metadata_json, '$.document_id'), '') = ''
             OR NOT EXISTS (
                  SELECT 1 FROM ingested_documents d
                   WHERE d.id = json_extract(sj.metadata_json, '$.document_id')
                     AND (d.status <> 'active'
                          OR (d.effective_from IS NOT NULL AND d.effective_from > ?3)
                          OR (d.effective_to IS NOT NULL AND d.effective_to <= ?3)))
           )
         ORDER BY rank
         LIMIT ?4",
    )?;
    // 超采：衰减只降不升，被沉底的情景命中不占最终名额；Rust 侧重排后截断到 limit
    let fetch_limit = (limit * 6).min(600) as i64;
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut hits: Vec<SearchHit> = stmt
        .query_map(params![match_expr, workspace_id, now, fetch_limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                // raw 为 NULL：旧 schema 残留行（v1 无 raw 列时代写入），降级空原文
                r.get::<_, Option<String>>(3)?,
                r.get::<_, f64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .map(|(kind, ref_id, ws, raw, rank, trust_tier, lifecycle, unit_type, created_ref, source)| {
            let semantic = kind == "semantic";
            // 情景 = trace 命中或 event 型语义单元。FTS5 bm25 为负值（越低越
            // 相关），旧情景 rank 乘衰减因子向 0 收缩 → 沉底；语义规则不动。
            let episodic = !semantic || unit_type == "event";
            let rank = if episodic {
                let factor = episodic_decay_factor(&created_ref);
                if factor > f64::EPSILON {
                    rank * factor
                } else {
                    rank
                }
            } else {
                rank
            };
            SearchHit {
                kind: if semantic { "semantic" } else { "trace" },
                snippet: make_snippet(raw.as_deref().unwrap_or(""), &tokens),
                ref_id,
                workspace_id: ws,
                rank,
                trust_tier,
                lifecycle,
                source,
                via_bridge: None,
                via_entity: None,
            }
        })
        .collect();
    hits.sort_by(|a, b| a.rank.partial_cmp(&b.rank).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(limit);
    // 实体辅助检索（确定性、零 LLM）：查询命中 canonical entity 名 → 补召回
    // 其锚定单元（via_entity 归因、尾部补入不扰动 BM25 排序；封顶
    // ENTITY_EXPANSION_CAP）。文档屏蔽口径与 deep 扩展一致。
    let mut added = 0usize;
    let mut seen: std::collections::HashSet<String> =
        hits.iter().map(|h| h.ref_id.clone()).collect();
    for ent in crate::ontology::entity_extract::match_entities(conn, workspace_id, query)? {
        if added >= ENTITY_EXPANSION_CAP {
            break;
        }
        let units = crate::ontology::entity_extract::anchored_units(
            conn,
            workspace_id,
            &ent.id,
            ENTITY_EXPANSION_CAP - added,
        )?;
        for (id, gist, trust_tier, lifecycle) in units {
            if added >= ENTITY_EXPANSION_CAP || seen.contains(&id) {
                continue;
            }
            seen.insert(id.clone());
            // 溯源与主检索同口径：metadata_json.filename，origin_uri 兜底。
            // 该路径封顶 ENTITY_EXPANSION_CAP(10) 条，逐条取可接受；
            // 不改 anchored_units 签名以免波及 context_assembler 与其余调用方。
            let source: Option<String> = conn
                .query_row(
                    "SELECT COALESCE(json_extract(metadata_json, '$.filename'), origin_uri)
                       FROM semantic_units
                      WHERE id = ?1 AND workspace_id = ?2",
                    params![id, workspace_id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .unwrap_or(None);
            hits.push(SearchHit {
                kind: "semantic",
                snippet: gist,
                ref_id: id,
                workspace_id: workspace_id.to_string(),
                rank: 0.0,
                trust_tier,
                lifecycle,
                source,
                via_bridge: None,
                via_entity: Some(ent.name.clone()),
            });
            added += 1;
        }
    }
    Ok(hits)
}

/// 向量增强检索（A2 API embeddings 档，SPEC §3.1.2）：qvec=None → 与
/// [`search`] 完全一致（BM25 默认路径，铁律 8）；qvec=Some → BM25 ∪ 向量
/// 召回 RRF 融合（k=60）。文档屏蔽/情景衰减/muted 口径两侧一致
/// （`embedder::vector_recall` 复用宽容屏蔽过滤；衰减乘入余弦）。
/// 向量独有命中（语义相近但词面零重叠）正是向量层的增量价值。
pub fn search_with_query_embedding(
    conn: &Connection,
    workspace_id: &str,
    query: &str,
    limit: Option<usize>,
    qvec: Option<&crate::embed::embedder::QueryEmbedding>,
) -> Result<Vec<SearchHit>> {
    let Some(qv) = qvec else {
        return search(conn, workspace_id, query, limit);
    };
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let limit = limit.unwrap_or(20).min(100);
    let fts = search(conn, workspace_id, query, Some(limit))?;
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let recall = crate::embed::embedder::vector_recall(
        conn,
        workspace_id,
        qv,
        &now,
        (limit * 6).min(600) as i64,
    )?;
    if recall.is_empty() {
        return Ok(fts);
    }
    const RRF_K: f64 = 60.0;
    // entries/scores 平行数组：RRF 分 = Σ 1/(k+rank)，rank 为列表内 1-based 位次
    let mut entries: Vec<SearchHit> = fts;
    let mut scores: Vec<f64> = entries
        .iter()
        .enumerate()
        .map(|(p, _)| 1.0 / (RRF_K + (p + 1) as f64))
        .collect();
    let mut pos_of: std::collections::HashMap<String, usize> = entries
        .iter()
        .enumerate()
        .map(|(p, h)| (h.ref_id.clone(), p))
        .collect();
    for (vp, vh) in recall.into_iter().enumerate() {
        let add = 1.0 / (RRF_K + (vp + 1) as f64);
        match pos_of.get(&vh.unit_id).copied() {
            Some(p) => scores[p] += add,
            None => {
                pos_of.insert(vh.unit_id.clone(), entries.len());
                let gist_snip: String = vh.gist.chars().take(200).collect();
                // 溯源同口径补查（须在 vh.unit_id 被移入 ref_id 之前取值）
                let src: Option<String> = conn
                    .query_row(
                        "SELECT COALESCE(json_extract(metadata_json, '$.filename'), origin_uri)
                           FROM semantic_units
                          WHERE id = ?1 AND workspace_id = ?2",
                        params![vh.unit_id, workspace_id],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .unwrap_or(None);
                entries.push(SearchHit {
                    kind: "semantic",
                    snippet: gist_snip,
                    ref_id: vh.unit_id,
                    workspace_id: workspace_id.to_string(),
                    rank: 0.0,
                    trust_tier: vh.trust_tier,
                    lifecycle: vh.lifecycle,
                    source: src,
                    via_bridge: None,
                    via_entity: None,
                });
                scores.push(add);
            }
        }
    }
    // 按 RRF 分降序；rank 输出负分（保持「越小越好」惯例，与 bm25 负值同向）
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|a, b| {
        scores[*b]
            .partial_cmp(&scores[*a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    order.truncate(limit);
    let out: Vec<SearchHit> = order
        .into_iter()
        .map(|i| {
            let mut h = entries[i].clone();
            h.rank = -(scores[i]);
            h
        })
        .collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A2 向量融合：向量独有命中（语义相近、词面零重叠）经 RRF 进入结果；
    /// qvec=None 委托 BM25，行为完全一致。
    #[test]
    fn vector_fusion_adds_semantic_only_hits() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOC_SOURCE_PATH).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_EMBED).unwrap();
        ensure_search_table(&conn).unwrap();
        use crate::store::projection::ProjectionEngine as _;
        let mut outbox = Vec::new();
        // lex：词面命中 "gamma"；sem：词面零重叠，仅向量方向与查询对齐
        let rep_lex = crate::embed::doc_ingest::ingest_document(
            &mut conn,
            "ws",
            "lex.md",
            b"# Lex\n\nlex doc gamma content\n",
            "t",
            &mut outbox,
        )
        .unwrap();
        let rep_sem = crate::embed::doc_ingest::ingest_document(
            &mut conn,
            "ws",
            "sem.md",
            b"# Sem\n\nsem content here\n",
            "t",
            &mut outbox,
        )
        .unwrap();
        for ev in &outbox {
            crate::store::projection::FtsProjection::new()
                .apply(&conn, ev)
                .unwrap();
        }
        let su_lex = rep_lex.unit_ids[0].clone();
        let su_sem = rep_sem.unit_ids[0].clone();
        crate::embed::embedder::upsert_embedding(&conn, &su_lex, "ws", "m1", &[1.0, 0.0, 0.0], "t")
            .unwrap();
        crate::embed::embedder::upsert_embedding(&conn, &su_sem, "ws", "m1", &[0.0, 1.0, 0.0], "t")
            .unwrap();
        let qv = crate::embed::embedder::QueryEmbedding {
            vec: vec![0.0, 1.0, 0.0],
            model_id: "m1".into(),
        };

        // qvec=None → 委托 BM25（"gamma" 词面只命中 lex）
        let bm25 = search(&conn, "ws", "gamma", None).unwrap();
        assert_eq!(bm25.len(), 1, "sanity: BM25-only recall");
        let delegated = search_with_query_embedding(&conn, "ws", "gamma", None, None).unwrap();
        assert_eq!(delegated.len(), bm25.len(), "None must delegate verbatim");
        assert_eq!(delegated[0].ref_id, su_lex);

        // qvec=Some → 向量独有命中 sem 经 RRF 进入，词面命中 lex 保留
        let fused = search_with_query_embedding(&conn, "ws", "gamma", None, Some(&qv)).unwrap();
        let ids: Vec<&str> = fused.iter().map(|h| h.ref_id.as_str()).collect();
        assert!(
            ids.contains(&su_sem.as_str()),
            "semantic-only hit must be recalled: {ids:?}"
        );
        assert!(
            ids.contains(&su_lex.as_str()),
            "lexical hit must be kept: {ids:?}"
        );
        // rank 输出保持「越小越好」惯例（RRF 负分）
        assert!(fused.iter().all(|h| h.rank < 0.0));
    }

    #[test]
    fn rebuild_is_idempotent_and_recovers() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn.execute_batch(FTS_DDL).unwrap();

        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, created_at, updated_at, last_accessed_at)
             VALUES ('su_1', 'ws', 'fact', '鹅厂 紧急备件单 特批 流程', 'x', 'test', 't', 't', 't')",
            [],
        )
        .unwrap();

        let rep = rebuild(&conn).unwrap();
        assert_eq!(rep.semantic_units, 1);

        // 模拟索引损坏/删除后重建
        conn.execute_batch("DROP TABLE search_fts;").unwrap();
        let rep2 = rebuild(&conn).unwrap();
        assert_eq!(rep2.semantic_units, 1);

        // 注意：FTS5 unicode61 不做 CJK 分词，"紧急备件单" 是单一词元；
        // 中文检索质量优化（分词/embedding 重排）属 Phase 3 范围。
        let hits = search(&conn, "ws", "鹅厂", None).unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].ref_id, "su_1");
    }

    /// 检索口径一致性网（SPEC 429：过滤 muted/superseded）：五种生命周期
    /// 状态各一条记忆，embedding/mentions 边全量种入（状态迁移不删这两类
    /// 行——向量/实体扩展泄漏场景），FTS 按投影语义（upsert 后对
    /// superseded/muted/removed 推 SemanticRemove）。一面测试钉死四个召回
    /// 面 + find_similar 的可见性集，防口径漂移（superseded 向量泄漏即此
    /// 类问题的实例）。
    #[test]
    fn recall_surfaces_share_lifecycle_criteria() {
        use crate::store::projection::{FtsProjection, ProjectionEngine as _, ProjectionEvent};
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_EMBED).unwrap();
        ensure_search_table(&conn).unwrap();

        conn.execute(
            "INSERT INTO canonical_entities
               (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_x', 'ws', '组织', '测试实体', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        let states = [
            ("su_act", "active", 0i64),   // 可见
            ("su_drf", "draft", 0),       // 可见（设计：待审入档同权索引，宿主带徽标提示）
            ("su_sup", "superseded", 0),  // 排除
            ("su_mut", "active", 1),      // 排除
            ("su_rem", "removed", 0),     // 排除
        ];
        let mut outbox = Vec::new();
        for (id, lc, muted) in &states {
            conn.execute(
                "INSERT INTO semantic_units
                   (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, muted,
                    created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'fact', '口径一致测试', 'x', 't', ?2, ?3, 't', 't', 't')",
                params![id, lc, muted],
            )
            .unwrap();
            // 嵌入全量种入：supersede/mute 不删 embedding 行（泄漏场景本体）
            crate::embed::embedder::upsert_embedding(&conn, id, "ws", "m1", &[1.0, 0.0], "t").unwrap();
            // mentions 边全量种入：边不随状态迁移删除（扩展面泄漏场景本体）
            conn.execute(
                "INSERT INTO cognitive_edges
                   (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
                 VALUES (?1, 'ws', ?2, 'ent_x', 'ontology_anchor', 'mentions', 0.8, 't', 't')",
                params![format!("ce_{id}"), id],
            )
            .unwrap();
            // FTS：先全量 upsert，再对排除态推 SemanticRemove（如实模拟
            // supersede/mute/remove 的投影事件序列）
            outbox.push(ProjectionEvent::SemanticUpsert {
                workspace_id: "ws".into(),
                id: (*id).into(),
                gist: "口径一致测试".into(),
                delta: String::new(),
                labels_json: "[]".into(),
            });
            // 推 SemanticRemove 的三态（与真实路径一致）：supersede / mute /
            // remove；draft 不推（待审入档同权索引，检索可见带徽标）
            if *lc == "superseded" || *lc == "removed" || *muted != 0 {
                outbox.push(ProjectionEvent::SemanticRemove {
                    workspace_id: "ws".into(),
                    id: (*id).into(),
                });
            }
        }
        for ev in &outbox {
            FtsProjection::new().apply(&conn, ev).unwrap();
        }

        let want_visible = vec!["su_act".to_string(), "su_drf".to_string()];
        let sort = |v: &mut Vec<String>| {
            v.sort();
            v.clone()
        };

        // 1) BM25（FTS 投影口径）：查询词命中全部五条的 gist，可见性只剩投影存留者
        let mut got: Vec<String> = search(&conn, "ws", "口径", None)
            .unwrap()
            .into_iter()
            .map(|h| h.ref_id)
            .collect();
        assert_eq!(sort(&mut got), want_visible, "BM25 可见性集");

        // 2) 向量召回：superseded/muted/removed 排除（本波修复钉死处）
        let q = crate::embed::embedder::QueryEmbedding {
            vec: vec![1.0, 0.0],
            model_id: "m1".into(),
        };
        let mut got: Vec<String> = crate::embed::embedder::vector_recall(
            &conn,
            "ws",
            &q,
            "2026-12-12T00:00:00.000Z",
            10,
        )
        .unwrap()
        .into_iter()
        .map(|h| h.unit_id)
        .collect();
        assert_eq!(sort(&mut got), want_visible, "向量召回可见性集");

        // 3) 实体扩展（anchored_units）：边全在，可见性由 lifecycle/muted 滤出
        let mut got: Vec<String> = crate::ontology::entity_extract::anchored_units(&conn, "ws", "ent_x", 10)
            .unwrap()
            .into_iter()
            .map(|(id, _, _, _)| id)
            .collect();
        assert_eq!(sort(&mut got), want_visible, "实体扩展可见性集");

        // 4) find_similar（演化同主题判定）：仅 active——draft 排除是设计
        // 一致（supersede WHERE 只作用 active；draft 冲突经 digest adopt_new
        // 转正时消解），不是缺口
        let mut got: Vec<String> = crate::memory::evolves::find_similar(&conn, "ws", "口径一致测试", None)
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(sort(&mut got), vec!["su_act".to_string()], "find_similar 可见性集（仅 active）");
    }
}
#[cfg(test)]
mod cjk_tests {
    use super::*;

    #[test]
    fn cjk_substring_search_via_bigrams() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn.execute_batch(FTS_DDL).unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at)
             VALUES ('su_1', 'ws-cjk', 'learning',
                     '报销审批规则：报销单金额超过 5000 元时，需要总监审批。',
                     'x', 'mcp://test', 'draft', 'verified_memory', 't', 't', 't')",
            [],
        )
        .unwrap();
        rebuild(&conn).unwrap();
        // 二字前缀子串查询（v1 unicode61 下永不匹配）
        let hits = search(&conn, "ws-cjk", "报销", None).unwrap();
        assert_eq!(hits.len(), 1, "CJK 子串查询应命中 bigram 索引");
        assert_eq!(hits[0].lifecycle, "draft");
        assert!(hits[0].snippet.contains("报销"));
        // 词中段子串
        assert_eq!(search(&conn, "ws-cjk", "金额", None).unwrap().len(), 1);
        // 无关词不命中
        assert!(search(&conn, "ws-cjk", "工资", None).unwrap().is_empty());
        // ASCII 词不受影响
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at)
             VALUES ('su_2', 'ws-cjk', 'learning', 'invoice approval above 5000',
                     'x', 'mcp://test', 'active', 'verified_memory', 't', 't', 't')",
            [],
        )
        .unwrap();
        rebuild(&conn).unwrap();
        let hits = search(&conn, "ws-cjk", "invoice", None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].lifecycle, "active");
    }

    #[test]
    fn fts_content_shape() {
        // ASCII 整词保留；CJK 段切 bigram；不得逐字符拆开
        assert_eq!(fts_content("invoice"), "invoice");
        assert_eq!(fts_content("报销单"), "报销 销单");
        let c = fts_content("hello 世界 foo");
        assert!(c.contains("hello") && c.contains("世界") && c.contains("foo"));
        assert!(!c.contains("h e l l o"));
    }
}

#[cfg(test)]
mod decay_tests {
    use super::*;

    fn rfc3339_days_ago(days: i64) -> String {
        (chrono::Utc::now() - chrono::Duration::days(days))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    /// 铁律 2：Episodic 30 天半衰期。
    #[test]
    fn episodic_decay_half_life_30_days() {
        assert!((episodic_decay_factor(&rfc3339_days_ago(0)) - 1.0).abs() < 1e-9);
        let f30 = episodic_decay_factor(&rfc3339_days_ago(30));
        assert!((f30 - 0.5).abs() < 1e-6, "30 天 → 0.5，实得 {f30}");
        let f90 = episodic_decay_factor(&rfc3339_days_ago(90));
        assert!((f90 - 0.125).abs() < 1e-6, "90 天 → 0.125，实得 {f90}");
        // fail-open：垃圾时间戳/未来时间不衰减
        assert_eq!(episodic_decay_factor("t"), 1.0);
        assert_eq!(episodic_decay_factor(""), 1.0);
        assert_eq!(episodic_decay_factor(&rfc3339_days_ago(-5)), 1.0);
    }

    /// 回归：`input_json` 必须与 `actual_outcome` 一起进索引。
    /// 旧投影用 `coalesce(actual_outcome, expected_outcome, input_json)` 只取
    /// 一个字段，actual_outcome 非空时 input_json 完全不进索引——实测占
    /// 2857 条 trace 的 2767 条（97%），agent「执行过什么命令」不可检索。
    #[test]
    fn trace_projection_indexes_input_and_outcome_together() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn.execute_batch(FTS_DDL).unwrap();

        // 命令词只在 input_json，结果词只在 actual_outcome
        conn.execute(
            "INSERT INTO event_traces
             (id, stream_id, seq, workspace_id, caller_id, event_type, actor,
              input_json, expected_outcome, actual_outcome, created_at, origin_uri)
             VALUES ('tr_io', 'stream-io', 1, 'ws-io', 'claude-code', 'tool_result',
                     'test',
                     '{\"command\": \"ZEBRACHECK --verify\"}', '',
                     'ZEBRAOUTPUT finished ok', ?1, '')",
            params![rfc3339_days_ago(0)],
        )
        .unwrap();
        rebuild(&conn).unwrap();

        let raw = conn
            .query_row(
                "SELECT raw FROM search_fts WHERE ref_id='tr_io' AND kind='trace'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        assert!(
            raw.contains("ZEBRACHECK"),
            "input_json must be indexed even when actual_outcome is present; raw={raw}"
        );
        assert!(
            raw.contains("ZEBRAOUTPUT"),
            "actual_outcome must still be indexed; raw={raw}"
        );

        // 两侧词元都能检索到同一条
        for q in ["ZEBRACHECK", "ZEBRAOUTPUT"] {
            let hits = search(&conn, "ws-io", q, None).unwrap();
            assert!(
                hits.iter().any(|h| h.ref_id == "tr_io"),
                "{q} must retrieve tr_io"
            );
        }
    }

    /// 回归：trace 命中必须携带溯源。agent 会话记忆的「出处」是
    /// `caller_id@stream_id`（哪次会话、哪个宿主），而
    /// `event_traces.origin_uri` 对真实数据恒为空串，不能兜底。
    /// 曾经 trace 命中的 source 恒为 NULL，调用方无从归因。
    #[test]
    fn trace_hits_carry_caller_and_stream_provenance() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn.execute_batch(FTS_DDL).unwrap();

        let now = rfc3339_days_ago(0);
        // 有 caller_id：拼成 caller@stream
        conn.execute(
            "INSERT INTO event_traces
             (id, stream_id, seq, workspace_id, caller_id, event_type, actor,
              input_json, actual_outcome, created_at, origin_uri)
             VALUES ('tr_a', 'stream-aaa', 1, 'ws-src', 'claude-code', 'tool_result',
                     'test', '{}', '松果体 导出', ?1, '')",
            params![now],
        )
        .unwrap();
        // 无 caller_id：只出 stream_id，不留悬挂的 '@'
        conn.execute(
            "INSERT INTO event_traces
             (id, stream_id, seq, workspace_id, caller_id, event_type, actor,
              input_json, actual_outcome, created_at, origin_uri)
             VALUES ('tr_b', 'stream-bbb', 1, 'ws-src', '', 'turn',
                     'test', '{}', '松果体 导出', ?1, '')",
            params![now],
        )
        .unwrap();
        rebuild(&conn).unwrap();

        let hits = search(&conn, "ws-src", "松果体", None).unwrap();
        let src_of = |id: &str| {
            hits.iter()
                .find(|h| h.ref_id == id)
                .and_then(|h| h.source.clone())
        };
        assert_eq!(
            src_of("tr_a").as_deref(),
            Some("claude-code@stream-aaa"),
            "trace hit must expose caller@stream"
        );
        assert_eq!(
            src_of("tr_b").as_deref(),
            Some("stream-bbb"),
            "empty caller_id must not leave a dangling separator"
        );
    }

    /// 检索排序：旧情景沉底、语义规则不衰减、LIMIT 按衰减后口径截断。
    #[test]
    fn search_decays_old_episodic_not_semantic() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        conn.execute_batch(FTS_DDL).unwrap();

        // 同内容三行：90 天前 trace、当下 trace、90 天前 learning 语义单元
        for (id, created) in [("tr_old", rfc3339_days_ago(90)), ("tr_new", rfc3339_days_ago(0))] {
            conn.execute(
                "INSERT INTO event_traces
                 (id, stream_id, seq, workspace_id, event_type, actor, input_json,
                  actual_outcome, created_at, origin_uri)
                 VALUES (?1, ?1, 1, 'ws-decay', 'tool_result', 'test', '{}',
                         '松果体 导出', ?2, 'test://decay')",
                params![id, created],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('su_old', 'ws-decay', 'learning', '松果体 导出', 'x',
                     'test://decay', 'active', ?1, ?1, ?1)",
            params![rfc3339_days_ago(90)],
        )
        .unwrap();
        rebuild(&conn).unwrap();

        let hits = search(&conn, "ws-decay", "松果体", None).unwrap();
        assert_eq!(hits.len(), 3);
        let rank_of = |id: &str| hits.iter().find(|h| h.ref_id == id).unwrap().rank;
        let fresh = rank_of("tr_new");
        let semantic = rank_of("su_old");
        let old = rank_of("tr_old");
        // 未衰减的两行 rank 相同（同内容 bm25 原值，负值）；旧 trace 被 90 天
        // 半衰期衰减 ~0.125x 向 0 收缩 → 沉底
        assert!((fresh - semantic).abs() < 1e-6, "learning 语义单元不应衰减");
        assert!(
            old > fresh && old.abs() < fresh.abs() * 0.5,
            "90 天旧 trace rank 应被衰减向 0 收缩（期望 ~0.125x 量级），实得 fresh={fresh} old={old}"
        );
        let pos_old = hits.iter().position(|h| h.ref_id == "tr_old").unwrap();
        assert_eq!(pos_old, 2, "旧情景必须沉底");

        // LIMIT 截断按衰减后口径：limit=2 时旧 trace 出局
        let hits2 = search(&conn, "ws-decay", "松果体", Some(2)).unwrap();
        assert_eq!(hits2.len(), 2);
        assert!(hits2.iter().all(|h| h.ref_id != "tr_old"));
    }

    /// 实体辅助检索：查询命中实体名而单元词面不命中 → 锚定单元补召回
    /// （via_entity 归因）；查询不命中实体 → 无扩展。
    #[test]
    fn search_expands_entity_anchored_units() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        ensure_search_table(&conn).unwrap();
        conn.execute(
            "INSERT INTO semantic_units (id, workspace_id, unit_type, gist, delta, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('u0', 'ws', 'context', '采购制度说明', '', 'x', 'ingest://doc.md#0', 'active', 't', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO search_fts (kind, ref_id, workspace_id, content, raw)
             VALUES ('semantic', 'u0', 'ws', '采购制度说明', '采购制度说明')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('e1', 'ws', '组织', 'ACME', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
             VALUES ('ce1', 'ws', 'u0', 'e1', 'ontology_anchor', 'mentions', 't')",
            [],
        )
        .unwrap();
        let hits = search(&conn, "ws", "ACME 发布", None).unwrap();
        assert_eq!(hits.len(), 1, "锚定单元补召回（词面零重叠）");
        assert_eq!(hits[0].ref_id, "u0");
        assert_eq!(hits[0].via_entity.as_deref(), Some("ACME"));
        assert!(
            search(&conn, "ws", "毫不相关查询", None).unwrap().is_empty(),
            "查询不命中实体 → 无扩展"
        );
    }
}
