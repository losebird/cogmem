//! 文档实体抽取锚定（LLM 抽取 + 确定性锚定，知识图谱实体层）。
//!
//! 管道（文档摄取后，由 routes 层异步编排）：`LlmRouter::complete` 从文档抽
//! 关键实体 → [`parse_entities`] 解析 → [`anchor_document_entities`] 按归一化
//! 名去重写 `canonical_entities` + 逐单元名匹配写 `ontology_anchor` 边
//! （unit↔entity），同一次调用顺带抽实体间关系 → 实体↔entity 关系边
//! （kind=关系词）。共享同一实体的单元由此在图谱中连通（unit—entity—unit），
//! 关系边把实体枢纽织成带语义的关系网，自然涌现。
//!
//! Zero-LLM 边界：实体「发现」依赖 LLM（routes 层）；去重 + 锚定匹配
//! （[`anchor_document_entities`]）是确定性名匹配（[`normalize_name`] + 子串
//! 包含），无模型依赖。LLM 不可用则跳过抽取（fail-soft，文档簇仍在，铁律 8）。

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::error::Result;
use crate::ontology::entity_resolver::{bigram_dice, normalize_name, NAME_MERGE_PROPOSAL_THRESHOLD};

/// LLM 抽取出的单个实体（名 + 类型 + 与其他抽取实体的关系）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedEntity {
    pub name: String,
    #[serde(default, rename = "type")]
    pub entity_type: String,
    /// 实体间关系（同一次 LLM 调用顺带产出；缺省 = 无关系）。
    #[serde(default)]
    pub relations: Vec<ExtractedRelation>,
}

/// LLM 抽取的单条实体间关系（目标实体名 + 关系词）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedRelation {
    pub to: String,
    #[serde(default, rename = "type")]
    pub rel_type: String,
}

/// 实体类型兜底（LLM 未给 type 时）。
const DEFAULT_ENTITY_TYPE: &str = "概念";
/// 关系词兜底（LLM 未给 type 时）。
const DEFAULT_RELATION_TYPE: &str = "相关";
/// 锚定/建实体用的最小归一化名长度（低于此视为噪声，不建实体、不锚定）。
const MIN_ANCHOR_NAME_CHARS: usize = 2;
/// ontology_anchor 边置信度（LLM 抽取 + 名精确包含的强证据）。
const ANCHOR_CONFIDENCE: f64 = 0.8;
/// 实体关系边置信度（LLM 语义断言 + 两端确定性解析，证据弱于名包含锚定）。
const RELATION_CONFIDENCE: f64 = 0.7;
/// 反义关系词对：A—r1→B 与 B—r2→A 表达同一事实的双向说法，治理时只留一条。
/// 关系词开放集无法完全受控，curated 小表（按实观测扩展）；确定性归并、无 LLM。
/// 表内词按 [`rel_class`] 规范化后比对（同义组头词），覆盖组内全部成员。
const REVERSE_RELATION_WORDS: &[(&str, &str)] = &[
    ("编排", "被管理于"),
    ("所属", "包含"),
    ("组成", "结合"),
];

/// 同义关系组（curated，组头词 = 规范形；2026-12-15 v2 关系归并收口扩表）：
/// 只收高置信同义簇，按实观测扩展；语义可分的近义（发布/推出）不归并。
/// 归并面仅同向同义对与反义表（[`REVERSE_RELATION_WORDS`]）；同名双向边
/// 永不归并（可能是真对称，归并即误删）。
const SYNONYM_RELATION_GROUPS: &[&[&str]] = &[
    &["所属", "属于", "隶属", "归属"],
    &["包含", "包括"],
    &["等同", "相当于", "等同于"],
    &["演进为", "发展为", "演化为"],
];

/// 关系词规范形（同义组头词；不在组内 = 词自身）。反义比对与同向归并
/// 都先规范化——同义组让反义表/归并覆盖组内全部成员（属于≡所属）。
fn rel_class(word: &str) -> &str {
    SYNONYM_RELATION_GROUPS
        .iter()
        .find(|g| g.iter().any(|w| *w == word))
        .map(|g| g[0])
        .unwrap_or(word)
}

/// 抽取提示词：从文档文本抽关键实体，输出严格 JSON 数组（无解释、无围栏）。
pub fn extraction_prompt(document_text: &str) -> String {
    format!(
        "从以下文档内容抽取关键实体（人名、组织/机构、产品、技术概念、地点等）。\n\
         要求：只输出一个 JSON 数组，每个元素为 {{\"name\": \"实体名\", \"type\": \"类型\", \"relations\": [{{\"to\": \"目标实体名\", \"type\": \"关系词\"}}]}}；\n\
         类型用简练中文词（人/组织/产品/概念/地点 等）；最多 30 个、按重要性排序；\n\
         relations 写本列表实体间的关系（如 人—组织、产品—组织），关系词用简练中文动词（创立/投资/供应/所属 等）；\n\
         只写文本明确支持的关系、没有就省略 relations；\n\
         跳过过于宽泛的常见词（如「内容」「数据」「文档」「技术」）；不要输出任何解释或 markdown 围栏。\n\n\
         文档内容：\n{document_text}"
    )
}

/// 解析 LLM 输出为实体列表。容忍 markdown 围栏与前后噪声：截取首个 `[` 至
/// 末个 `]` 按 JSON 数组解析；无名元素丢弃、空 type 兜底为「概念」。
pub fn parse_entities(llm_output: &str) -> Vec<ExtractedEntity> {
    let s = llm_output.trim();
    let (Some(a), Some(b)) = (s.find('['), s.rfind(']')) else {
        return Vec::new();
    };
    if b <= a {
        return Vec::new();
    }
    let parsed: Vec<serde_json::Value> = serde_json::from_str(&s[a..=b]).unwrap_or_default();
    parsed
        .into_iter()
        .filter_map(|v| {
            let name = v.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            let entity_type = v
                .get("type")
                .and_then(|t| t.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or(DEFAULT_ENTITY_TYPE);
            Some(ExtractedEntity {
                name: name.to_string(),
                entity_type: entity_type.to_string(),
                relations: v
                    .get("relations")
                    .and_then(|r| serde_json::from_value::<Vec<ExtractedRelation>>(r.clone()).ok())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// 锚定报告。
#[derive(Debug, Clone, Serialize)]
pub struct AnchorReport {
    /// 新建 canonical_entities 数。
    pub entities_created: usize,
    /// 复用既有实体数（归一化名命中）。
    pub entities_reused: usize,
    /// 扫描的文档单元数。
    pub units_scanned: usize,
    /// 新增 ontology_anchor 边数（unit↔entity mentions）。
    pub anchor_edges: usize,
    /// 新增实体↔entity 关系边数（edge_kind = 关系词）。
    pub relation_edges: usize,
    /// 治理归并数（反义关系词双向边 + 同向同义边合并）。
    pub relations_merged: usize,
    /// 新建的名称相似合并提案数（entity_merge 入待审队列，不自动合并）。
    pub merge_proposals: usize,
}

/// 抽取实体去重入库 + 文档单元锚定（同步，经写者 Actor 调用）。
///
/// 1. 逐实体按归一化名（canonical_name + aliases）去重：命中 → 复用；否则新建
///    canonical_entity（object_type = LLM 类型）。新建前做名称相似扫描
///    （[`bigram_dice`] ≥ [`NAME_MERGE_PROPOSAL_THRESHOLD`]，与 resolver
///    register_instance 同语义）→ entity_merge 提案入待审队列（不自动合并，
///    批审中心审查；文档实体经 candidate.entity_id 定位，无 xref）。
/// 2. 扫文档单元（origin 前缀 `ingest://{filename}#`、active/draft 未静音），
///    gist+delta 归一化后子串包含匹配实体归一化名（≥ [`MIN_ANCHOR_NAME_CHARS`]）
///    → 写 ontology_anchor 边（unit↔entity，kind='mentions'）。幂等：已存在边跳过。
///
/// 单元扫描在 Rust 做前缀过滤而非 `LIKE 'ingest://{filename}%'`：文件名常含 `_`
/// （LIKE 单字符通配）会误配（与 graph::link_document_chains 同坑）。
pub fn anchor_document_entities(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    entities: &[ExtractedEntity],
    now: &str,
) -> Result<AnchorReport> {
    // 1. 既有实体去重表：归一化名 → entity_id（canonical_name + aliases 都收）；
    //    另收 (id, canonical_name) 列表供新建前的名称相似扫描（别名不参与——
    //    与 resolver 同口径，避免别名误配）
    let mut by_norm: HashMap<String, String> = HashMap::new();
    let mut existing_names: Vec<(String, String)> = Vec::new();
    {
        let mut s = conn.prepare(
            "SELECT id, canonical_name, aliases_json FROM canonical_entities WHERE workspace_id = ?1",
        )?;
        for row in s.query_map(params![workspace_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (id, name, aliases_json) = row?;
            existing_names.push((id.clone(), name.clone()));
            let aliases: Vec<String> =
                serde_json::from_str(&aliases_json).unwrap_or_default();
            for form in std::iter::once(name).chain(aliases) {
                let n = normalize_name(&form);
                if n.chars().count() >= MIN_ANCHOR_NAME_CHARS {
                    by_norm.entry(n).or_insert_with(|| id.clone());
                }
            }
        }
    }

    // 2. 实体去重入库 → (展示名, 归一化名, entity_id)
    let mut created = 0usize;
    let mut reused = 0usize;
    let mut merge_proposals = 0usize;
    let mut resolved: Vec<(String, String, String)> = Vec::new();
    for e in entities {
        let norm = normalize_name(&e.name);
        if norm.chars().count() < MIN_ANCHOR_NAME_CHARS {
            continue; // 过短名视为噪声
        }
        let entity_id = match by_norm.get(&norm) {
            Some(id) => {
                reused += 1;
                id.clone()
            }
            None => {
                let new_id = format!("ent_{}", ulid::Ulid::new());
                conn.execute(
                    "INSERT INTO canonical_entities
                     (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, '[]', '{}', ?5)",
                    params![new_id, workspace_id, e.entity_type, e.name, now],
                )?;
                by_norm.insert(norm.clone(), new_id.clone());
                created += 1;
                // 名称相似合并提案（与 resolver register_instance 同语义：不自动
                // 合并，入待审队列由批审中心人工裁决；实体仍照常入队锚定）
                let mut best: Option<(f64, String, String)> = None;
                for (eid, ename) in &existing_names {
                    let sim = bigram_dice(&norm, &normalize_name(ename));
                    if sim >= NAME_MERGE_PROPOSAL_THRESHOLD
                        && best.as_ref().map(|(s, _, _)| sim > *s).unwrap_or(true)
                    {
                        best = Some((sim, eid.clone(), ename.clone()));
                    }
                }
                if let Some((sim, existing_id, existing_name)) = best {
                    let payload = serde_json::json!({
                        "candidate": {
                            "entity_id": new_id,
                            "canonical_name": e.name,
                            "object_type": e.entity_type,
                        },
                        "existing_entity_id": existing_id,
                        "existing_name": existing_name,
                        "similarity": sim,
                        "basis": "name_similarity_only",
                    });
                    conn.execute(
                        "INSERT INTO world_proposals
                         (id, workspace_id, proposal_kind, target_id, payload_json, reason, origin_uri, confidence, status, created_at, updated_at)
                         VALUES (?1, ?2, 'entity_merge', ?3, ?4, ?5, 'ontology://entity-extract', 0.6, 'pending', ?6, ?6)",
                        params![
                            format!("prop_{}", ulid::Ulid::new()),
                            workspace_id,
                            existing_id,
                            payload.to_string(),
                            format!(
                                "name similarity {sim:.2} >= {NAME_MERGE_PROPOSAL_THRESHOLD:.2} (document entity, no exact name match)"
                            ),
                            now,
                        ],
                    )?;
                    merge_proposals += 1;
                }
                new_id
            }
        };
        resolved.push((e.name.clone(), norm, entity_id));
    }

    // 3. 扫文档单元（Rust 前缀过滤，规避 `_` LIKE 通配误配）
    let prefix = format!("ingest://{filename}#");
    let mut us = conn.prepare(
        "SELECT id, origin_uri, gist, delta FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state IN ('active','draft') AND muted = 0
           AND origin_uri LIKE 'ingest://%'",
    )?;
    let units: Vec<(String, String)> = us
        .query_map(params![workspace_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .filter(|(_, origin, _, _)| origin.starts_with(&prefix))
        .map(|(id, _, gist, delta)| (id, format!("{gist} {}", delta.unwrap_or_default())))
        .collect();

    // 4. 既有 anchor 边（幂等跳过）：mentions 按 (unit,entity)、关系边按
    //    (from,to,关系词) 分集——同对实体允许多种关系词并存。
    let mut existing_mentions: HashSet<(String, String)> = HashSet::new();
    let mut existing_rels: HashSet<(String, String, String)> = HashSet::new();
    {
        let mut es = conn.prepare(
            "SELECT from_id, to_id, edge_kind FROM cognitive_edges
             WHERE workspace_id = ?1 AND edge_family = 'ontology_anchor'",
        )?;
        for row in es.query_map(params![workspace_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            if let Ok((f, t, k)) = row {
                if k == "mentions" {
                    existing_mentions.insert((f, t));
                } else {
                    existing_rels.insert((f, t, k));
                }
            }
        }
    }

    // 5. 逐单元 × 实体 名匹配 → ontology_anchor 边
    let mut edges = 0usize;
    for (unit_id, text) in &units {
        let hay = normalize_name(text);
        for (ename, enorm, entity_id) in &resolved {
            if !hay.contains(enorm.as_str()) {
                continue;
            }
            let pair = (unit_id.clone(), entity_id.clone());
            if existing_mentions.contains(&pair) {
                continue;
            }
            conn.execute(
                "INSERT INTO cognitive_edges
                 (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
                 VALUES (?1, ?2, ?3, ?4, 'ontology_anchor', 'mentions', ?5, ?6, ?7)",
                params![
                    format!("ce_{}", ulid::Ulid::new()),
                    workspace_id,
                    unit_id,
                    entity_id,
                    ANCHOR_CONFIDENCE,
                    format!("LLM抽取实体「{ename}」名匹配锚定"),
                    now,
                ],
            )?;
            existing_mentions.insert(pair);
            edges += 1;
        }
    }

    // 6. 实体↔entity 关系边：两端经同一去重表（既有 + 本批新建）解析；
    //    未解析端/自环跳过；幂等键 (from,to,关系词)，kind = 关系词。
    let mut rel_edges = 0usize;
    for e in entities {
        let Some(eid) = by_norm.get(&normalize_name(&e.name)).cloned() else {
            continue; // 过短名未建实体（步骤 2 已跳过）
        };
        for r in &e.relations {
            let to_name = r.to.trim();
            let tn = normalize_name(to_name);
            if tn.chars().count() < MIN_ANCHOR_NAME_CHARS {
                continue;
            }
            let Some(tid) = by_norm.get(&tn).cloned() else {
                continue; // 目标未解析为实体 → 跳过（不建悬空边）
            };
            if tid == eid {
                continue; // 自环
            }
            let rel_type = if r.rel_type.trim().is_empty() {
                DEFAULT_RELATION_TYPE
            } else {
                r.rel_type.trim()
            };
            let key = (eid.clone(), tid.clone(), rel_type.to_string());
            if existing_rels.contains(&key) {
                continue;
            }
            conn.execute(
                "INSERT INTO cognitive_edges
                 (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
                 VALUES (?1, ?2, ?3, ?4, 'ontology_anchor', ?5, ?6, ?7, ?8)",
                params![
                    format!("ce_{}", ulid::Ulid::new()),
                    workspace_id,
                    eid,
                    tid,
                    rel_type,
                    RELATION_CONFIDENCE,
                    format!("LLM抽取实体关系「{}—{}—{}」", e.name, rel_type, to_name),
                    now,
                ],
            )?;
            existing_rels.insert(key);
            rel_edges += 1;
        }
    }

    // 7. 治理：同对实体反义关系词双向边只留一条（模型有时同发双向说法）。
    let merged = normalize_relations(conn, workspace_id)?;

    Ok(AnchorReport {
        entities_created: created,
        entities_reused: reused,
        units_scanned: units.len(),
        anchor_edges: edges,
        relation_edges: rel_edges,
        relations_merged: merged,
        merge_proposals,
    })
}

/// 关系边治理（两类确定性归并，均保留 id 较小者、幂等）：
/// 1. 双向反义边——A—r1→B 与 B—r2→A 且 [`is_reverse`]（经 [`rel_class`]
///    规范化后查 [`REVERSE_RELATION_WORDS`]），同对实体只留一条；
/// 2. 同向同义边——同 (from,to) 不同关系词但 [`rel_class`] 相同
///    （如 属于/所属 并存），只留一条；幸存边改写为同义组头词
///    （标签与插入序解耦，幂等）。
/// 非反义双向边与单向边不动。返回归并条数。锚定 pass 末尾与回填端点调用
/// （治理存量重复）。
pub fn normalize_relations(conn: &Connection, workspace_id: &str) -> Result<usize> {
    let mut stmt = conn.prepare(
        "SELECT id, from_id, to_id, edge_kind FROM cognitive_edges
         WHERE workspace_id = ?1 AND edge_family = 'ontology_anchor' AND edge_kind <> 'mentions'
         ORDER BY id",
    )?;
    let mut edges: Vec<(String, String, String, String)> = Vec::new();
    for row in stmt.query_map(params![workspace_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        edges.push(row?);
    }
    let is_reverse = |a: &str, b: &str| -> bool {
        let (ra, rb) = (rel_class(a), rel_class(b));
        REVERSE_RELATION_WORDS
            .iter()
            .any(|&(x, y)| (x == ra && y == rb) || (x == rb && y == ra))
    };
    let mut doomed: HashSet<usize> = HashSet::new();
    for i in 0..edges.len() {
        if doomed.contains(&i) {
            continue;
        }
        let (_, f1, t1, k1) = &edges[i];
        for j in (i + 1)..edges.len() {
            if doomed.contains(&j) {
                continue;
            }
            let (_, f2, t2, k2) = &edges[j];
            // 同向同义（同对实体、规范形相同、词不同）或 双向反义
            let same_dir_synonym = f2 == f1 && t2 == t1 && k1 != k2 && rel_class(k1) == rel_class(k2);
            let cross_dir_reverse = f2 == t1 && t2 == f1 && is_reverse(k1, k2);
            if same_dir_synonym || cross_dir_reverse {
                doomed.insert(j);
            }
        }
    }
    // 规范头词：幸存边 edge_kind 改写为同义组头词——标签与插入序解耦
    // （否则同对边先插谁谁留名，图谱标签不稳定）；幂等（头词自身不重写）。
    for (i, (id, _, _, k)) in edges.iter().enumerate() {
        if doomed.contains(&i) {
            continue;
        }
        let head = SYNONYM_RELATION_GROUPS
            .iter()
            .find(|g| g.iter().any(|w| *w == k.as_str()))
            .map(|g| g[0]);
        if let Some(head) = head.filter(|h| *h != k.as_str()) {
            conn.execute(
                "UPDATE cognitive_edges SET edge_kind = ?1 WHERE id = ?2",
                params![head, id],
            )?;
        }
    }
    for idx in doomed.iter() {
        conn.execute(
            "DELETE FROM cognitive_edges WHERE id = ?1",
            params![edges[*idx].0],
        )?;
    }
    Ok(doomed.len())
}

/// 拼文档单元 gist 为抽取输入（origin 前缀 `ingest://{filename}#`、按 id 序
/// ≈ 文档序），封顶 `max_chars`（上下文友好）。抽取用 gist 控成本，锚定
/// （[`anchor_document_entities`]）扫全文——两者口径有意不同。
pub fn document_extraction_text(
    conn: &Connection,
    workspace_id: &str,
    filename: &str,
    max_chars: usize,
) -> Result<String> {
    let prefix = format!("ingest://{filename}#");
    let mut stmt = conn.prepare(
        "SELECT origin_uri, gist FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state IN ('active','draft') AND muted = 0
           AND origin_uri LIKE 'ingest://%' ORDER BY id",
    )?;
    let mut parts: Vec<String> = Vec::new();
    let mut total = 0usize;
    for row in stmt.query_map(params![workspace_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (origin, gist) = row?;
        if !origin.starts_with(&prefix) {
            continue; // Rust 前缀过滤（规避文件名 `_` 的 LIKE 通配）
        }
        if total >= max_chars {
            break;
        }
        total += gist.chars().count();
        parts.push(gist);
    }
    Ok(parts.join("\n"))
}

/// 查询→实体匹配的单条结果。
#[derive(Debug, Clone)]
pub struct EntityMatch {
    pub id: String,
    pub name: String,
    pub object_type: String,
}

/// 查询→实体匹配（确定性、零 LLM，实体辅助检索用）：归一化查询与
/// canonical_name/aliases 双向包含——精确 > 查询提及实体名 > 实体名含查询
/// （前缀输入）。归一化名 < [`MIN_ANCHOR_NAME_CHARS`] 跳过；至多 3 条。
// ── match_entities 工作区别匹配缓存（v2 千级索引化收口，2026-12-14） ────────
// 原先每次调用全表取行 + 逐行 aliases JSON 解析 + 逐形 normalize_name，千级
// 规模是检索热路径成本。缓存 = 签名探针 + 预归一化形态表：签名 =
// (COUNT(*), MAX(updated_at), MIN(id), MAX(id))（走 014 迁移的
// (workspace_id, updated_at) 索引与主键索引），不符即重建——六个写站点无需
// 挂失效钩子。匹配逻辑与旧路径逐字同（精确/包含三档 + 排序封顶），语义不变。
// 单库进程（daemon / MCP 各一库）无跨库污染面；多库同进程（测试）靠四分量
// 签名区分，碰撞概率可忽略。

struct CachedEntity {
    id: String,
    object_type: String,
    name: String,
    /// 归一化名形态（canonical_name + aliases 预 normalize）。
    forms: Vec<String>,
}

struct EntityCache {
    sig: (i64, String, String, String),
    entries: Vec<CachedEntity>,
}

static ENTITY_CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, EntityCache>>> =
    std::sync::OnceLock::new();

fn entity_cache() -> &'static std::sync::Mutex<HashMap<String, EntityCache>> {
    ENTITY_CACHE.get_or_init(Default::default)
}

fn load_cached_entries(conn: &Connection, ws: &str) -> Result<Vec<CachedEntity>> {
    let mut stmt = conn.prepare(
        "SELECT id, object_type, canonical_name, aliases_json
         FROM canonical_entities WHERE workspace_id = ?1",
    )?;
    let mut entries = Vec::new();
    for row in stmt.query_map(params![ws], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        let (id, object_type, name, aliases_json) = row?;
        let aliases: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
        let mut forms = Vec::with_capacity(1 + aliases.len());
        forms.push(normalize_name(&name));
        for a in &aliases {
            forms.push(normalize_name(a));
        }
        entries.push(CachedEntity {
            id,
            object_type,
            name,
            forms,
        });
    }
    Ok(entries)
}

pub fn match_entities(
    conn: &Connection,
    workspace_id: &str,
    query: &str,
) -> Result<Vec<EntityMatch>> {
    let qn = normalize_name(query);
    if qn.chars().count() < MIN_ANCHOR_NAME_CHARS {
        return Ok(Vec::new());
    }
    let sig: (i64, String, String, String) = conn.query_row(
        "SELECT COUNT(*), COALESCE(MAX(updated_at), ''), COALESCE(MIN(id), ''), COALESCE(MAX(id), '')
         FROM canonical_entities WHERE workspace_id = ?1",
        params![workspace_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut guard = entity_cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard
        .get(workspace_id)
        .map(|c| c.sig != sig)
        .unwrap_or(true)
    {
        let entries = load_cached_entries(conn, workspace_id)?;
        guard.insert(
            workspace_id.to_string(),
            EntityCache { sig, entries },
        );
    }
    let entries = &guard[workspace_id].entries;
    let mut out: Vec<(u8, EntityMatch)> = Vec::new();
    for e in entries {
        let best = e
            .forms
            .iter()
            .filter_map(|en| {
                if en.chars().count() < MIN_ANCHOR_NAME_CHARS {
                    return None;
                }
                if en == &qn {
                    Some(0u8)
                } else if qn.contains(en.as_str()) {
                    Some(1)
                } else if en.contains(qn.as_str()) {
                    Some(2)
                } else {
                    None
                }
            })
            .min()
            .unwrap_or(u8::MAX);
        if best < u8::MAX {
            out.push((
                best,
                EntityMatch {
                    id: e.id.clone(),
                    name: e.name.clone(),
                    object_type: e.object_type.clone(),
                },
            ));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    Ok(out.into_iter().take(3).map(|(_, m)| m).collect())
}

/// 实体锚定的单元（active/draft 未静音；文档屏蔽口径与 deep 扩展一致：
/// 明示屏蔽的废止文档 chunk 不因实体召回绕过）。按 importance 降序，
/// 返回 (id, gist 截 200, trust_tier, lifecycle_state)。
pub fn anchored_units(
    conn: &Connection,
    workspace_id: &str,
    entity_id: &str,
    limit: usize,
) -> Result<Vec<(String, String, String, String)>> {
    let now = crate::store::actor::now_rfc3339();
    let mut stmt = conn.prepare(
        "SELECT s.id, substr(s.gist, 1, 200), s.trust_tier, s.lifecycle_state
           FROM cognitive_edges e JOIN semantic_units s ON s.id = e.from_id
          WHERE e.workspace_id = ?1 AND e.edge_family = 'ontology_anchor'
            AND e.edge_kind = 'mentions' AND e.to_id = ?2
            AND s.workspace_id = ?1 AND s.lifecycle_state IN ('active','draft') AND s.muted = 0
            AND (COALESCE(json_extract(s.metadata_json, '$.document_id'), '') = ''
                 OR NOT EXISTS (
                      SELECT 1 FROM ingested_documents d
                       WHERE d.id = json_extract(s.metadata_json, '$.document_id')
                         AND (d.status <> 'active'
                              OR (d.effective_from IS NOT NULL AND d.effective_from > ?3)
                              OR (d.effective_to IS NOT NULL AND d.effective_to <= ?3))))
          ORDER BY s.importance DESC, s.id LIMIT ?4",
    )?;
    let mut out = Vec::new();
    for row in stmt.query_map(params![workspace_id, entity_id, now, limit as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        out.push(row?);
    }
    Ok(out)
}

/// 记忆↔文档实体桥接：对记忆文本做确定性名匹配（[`match_entities`]，零 LLM），
/// 为命中实体写 mentions 边（unit↔entity；幂等：已存在对跳过）。返回新建边数。
/// 记忆创建路径（surprise gate / propose）与回填端点共用同一实现——两点不漂移。
/// 边置信度与文档 mentions 同档（[`ANCHOR_CONFIDENCE`]：名包含是直接证据）。
pub fn anchor_memory_entities(
    conn: &Connection,
    workspace_id: &str,
    unit_id: &str,
    text: &str,
    now: &str,
) -> Result<usize> {
    let matches = match_entities(conn, workspace_id, text)?;
    let mut created = 0usize;
    for m in matches {
        let exists: i64 = conn.query_row(
            "SELECT COUNT(*) FROM cognitive_edges
             WHERE workspace_id = ?1 AND edge_family = 'ontology_anchor'
               AND edge_kind = 'mentions' AND from_id = ?2 AND to_id = ?3",
            params![workspace_id, unit_id, m.id],
            |r| r.get(0),
        )?;
        if exists > 0 {
            continue;
        }
        conn.execute(
            "INSERT INTO cognitive_edges
             (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
             VALUES (?1, ?2, ?3, ?4, 'ontology_anchor', 'mentions', ?5, ?6, ?7)",
            params![
                format!("ce_{}", ulid::Ulid::new()),
                workspace_id,
                unit_id,
                m.id,
                ANCHOR_CONFIDENCE,
                format!("记忆名匹配锚定（实体「{}」）", m.name),
                now,
            ],
        )?;
        created += 1;
    }
    Ok(created)
}

/// 存量记忆实体锚定回填报告。
#[derive(Debug, Clone, Serialize)]
pub struct MemoryAnchorReport {
    /// 扫描的记忆类单元数（fact/preference/learning，active/draft 未静音）。
    pub units_scanned: usize,
    /// 本次新建 ≥1 条锚定边的单元数。
    pub units_anchored: usize,
    /// 新建 mentions 边数。
    pub edges_created: usize,
}

/// 存量记忆锚定回填（确定性、幂等、零 LLM）：扫描全部记忆类单元
/// （fact/preference/learning；文档块 context 由文档路径自管，不扫）逐一名
/// 匹配锚定（[`anchor_memory_entities`] 按对幂等）。覆盖非 gate/propose 路径
/// 创建的记忆（distill 晋升已有创建时钩子，本回填负责钩子上线前的存量；
/// evolves 等）与桥接上线前的存量；实体集增长后重跑可补新命中。不动实体图
/// （只增 mentions 边）。
pub fn backfill_memory_anchors(
    conn: &Connection,
    workspace_id: &str,
    now: &str,
) -> Result<MemoryAnchorReport> {
    let mut stmt = conn.prepare(
        "SELECT id, gist FROM semantic_units
         WHERE workspace_id = ?1 AND unit_type IN ('fact','preference','learning')
           AND lifecycle_state IN ('active','draft') AND muted = 0
           AND id NOT IN (SELECT from_id FROM cognitive_edges
                          WHERE workspace_id = ?1 AND edge_kind = 'mentions')
         ORDER BY id",
    )?;
    let units: Vec<(String, String)> = stmt
        .query_map(params![workspace_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .filter_map(|r| r.ok())
        .collect();
    let mut units_anchored = 0usize;
    let mut edges_created = 0usize;
    for (uid, gist) in &units {
        let n = anchor_memory_entities(conn, workspace_id, uid, gist, now)?;
        if n > 0 {
            units_anchored += 1;
            edges_created += n;
        }
    }
    Ok(MemoryAnchorReport {
        units_scanned: units.len(),
        units_anchored,
        edges_created,
    })
}

/// 枚举全部已落档文档的文件名（origin `ingest://{filename}#…` 去重；Rust 侧
/// 解析规避 `_` LIKE 通配误配，口径与抽取/锚定扫描一致：active/draft 未静音）。
/// 供实体抽取回填（graph 管理端点）：实体特性上线前落档的文档没有实体，
/// 逐一列举后交给后台抽取（锚定幂等，可重复跑）。
pub fn distinct_documents(conn: &Connection, workspace_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT origin_uri FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state IN ('active','draft') AND muted = 0
           AND origin_uri LIKE 'ingest://%'",
    )?;
    let mut docs: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in stmt.query_map(params![workspace_id], |r| r.get::<_, String>(0))? {
        let origin = row?;
        // origin = "ingest://{filename}#{chunk}"：取最后一个 '#' 之前、剥掉 scheme
        let Some((file, _)) = origin.rsplit_once('#') else {
            continue;
        };
        let Some(name) = file.strip_prefix("ingest://").filter(|s| !s.is_empty()) else {
            continue;
        };
        if seen.insert(name.to_string()) {
            docs.push(name.to_string());
        }
    }
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        // anchored_units 的文档屏蔽口径引用 ingested_documents（009 迁移）
        c.execute_batch(crate::store::db::MIGRATIONS_DOCS).unwrap();
        // 实体匹配索引（014 迁移）：match_entities 缓存测试断言索引在位
        c.execute_batch(crate::store::db::MIGRATIONS_ENTITY_MATCH_INDEX).unwrap();
        c
    }

    fn unit(c: &Connection, id: &str, origin: &str, gist: &str, delta: &str) {
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, delta, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'context', ?2, ?3, 'x', ?4, 'active', 't', 't', 't')",
            params![id, gist, delta, origin],
        )
        .unwrap();
    }

    fn ent(name: &str, ty: &str) -> ExtractedEntity {
        ExtractedEntity {
            name: name.into(),
            entity_type: ty.into(),
            relations: Vec::new(),
        }
    }

    #[test]
    fn parse_entities_handles_fences_noise_and_drops_nameless() {
        let out = "```json\n[{\"name\":\"伍培境\",\"type\":\"人\"},{\"name\":\"卷屋科技\",\"type\":\"组织\"}]\n以上";
        let e = parse_entities(out);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].name, "伍培境");
        assert_eq!(e[0].entity_type, "人");
        assert_eq!(e[1].name, "卷屋科技");
        assert!(parse_entities("没有实体").is_empty(), "无数组 → 空");
        assert!(parse_entities("[{\"type\":\"人\"}]").is_empty(), "无名 → 丢弃");
        assert_eq!(parse_entities("[{\"name\":\"X\"}]")[0].entity_type, "概念", "空 type 兜底");
        let with_rel =
            parse_entities("[{\"name\":\"伍培境\",\"type\":\"人\",\"relations\":[{\"to\":\"卷屋科技\",\"type\":\"创立\"}]}]");
        assert_eq!(with_rel[0].relations.len(), 1, "relations 字段解析");
        assert_eq!(
            (with_rel[0].relations[0].to.as_str(), with_rel[0].relations[0].rel_type.as_str()),
            ("卷屋科技", "创立")
        );
        assert!(parse_entities("[{\"name\":\"X\"}]")[0].relations.is_empty(), "缺省 relations 空");
    }

    #[test]
    fn anchor_creates_entities_and_edges_for_matching_units() {
        let c = conn();
        unit(&c, "u0", "ingest://doc.md#0", "伍培境演讲", "伍培境在卷屋科技讲了AI Agent。");
        unit(&c, "u1", "ingest://doc.md#1", "无关页", "这一页完全没提到任何实体。");
        unit(&c, "u2", "ingest://doc.md#2", "公司背景", "卷屋科技有限公司成立于2020年。");

        let rep = anchor_document_entities(
            &c,
            "ws",
            "doc.md",
            &[ent("伍培境", "人"), ent("卷屋科技", "组织")],
            "t",
        )
        .unwrap();
        assert_eq!(rep.entities_created, 2);
        assert_eq!(rep.units_scanned, 3);
        // u0 命中伍培境+卷屋科技(2)、u2 命中卷屋科技(1)、u1 无 → 3 条
        assert_eq!(rep.anchor_edges, 3);

        let cnt: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE workspace_id='ws'
                   AND edge_family='ontology_anchor' AND edge_kind='mentions'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 3);
        let u1: i64 = c
            .query_row("SELECT COUNT(*) FROM cognitive_edges WHERE from_id='u1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(u1, 0, "未提及实体的单元不建边");
    }

    #[test]
    fn anchor_is_idempotent_and_reuses_existing_entities() {
        let c = conn();
        unit(&c, "u0", "ingest://doc.md#0", "伍培境", "伍培境演讲。");
        let ents = [ent("伍培境", "人")];
        let r1 = anchor_document_entities(&c, "ws", "doc.md", &ents, "t").unwrap();
        assert_eq!((r1.entities_created, r1.anchor_edges), (1, 1));
        let r2 = anchor_document_entities(&c, "ws", "doc.md", &ents, "t").unwrap();
        assert_eq!(
            (r2.entities_created, r2.entities_reused, r2.anchor_edges),
            (0, 1, 0),
            "二次：实体复用、边幂等零新增"
        );
    }

    #[test]
    fn anchor_suffix_normalized_and_min_length_guard() {
        // 企业后缀实体名 vs 单元短名：normalize_name 剥后缀 → 匹配
        let c = conn();
        unit(&c, "u0", "ingest://doc.md#0", "卷屋", "卷屋科技的业务。");
        let rep = anchor_document_entities(&c, "ws", "doc.md", &[ent("卷屋科技有限公司", "组织")], "t").unwrap();
        assert_eq!(rep.anchor_edges, 1, "剥后缀实体名应匹配单元文本");

        // 单字实体名：跳过（防噪声）
        let c2 = conn();
        unit(&c2, "u0", "ingest://doc.md#0", "x", "人工智能技术。");
        let rep2 = anchor_document_entities(&c2, "ws", "doc.md", &[ent("智", "概念")], "t").unwrap();
        assert_eq!((rep2.entities_created, rep2.anchor_edges), (0, 0), "单字名跳过");
    }

    #[test]
    fn anchor_only_touches_own_document_units() {
        let c = conn();
        unit(&c, "a0", "ingest://doc-a.md#0", "伍培境", "伍培境在 a 文档。");
        unit(&c, "b0", "ingest://doc-b.md#0", "伍培境", "伍培境也在 b 文档。");
        let rep = anchor_document_entities(&c, "ws", "doc-a.md", &[ent("伍培境", "人")], "t").unwrap();
        assert_eq!(rep.units_scanned, 1, "只扫本文档单元");
        assert_eq!(rep.anchor_edges, 1);
        // b 文档单元未被锚（但共享实体的连通在图谱层由 entity 节点体现）
        let b_edge: i64 = c
            .query_row("SELECT COUNT(*) FROM cognitive_edges WHERE from_id='b0'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(b_edge, 0);
    }

    #[test]
    fn extraction_text_concatenates_doc_gists_and_caps() {
        let c = conn();
        unit(&c, "u0", "ingest://doc.md#0", "甲实体开头", "全文甲。");
        unit(&c, "u1", "ingest://doc.md#1", "乙实体接续", "全文乙。");
        unit(&c, "x0", "ingest://other.md#0", "别的文档", "无关。");
        let text = document_extraction_text(&c, "ws", "doc.md", 1000).unwrap();
        assert!(text.contains("甲实体开头") && text.contains("乙实体接续"));
        assert!(!text.contains("别的文档"), "只拼本文档单元");
        let capped = document_extraction_text(&c, "ws", "doc.md", 5).unwrap();
        assert!(capped.contains("甲实体开头") && !capped.contains("乙实体接续"), "封顶截断");
    }

    #[test]
    fn distinct_documents_lists_each_ingested_doc_once() {
        let c = conn();
        unit(&c, "u0", "ingest://doc-a.md#0", "甲", "甲。");
        unit(&c, "u1", "ingest://doc-a.md#1", "甲2", "甲。");
        unit(&c, "u2", "ingest://doc_b_c.md#0", "乙", "乙。"); // 名含下划线
        unit(&c, "u3", "chat://session#1", "非文档", "无关。"); // 非 ingest origin
        let mut docs = distinct_documents(&c, "ws").unwrap();
        docs.sort();
        assert_eq!(docs, vec!["doc-a.md".to_string(), "doc_b_c.md".to_string()]);
    }

    #[test]
    fn anchor_entity_relations_both_ends_idempotent_and_guards() {
        let c = conn();
        unit(&c, "u0", "ingest://doc.md#0", "伍培境创立卷屋科技", "伍培境于2020年创立卷屋科技。");
        let ents = vec![
            ExtractedEntity {
                name: "伍培境".into(),
                entity_type: "人".into(),
                relations: vec![
                    ExtractedRelation { to: "卷屋科技".into(), rel_type: "创立".into() },
                    ExtractedRelation { to: "不存在公司".into(), rel_type: "投资".into() }, // 未解析端
                    ExtractedRelation { to: "伍培境".into(), rel_type: "自环".into() },      // 自环
                ],
            },
            ExtractedEntity { name: "卷屋科技".into(), entity_type: "组织".into(), relations: vec![] },
        ];
        let rep = anchor_document_entities(&c, "ws", "doc.md", &ents, "t").unwrap();
        assert_eq!(rep.relation_edges, 1, "仅两端都解析的关系写入；未解析端与自环跳过");

        let (kind, conf, reason): (String, f64, String) = c
            .query_row(
                "SELECT edge_kind, confidence, reason FROM cognitive_edges
                 WHERE workspace_id='ws' AND edge_family='ontology_anchor' AND edge_kind='创立'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(kind, "创立");
        assert!((conf - 0.7).abs() < f64::EPSILON, "关系边置信度 0.7（弱于名包含锚定 0.8）");
        assert!(reason.contains("伍培境—创立—卷屋科技"));
        let ends: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges
                 WHERE edge_kind='创立'
                   AND from_id IN (SELECT id FROM canonical_entities)
                   AND to_id IN (SELECT id FROM canonical_entities)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ends, 1, "关系边两端都是实体");

        let rep2 = anchor_document_entities(&c, "ws", "doc.md", &ents, "t").unwrap();
        assert_eq!(rep2.relation_edges, 0, "重跑幂等零新增");
    }

    #[test]
    fn match_cache_rebuilds_on_write_and_index_present() {
        let c = conn();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('e1', 'ws', '人', '伍培境', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        let m = match_entities(&c, "ws", "伍培境").unwrap();
        assert_eq!(m[0].id, "e1", "基线精确匹配");
        // 写入后签名变化 → 缓存重建，新实体即刻可匹配（RYOW）
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('e6', 'ws', '组织', '新卷屋', '[]', '{}', 't2')",
            [],
        )
        .unwrap();
        let m = match_entities(&c, "ws", "新卷屋").unwrap();
        assert_eq!(m[0].id, "e6", "缓存必须在写入后重建");
        // 014 迁移索引在位（取行与签名探针共用）
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type='index' AND name='idx_canonical_entities_ws_updated'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "014 索引必须在位");
    }

    #[test]
    fn normalize_relations_synonym_groups_merge_same_pair_only() {
        let c = conn();
        for (id, name) in [("ea", "伍培境"), ("eb", "卷屋科技"), ("ec", "澜芯X1")] {
            c.execute(
                "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                 VALUES (?1, 'ws', '人', ?2, '[]', '{}', 't')",
                params![id, name],
            )
            .unwrap();
        }
        let seed = |from: &str, to: &str, kind: &str, seq: i64| {
            c.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
                 VALUES (?1, 'ws', ?2, ?3, 'ontology_anchor', ?4, 0.8, 't', 't')",
                params![format!("eg{seq}"), from, to, kind],
            )
            .unwrap();
        };
        seed("ea", "eb", "隶属", 1); // 同向同义对 → 归并留组头
        seed("ea", "eb", "所属", 2);
        seed("ea", "ec", "包括", 3);
        seed("ea", "ec", "包含", 4);
        seed("eb", "ea", "协作", 5); // 同名双向 → 永不归并
        seed("ea", "eb", "协作", 6);
        seed("ea", "eb", "创立", 7); // 非同义同向 → 保留
        seed("ea", "eb", "投资", 8);
        let merged = normalize_relations(&c, "ws").unwrap();
        assert_eq!(merged, 2, "两对同向同义各归并一条");
        let kinds: Vec<String> = c
            .prepare("SELECT edge_kind FROM cognitive_edges WHERE workspace_id='ws' ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            kinds,
            vec!["所属", "包含", "协作", "协作", "创立", "投资"],
            "余边 = 规范头词 + 同名双向 + 非同义"
        );
        // 幂等：重跑零归并
        assert_eq!(normalize_relations(&c, "ws").unwrap(), 0);
    }

    #[test]
    fn match_entities_ranks_and_caps() {
        let c = conn();
        for (id, name, ty) in [
            ("e1", "伍培境", "人"),
            ("e2", "卷屋科技", "组织"),
            ("e3", "AI Agent", "概念"),
            ("e4", "AI Agents", "概念"),
            ("e5", "澜芯X1", "产品"),
        ] {
            c.execute(
                "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
                 VALUES (?1, 'ws', ?2, ?3, '[]', '{}', 't')",
                params![id, ty, name],
            )
            .unwrap();
        }
        let m = match_entities(&c, "ws", "伍培境").unwrap();
        assert_eq!(m[0].id, "e1", "精确匹配");
        let m = match_entities(&c, "ws", "伍培境在卷屋科技的演讲").unwrap();
        assert_eq!(m.len(), 2, "查询提及两实体名");
        let m = match_entities(&c, "ws", "AI").unwrap();
        assert_eq!(m.len(), 2, "前缀输入（实体名含查询）");
        let m = match_entities(&c, "ws", "伍培境 卷屋科技 AI Agent 澜芯").unwrap();
        assert_eq!(m.len(), 3, "至多 3 条");
        assert!(match_entities(&c, "ws", "卷").unwrap().is_empty(), "过短查询不匹配");
    }

    #[test]
    fn anchored_units_order_shield_and_cap() {
        let c = conn();
        c.execute(
            "INSERT INTO ingested_documents (id, workspace_id, filename, status, created_at, updated_at)
             VALUES ('d1', 'ws', 'old.md', 'superseded', 't', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO ingested_documents (id, workspace_id, filename, status, created_at, updated_at)
             VALUES ('d2', 'ws', 'new.md', 'active', 't', 't')",
            [],
        )
        .unwrap();
        let unit_doc = |id: &str, origin: &str, gist: &str, importance: f64, doc: &str| {
            c.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, delta, content_sha256, origin_uri, metadata_json,
                  importance, lifecycle_state, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', 'context', ?2, '', 'x', ?3, ?4, ?5, 'active', 't', 't', 't')",
                params![id, gist, origin, format!("{{\"document_id\":\"{doc}\"}}"), importance],
            )
            .unwrap();
        };
        unit_doc("u0", "ingest://new.md#0", "高重要度单元", 9.0, "d2");
        unit_doc("u1", "ingest://old.md#0", "屏蔽文档单元", 8.0, "d1");
        unit_doc("u2", "ingest://new.md#1", "低重要度单元", 1.0, "d2");
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('e1', 'ws', '概念', '伍培境', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        for (i, uid) in ["u0", "u1", "u2"].iter().enumerate() {
            c.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, created_at)
                 VALUES (?1, 'ws', ?2, 'e1', 'ontology_anchor', 'mentions', 't')",
                params![format!("ce{i}"), uid],
            )
            .unwrap();
        }
        let got = anchored_units(&c, "ws", "e1", 10).unwrap();
        assert_eq!(got[0].0, "u0", "importance 降序");
        assert!(!got.iter().any(|g| g.0 == "u1"), "屏蔽文档单元不召回");
        assert_eq!(anchored_units(&c, "ws", "e1", 1).unwrap().len(), 1, "limit 封顶");
    }

    #[test]
    fn normalize_relations_merges_reverse_synonym_pairs() {
        let c = conn();
        let ins = |id: &str, f: &str, t: &str, k: &str| {
            c.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
                 VALUES (?1, 'ws', ?2, ?3, 'ontology_anchor', ?4, 0.7, 't')",
                params![id, f, t, k],
            )
            .unwrap();
        };
        ins("r_a", "e1", "e2", "编排");
        ins("r_b", "e2", "e1", "被管理于"); // 反义双向 → 归并
        ins("r_c", "e3", "e4", "投资");
        ins("r_d", "e4", "e3", "雇佣"); // 非反义双向 → 不动
        assert_eq!(normalize_relations(&c, "ws").unwrap(), 1);
        let mut left: Vec<String> = c
            .prepare("SELECT edge_kind FROM cognitive_edges WHERE edge_family='ontology_anchor' ORDER BY edge_kind")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        left.sort();
        assert_eq!(
            left,
            vec!["投资".to_string(), "编排".to_string(), "雇佣".to_string()],
            "保留 id 较小者（编排），非反义双向不动"
        );
        assert_eq!(normalize_relations(&c, "ws").unwrap(), 0, "幂等");
    }

    #[test]
    fn normalize_relations_merges_synonyms_and_class_antonyms() {
        let c = conn();
        let ins = |id: &str, f: &str, t: &str, k: &str| {
            c.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, created_at)
                 VALUES (?1, 'ws', ?2, ?3, 'ontology_anchor', ?4, 0.7, 't')",
                params![id, f, t, k],
            )
            .unwrap();
        };
        ins("r1", "e1", "e2", "属于");
        ins("r2", "e1", "e2", "所属"); // 同向同义（属于≡所属）→ 归并
        ins("r3", "e3", "e4", "属于");
        ins("r4", "e4", "e3", "包含"); // 类规范化反义（属于≡所属 ↔ 包含）→ 归并
        ins("r5", "e5", "e6", "投资");
        ins("r6", "e6", "e5", "雇佣"); // 非反义双向 → 不动
        assert_eq!(normalize_relations(&c, "ws").unwrap(), 2);
        let mut left: Vec<String> = c
            .prepare("SELECT edge_kind FROM cognitive_edges WHERE edge_family='ontology_anchor' ORDER BY edge_kind")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        left.sort();
        // 码点序：所(U+6240) < 投(U+6295) < 雇(U+96C7)
        assert_eq!(
            left,
            vec!["所属".to_string(), "所属".to_string(), "投资".to_string(), "雇佣".to_string()],
            "同向同义幸存边改写为组头词（所属），非反义双向不动"
        );
        assert_eq!(normalize_relations(&c, "ws").unwrap(), 0, "幂等");
    }

    #[test]
    fn anchor_self_merges_reverse_synonym_relations() {
        let c = conn();
        unit(&c, "u0", "ingest://doc.md#0", "伍培境与卷屋科技", "伍培境与卷屋科技。");
        let ents = vec![
            ExtractedEntity {
                name: "伍培境".into(),
                entity_type: "人".into(),
                relations: vec![ExtractedRelation { to: "卷屋科技".into(), rel_type: "编排".into() }],
            },
            ExtractedEntity {
                name: "卷屋科技".into(),
                entity_type: "组织".into(),
                relations: vec![ExtractedRelation { to: "伍培境".into(), rel_type: "被管理于".into() }],
            },
        ];
        let rep = anchor_document_entities(&c, "ws", "doc.md", &ents, "t").unwrap();
        assert_eq!(rep.relation_edges, 2, "双向说法先都写入");
        assert_eq!(rep.relations_merged, 1, "治理 pass 归并同事实双向边");
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE edge_family='ontology_anchor' AND edge_kind<>'mentions'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "归并后只剩一条");
    }

    #[test]
    fn anchor_creates_merge_proposal_for_similar_name() {
        let c = conn();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_a', 'ws', '产品', 'Claude Code', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        // "Claude Codes" 归一化 "claudecodes" vs "claudecode" → dice 18/19 ≈ 0.95 ≥ 0.85
        let ents = vec![ExtractedEntity {
            name: "Claude Codes".into(),
            entity_type: "产品".into(),
            relations: vec![],
        }];
        let rep = anchor_document_entities(&c, "ws", "doc.md", &ents, "t").unwrap();
        assert_eq!(rep.entities_created, 1);
        assert_eq!(rep.merge_proposals, 1, "相似名 → entity_merge 提案入队");
        let (kind, target, payload, status): (String, String, String, String) = c
            .query_row(
                "SELECT proposal_kind, target_id, payload_json, status FROM world_proposals",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(kind, "entity_merge");
        assert_eq!(target, "ent_a", "target = 既有实体");
        assert_eq!(status, "pending");
        let pv: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(pv["existing_entity_id"], "ent_a");
        assert_eq!(pv["existing_name"], "Claude Code");
        assert_eq!(pv["basis"], "name_similarity_only");
        assert!(pv["similarity"].as_f64().unwrap() >= 0.85, "{pv}");
        let cand_id = pv["candidate"]["entity_id"].as_str().unwrap();
        assert!(cand_id.starts_with("ent_") && cand_id != "ent_a", "{pv}");
        // 实体仍照常入队锚定（不自动合并）：表内 2 实体
        let n: i64 =
            c.query_row("SELECT COUNT(*) FROM canonical_entities", [], |r| r.get(0))
                .unwrap();
        assert_eq!(n, 2);
        // 幂等：同名重锚 → 去重表命中复用，不再新增提案
        let rep2 = anchor_document_entities(&c, "ws", "doc2.md", &ents, "t").unwrap();
        assert_eq!(rep2.entities_reused, 1);
        assert_eq!(rep2.merge_proposals, 0, "重跑不重复入队");
        let np: i64 =
            c.query_row("SELECT COUNT(*) FROM world_proposals", [], |r| r.get(0))
                .unwrap();
        assert_eq!(np, 1);
    }

    #[test]
    fn anchor_no_proposal_for_dissimilar_name() {
        let c = conn();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_a', 'ws', '人', '伍培境', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        let ents = vec![ExtractedEntity {
            name: "卷屋科技".into(),
            entity_type: "组织".into(),
            relations: vec![],
        }];
        let rep = anchor_document_entities(&c, "ws", "doc.md", &ents, "t").unwrap();
        assert_eq!(rep.entities_created, 1);
        assert_eq!(rep.merge_proposals, 0, "不相似 → 不提案");
        let n: i64 =
            c.query_row("SELECT COUNT(*) FROM world_proposals", [], |r| r.get(0))
                .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn anchor_memory_entities_matches_and_is_idempotent() {
        let c = conn();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_juanwu', 'ws', '组织', '卷屋科技', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        let n = anchor_memory_entities(&c, "ws", "su_mem1", "用户偏好 卷屋科技 的报表格式", "t")
            .unwrap();
        assert_eq!(n, 1, "名匹配命中 → mentions 边");
        let (kind, conf, reason): (String, f64, String) = c
            .query_row(
                "SELECT edge_kind, confidence, reason FROM cognitive_edges WHERE from_id='su_mem1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(kind, "mentions");
        assert_eq!(conf, ANCHOR_CONFIDENCE, "与文档 mentions 同档");
        assert!(reason.contains("卷屋科技"), "{reason}");
        // 幂等：同单元重跑零新增
        assert_eq!(
            anchor_memory_entities(&c, "ws", "su_mem1", "用户偏好 卷屋科技 的报表格式", "t")
                .unwrap(),
            0
        );
        // 无命中：不建边
        assert_eq!(
            anchor_memory_entities(&c, "ws", "su_mem2", "毫不相关的话题", "t").unwrap(),
            0
        );
    }

    #[test]
    fn backfill_memory_anchors_scans_memory_types_excluding_docs() {
        let c = conn();
        c.execute(
            "INSERT INTO canonical_entities (id, workspace_id, object_type, canonical_name, aliases_json, match_keys_json, updated_at)
             VALUES ('ent_juanwu', 'ws', '组织', '卷屋科技', '[]', '{}', 't')",
            [],
        )
        .unwrap();
        for (id, utype, gist, muted) in [
            ("su_m1", "learning", "卷屋科技 的格式偏好", 0),
            ("su_m2", "fact", "卷屋科技 的报表口径", 0),
            ("su_m3", "preference", "毫不相关", 0),
            // 文档单元：backfill 不扫（文档路径自管）
            ("su_d1", "context", "卷屋科技 出现在文档", 0),
            // 静音单元：不扫
            ("su_m4", "fact", "卷屋科技 的格式偏好", 1),
        ] {
            c.execute(
                "INSERT INTO semantic_units
                 (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, muted, created_at, updated_at, last_accessed_at)
                 VALUES (?1, 'ws', ?2, ?3, 'x', 't', 'active', ?4, 't', 't', 't')",
                params![id, utype, gist, muted],
            )
            .unwrap();
        }
        let rep = backfill_memory_anchors(&c, "ws", "t").unwrap();
        assert_eq!(
            rep.units_scanned, 3,
            "fact/preference/learning 全扫；context 与静音不扫"
        );
        assert_eq!(rep.units_anchored, 2, "{rep:?}");
        assert_eq!(rep.edges_created, 2, "{rep:?}");
        let ctx_edges: i64 = c
            .query_row("SELECT COUNT(*) FROM cognitive_edges WHERE from_id='su_d1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ctx_edges, 0, "文档单元不被回填触碰");
        // 幂等重跑：增量跳过已锚定单元（规模化探针修复）——只扫 su_m3
        //（无 mentions 边）；su_m1/su_m2 已锚定不再进名匹配循环
        let rep2 = backfill_memory_anchors(&c, "ws", "t").unwrap();
        assert_eq!(rep2.units_scanned, 1);
        assert_eq!(rep2.units_anchored, 0);
        assert_eq!(rep2.edges_created, 0);
    }
}