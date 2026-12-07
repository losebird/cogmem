//! 语义演化（SPEC §1.1 `EVOLVES`、PRD「新旧制度条款打架」痛点）：
//! 新知识落档时，同主题的旧 active 记忆被 `superseded`（保留审计链、
//! 退出检索），并写 `cognitive_edges(family='evolves', kind='replaces')`。
//!
//! RYOW：supersede 的同时必须向 Outbox 推 `SemanticRemove`，
//! 否则旧版本仍留在 FTS 里造成「同时召回去年旧规和今年新规」。

use rusqlite::{Connection, params};

use crate::error::Result;
use crate::ontology::entity_resolver::{bigram_dice, normalize_name};
use crate::store::projection::ProjectionEvent;

/// 同主题判定阈值：归一化 gist 的 bigram Dice 系数。
pub const EVOLVES_SIMILARITY: f64 = 0.85;

/// 数值微调判定：骨架（去掉数字后的文本）相同且所有数字相对变化 ≤ 10%
/// 视为「一次性数量/金额微调」——默认不学成规则（SPEC §0.2 理念 3）。
pub const MICRO_ADJUSTMENT_RELATIVE: f64 = 0.10;

/// 主题键：数字抹除（连续数字 → `#`）后再归一化。
/// 「特批金额上限 1000 元」与「特批金额上限 1050 元」是同一主题模板，
/// 数字差异交给 [`is_numeric_micro_adjustment`] 裁决微调还是实质演化；
/// 若用原始文本算 Dice，短文本里的数字差异会直接击穿相似度阈值。
pub fn mask_digits(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_num = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            if !in_num {
                out.push('#');
                in_num = true;
            }
        } else {
            in_num = false;
            out.push(c);
        }
    }
    out
}

/// 找出与 `gist` 同主题的 active 非静音语义单元（不含 `exclude_id`）。
pub fn find_similar(
    conn: &Connection,
    workspace_id: &str,
    gist: &str,
    exclude_id: Option<&str>,
) -> Result<Vec<(String, String)>> {
    let norm = normalize_name(&mask_digits(gist));
    let mut stmt = conn.prepare(
        "SELECT id, gist FROM semantic_units
         WHERE workspace_id = ?1 AND lifecycle_state = 'active' AND muted = 0
           AND unit_type != 'crystal'",
    )?;
    let rows = stmt
        .query_map(params![workspace_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    Ok(rows
        .into_iter()
        .filter(|(id, _)| Some(id.as_str()) != exclude_id)
        .filter(|(_, g)| {
            bigram_dice(&norm, &normalize_name(&mask_digits(g))) >= EVOLVES_SIMILARITY
        })
        .collect())
}

/// supersede 旧单元：状态迁移 + `superseded_by` + evolves/replaces 边 +
/// Outbox `SemanticRemove`（RYOW：旧版本立即退出检索）。
pub fn supersede(
    conn: &Connection,
    outbox: &mut Vec<ProjectionEvent>,
    workspace_id: &str,
    old_id: &str,
    new_id: &str,
    now: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE semantic_units
         SET lifecycle_state = 'superseded', superseded_by = ?3, updated_at = ?4
         WHERE workspace_id = ?1 AND id = ?2 AND lifecycle_state = 'active'",
        params![workspace_id, old_id, new_id, now],
    )?;
    conn.execute(
        "INSERT INTO cognitive_edges (id, workspace_id, from_id, to_id, edge_family, edge_kind, confidence, reason, created_at)
         VALUES (?5, ?1, ?2, ?3, 'evolves', 'replaces', 1.0, '同主题新知识取代旧记忆', ?4)",
        params![workspace_id, old_id, new_id, now, format!("ce_{}", ulid::Ulid::new())],
    )?;
    outbox.push(ProjectionEvent::SemanticRemove {
        workspace_id: workspace_id.to_string(),
        id: old_id.to_string(),
    });
    Ok(())
}

/// 判断两段文本是否为「仅数量/金额微调」：去数字骨架相同，
/// 且按出现序配对的数字相对变化全部 ≤ [`MICRO_ADJUSTMENT_RELATIVE`]。
pub fn is_numeric_micro_adjustment(old_text: &str, new_text: &str) -> bool {
    let (old_skel, old_nums) = split_numbers(old_text);
    let (new_skel, new_nums) = split_numbers(new_text);
    if old_skel != new_skel || old_nums.len() != new_nums.len() || old_nums.is_empty() {
        return false;
    }
    old_nums.iter().zip(&new_nums).all(|(a, b)| {
        let scale = a.abs().max(b.abs());
        if scale < 1e-9 {
            true
        } else {
            (a - b).abs() / scale <= MICRO_ADJUSTMENT_RELATIVE
        }
    })
}

/// 拆出数字序列与去数字骨架（骨架做空白归一）。
fn split_numbers(s: &str) -> (String, Vec<f64>) {
    let mut skel = String::new();
    let mut nums = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() || c == '.' {
            cur.push(c);
        } else {
            if !cur.is_empty() {
                if let Ok(v) = cur.parse::<f64>() {
                    nums.push(v);
                }
                cur.clear();
            }
            if !c.is_whitespace() {
                skel.push(c.to_ascii_lowercase());
            }
        }
    }
    if !cur.is_empty() {
        if let Ok(v) = cur.parse::<f64>() {
            nums.push(v);
        }
    }
    (skel, nums)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn micro_adjustment_detection() {
        assert!(is_numeric_micro_adjustment("特批金额 1000 元", "特批金额 1050 元"));
        assert!(is_numeric_micro_adjustment("order amount 50000", "order amount 52000"));
        // 超过 10% → 实质变化，要学
        assert!(!is_numeric_micro_adjustment("特批金额 1000 元", "特批金额 5000 元"));
        // 骨架不同 → 不是微调
        assert!(!is_numeric_micro_adjustment("特批金额 1000 元", "走 OA 审批 1000 元"));
        // 无数字 → 不算微调
        assert!(!is_numeric_micro_adjustment("先走 OA", "先走 ERP"));
    }

    #[test]
    fn supersede_migrates_state_and_pushes_outbox() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        conn.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, lifecycle_state, created_at, updated_at, last_accessed_at)
             VALUES ('su_old', 'ws', 'learning', '旧规 特批 流程', 'a', 'o', 'active', 't', 't', 't')",
            [],
        )
        .unwrap();

        let mut outbox = Vec::new();
        supersede(&mut conn, &mut outbox, "ws", "su_old", "su_new", "t2").unwrap();
        assert_eq!(outbox.len(), 1);

        let state: (String, Option<String>) = conn
            .query_row(
                "SELECT lifecycle_state, superseded_by FROM semantic_units WHERE id = 'su_old'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state.0, "superseded");
        assert_eq!(state.1.as_deref(), Some("su_new"));

        let edges: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM cognitive_edges WHERE edge_family = 'evolves' AND from_id = 'su_old' AND to_id = 'su_new'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 1);

        // superseded 单元不再被判为同主题候选
        let similar = find_similar(&conn, "ws", "旧规 特批 流程", None).unwrap();
        assert!(similar.is_empty());
    }
}