//! 知识结晶（PRD「多源规律自动合成」、SPEC §3.4 睡眠巩固的白昼部分）。
//!
//! 当 ≥3 个**独立来源**（不同 `origin_uri`）的语义记忆反复印证同一主题
//! （gist 两两 bigram Dice ≥ [`CRYSTAL_CLUSTER_SIMILARITY`]，或共享主题标签
//! ≥ [`CRYSTAL_LABEL_OVERLAP`]；单链接聚类）时，
//! 确定性合成一篇结构化总结卡片（`unit_type='crystal'`）+
//! `cognitive_edges(family='crystal', kind='crystallized_from')` 血缘边。
//!
//! Zero-LLM：合成是确定性摘录拼接（代表性 gist + 来源清单），
//! LLM 合成属后续增强；结晶幂等（成员签名去重），由 sleep_worker 夜间驱动，
//! 也可经 admin 端点同步触发。

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;
use crate::ontology::entity_resolver::{bigram_dice, normalize_name};
use crate::store::projection::ProjectionEvent;
use crate::store::redact::sha256_hex;

/// 同主题聚类阈值（比 EVOLVES 宽松：结晶允许不同措辞反复印证同一规律；
/// Zero-LLM bigram Dice 在短句上偏低，0.5 为经验值，
/// 后续接 embedding 重排后应替换为向量相似度）。
pub const CRYSTAL_CLUSTER_SIMILARITY: f64 = 0.50;
/// 结晶门槛：独立来源数 ≥ 3（PRD「3 个以上独立来源反复印证」）。
pub const CRYSTAL_MIN_SOURCES: usize = 3;
/// 标签重叠结晶门槛：gist 相似度低于 [`CRYSTAL_CLUSTER_SIMILARITY`] 时，
/// 共享至少该数量的**主题标签**即视为同主题（不同措辞反复印证同一主题，
/// 小底座上 gist 字面相似度过低导致 0 结晶的修复）。
/// `auto:` 前缀标签是来源标记（auto:distill / auto:learn），不计入——
/// 机器生成的泛化标签不得把无关记忆聚成一簇。
pub const CRYSTAL_LABEL_OVERLAP: usize = 2;

#[derive(Debug, Clone, Serialize)]
pub struct CrystallizationReport {
    pub clusters_considered: usize,
    pub crystals_created: usize,
    pub crystal_ids: Vec<String>,
    pub skipped_existing: usize,
}

struct Unit {
    id: String,
    gist: String,
    origin_uri: String,
    norm: String,
    /// 主题标签（剔除 `auto:` 来源标记与空串后排序去重）。
    topics: Vec<String>,
}

/// 共享主题标签数（双方已排序去重；确定性，无随机/无时间参与）。
fn shared_topic_count(a: &[String], b: &[String]) -> usize {
    a.iter().filter(|x| b.contains(x)).count()
}

/// 结晶扫描（写路径：经 Writer Actor 调用；投影事件推入 outbox）。
pub fn crystallize_scan(
    conn: &Connection,
    workspace_id: &str,
    now: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<CrystallizationReport> {
    let mut stmt = conn.prepare(
        "SELECT id, gist, origin_uri, labels_json FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state = 'active' AND muted = 0
           AND unit_type IN ('learning','fact')",
    )?;
    let units: Vec<Unit> = stmt
        .query_map(params![workspace_id], |r| {
            let labels_json: String = r.get(3)?;
            let labels: Vec<String> = serde_json::from_str(&labels_json).unwrap_or_default();
            let mut topics: Vec<String> = labels
                .into_iter()
                .filter(|l| !l.is_empty() && !l.starts_with("auto:"))
                .collect();
            topics.sort();
            topics.dedup();
            Ok(Unit {
                id: r.get(0)?,
                gist: r.get(1)?,
                origin_uri: r.get(2)?,
                norm: String::new(),
                topics,
            })
        })?
        .filter_map(|r| r.ok())
        .map(|mut u| {
            u.norm = normalize_name(&u.gist);
            u
        })
        .collect();

    // 单链接贪心聚类（O(n²)，n 为活跃学习/事实记忆规模，底座定位下可接受）：
    // gist 相似度或主题标签重叠任一成立即同簇
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for (i, u) in units.iter().enumerate() {
        let mut placed = false;
        for cluster in clusters.iter_mut() {
            if cluster.iter().any(|&j| {
                bigram_dice(&u.norm, &units[j].norm) >= CRYSTAL_CLUSTER_SIMILARITY
                    || shared_topic_count(&u.topics, &units[j].topics) >= CRYSTAL_LABEL_OVERLAP
            }) {
                cluster.push(i);
                placed = true;
                break;
            }
        }
        if !placed {
            clusters.push(vec![i]);
        }
    }

    let mut report = CrystallizationReport {
        clusters_considered: clusters.len(),
        crystals_created: 0,
        crystal_ids: vec![],
        skipped_existing: 0,
    };

    for cluster in &clusters {
        if cluster.len() < CRYSTAL_MIN_SOURCES {
            continue;
        }
        let members: Vec<&Unit> = cluster.iter().map(|&i| &units[i]).collect();
        let mut origins: Vec<&str> = members.iter().map(|m| m.origin_uri.as_str()).collect();
        origins.sort();
        origins.dedup();
        if origins.len() < CRYSTAL_MIN_SOURCES {
            continue; // 独立来源不足：同源重复不构成结晶
        }

        let mut ids: Vec<&str> = members.iter().map(|m| m.id.as_str()).collect();
        ids.sort();
        let sig = sha256_hex(ids.join("|").as_bytes());

        // 幂等：同成员签名已结晶 → 跳过
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM semantic_units
                 WHERE workspace_id = ?1 AND unit_type = 'crystal'
                   AND json_extract(metadata_json, '$.crystal_sig') = ?2",
                params![workspace_id, sig],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if exists > 0 {
            report.skipped_existing += 1;
            continue;
        }

        let crystal_id = format!("su_{}", ulid::Ulid::new());
        let rep = &members[0];
        let label: String = rep.gist.chars().take(40).collect();
        let gist = format!(
            "知识结晶: {label}…（{} 个独立来源印证）\n{}",
            origins.len(),
            members
                .iter()
                .map(|m| format!("- [{}] {}", m.origin_uri, m.gist.chars().take(80).collect::<String>()))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let metadata = serde_json::json!({
            "crystal_sig": sig,
            "crystal_label": label,
            "source_ids": ids,
            "origins": origins,
        })
        .to_string();

        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, delta, labels_json, metadata_json,
              importance, confidence, lifecycle_state, trust_tier, origin_uri, content_sha256,
              created_at, updated_at, last_accessed_at)
             VALUES (?1, ?2, 'crystal', ?3, '', '[]', ?4, 0.8, 0.9, 'active', 'verified_memory',
                     'crystal://auto', ?5, ?6, ?6, ?6)",
            params![crystal_id, workspace_id, gist, metadata, sig, now],
        )?;
        for m in &members {
            conn.execute(
                "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
                 VALUES (?5, ?1, ?2, ?3, 'crystal', 'crystallized_from', 0.9, '多源印证结晶', ?4)",
                params![workspace_id, m.id, crystal_id, now, format!("ce_{}", ulid::Ulid::new())],
            )?;
        }
        outbox.push(ProjectionEvent::SemanticUpsert {
            workspace_id: workspace_id.to_string(),
            id: crystal_id.clone(),
            gist: gist.clone(),
            delta: String::new(),
            labels_json: "[]".into(),
        });
        report.crystals_created += 1;
        report.crystal_ids.push(crystal_id);
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn seed(c: &mut Connection, id: &str, gist: &str, origin: &str) {
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'learning', ?2, 'x', ?3, 'active', 't', 't', 't')",
            params![id, gist, origin],
        )
        .unwrap();
    }

    #[test]
    fn three_independent_sources_crystallize_idempotently() {
        let mut c = conn();
        seed(&mut c, "su_a", "报销单必须附发票影像", "doc://手册A#3");
        seed(&mut c, "su_b", "报销单需要附发票影像材料", "doc://手册B#7");
        seed(&mut c, "su_c", "报销单须附发票影像方可提交", "turn://stream-9");

        let mut outbox = Vec::new();
        let rep = crystallize_scan(&mut c, "ws", "t2", &mut outbox).unwrap();
        assert_eq!(rep.crystals_created, 1);
        assert_eq!(outbox.len(), 1);

        let crystals: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM semantic_units WHERE unit_type = 'crystal'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(crystals, 1);
        let edges: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE edge_family = 'crystal' AND edge_kind = 'crystallized_from'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 3);

        // 幂等：再扫一次不重复结晶
        let rep2 = crystallize_scan(&mut c, "ws", "t3", &mut outbox).unwrap();
        assert_eq!(rep2.crystals_created, 0);
        assert_eq!(rep2.skipped_existing, 1);
    }

    #[test]
    fn same_origin_repeats_do_not_crystallize() {
        let mut c = conn();
        // 3 条同 gist 但同一来源 → 独立来源不足
        seed(&mut c, "su_x", "客户偏好 PDF 报表", "doc://same");
        seed(&mut c, "su_y", "客户偏好 PDF 报表", "doc://same");
        seed(&mut c, "su_z", "客户偏好 PDF 报表格式", "doc://same");
        let mut outbox = Vec::new();
        let rep = crystallize_scan(&mut c, "ws", "t", &mut outbox).unwrap();
        assert_eq!(rep.crystals_created, 0);
    }

    #[test]
    fn two_sources_below_threshold() {
        let mut c = conn();
        seed(&mut c, "su_1", "主题甲 规律 一", "o://1");
        seed(&mut c, "su_2", "主题甲 规律 二", "o://2");
        let mut outbox = Vec::new();
        let rep = crystallize_scan(&mut c, "ws", "t", &mut outbox).unwrap();
        assert_eq!(rep.crystals_created, 0);
    }

    fn seed_labeled(c: &mut Connection, id: &str, gist: &str, labels: &str, origin: &str) {
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, labels_json, content_sha256, origin_uri,
              lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'learning', ?2, ?3, 'x', ?4, 'active', 't', 't', 't')",
            params![id, gist, labels, origin],
        )
        .unwrap();
    }

    /// 标签重叠聚类：gist 两两相似度低于结晶阈值（只有标签路径能聚拢），
    /// 共享主题标签 + ≥3 独立来源 → 结晶；再扫幂等。
    #[test]
    fn shared_topic_labels_crystallize_below_gist_threshold() {
        let mut c = conn();
        let gists = [
            "报销需要发票才能走流程",
            "发票是核销的关键凭证",
            "财务审核先看票据齐不齐",
            "缺票的单据一律退回补交",
            "票据归档保留十年备查",
        ];
        let origins = ["doc://a", "doc://b", "turn://c", "doc://d", "turn://e"];
        for (i, (g, o)) in gists.iter().zip(origins.iter()).enumerate() {
            seed_labeled(&mut c, &format!("su_l{i}"), g, "[\"财务\",\"票据\"]", o);
        }
        // 前提自证：两两 bigram Dice 低于结晶阈值——聚类只能走标签重叠路径
        for i in 0..gists.len() {
            for j in (i + 1)..gists.len() {
                let d = bigram_dice(&normalize_name(gists[i]), &normalize_name(gists[j]));
                assert!(
                    d < CRYSTAL_CLUSTER_SIMILARITY,
                    "gist 对 ({i},{j}) dice={d:.2} 不低于阈值，前提不成立"
                );
            }
        }

        let mut outbox = Vec::new();
        let rep = crystallize_scan(&c, "ws", "t2", &mut outbox).unwrap();
        assert!(rep.crystals_created >= 1, "标签重叠应结晶: {rep:?}");

        // 幂等：再扫不重复结晶
        let rep2 = crystallize_scan(&c, "ws", "t3", &mut outbox).unwrap();
        assert_eq!(rep2.crystals_created, 0);
        assert_eq!(rep2.skipped_existing, rep.crystals_created);
    }

    /// `auto:` 来源标记不构成主题重叠：仅共享 auto 标签的无关记忆不聚簇。
    #[test]
    fn auto_labels_never_cluster_unrelated_memories() {
        let mut c = conn();
        seed_labeled(&mut c, "su_a1", "客户偏好 PDF 报表", "[\"auto:distill\"]", "thread://t1");
        seed_labeled(&mut c, "su_a2", "构建产物一律放 dist 目录", "[\"auto:distill\"]", "thread://t2");
        seed_labeled(&mut c, "su_a3", "周报每周五下午发送", "[\"auto:distill\"]", "thread://t3");
        let mut outbox = Vec::new();
        let rep = crystallize_scan(&c, "ws", "t", &mut outbox).unwrap();
        assert_eq!(rep.crystals_created, 0, "auto 来源标记不得聚出无关结晶: {rep:?}");
    }
}