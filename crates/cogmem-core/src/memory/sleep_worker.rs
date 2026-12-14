//! 睡眠巩固 Worker（SPEC §3.4、PRD「夜间知识结晶与技能沙箱盲测」）。
//!
//! 三件事（全部经 Writer Actor 单写者串行，投影走 RYOW Outbox）：
//! 1. **知识结晶**：[`super::triage_distill::crystallize_scan`]；
//! 2. **Skill 晋升**：`tool_chain_runs.success_count >= 3` 的链路，用**真实录像**
//!    （event_traces 记录的输入/期望）在 **Dry-run 沙箱**离线回放——只校验
//!    依赖存在性与必填参数齐备率，**绝不对外部真实系统发 live write**
//!    （SPEC §7 反过度工程边界）——通过并写入 `eval_runs` 才晋升 `verified`；
//! 3. **AI 晨报**：只更新 `ai_brief_md`（`human_pinned_md` 永远 None →
//!    COALESCE 保护人工置顶区）。
//!
//! 让路与熔断（[`SleepGate`]）：前台会话活跃（observe 心跳）或静默期不足时
//! 立即让路；日预算耗尽当日不再巩固。核心库不绑定异步运行时——
//! tokio 任务循环由 server 层持有 `CancellationToken` 驱动。

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::Result;
use crate::memory::surprise_gate::TOOLCHAIN_PROMOTION_SUCCESSES;
use crate::memory::triage_distill;
use crate::store::projection::ProjectionEvent;
use crate::store::working_memory::{self, WorkingMemoryPutReq};

/// 前台静默期：最后一次 observe 后至少静默这么久才允许巩固。
pub const DEFAULT_QUIET_PERIOD: Duration = Duration::from_secs(30);
/// 日预算：每日最多巩固周期数（费用/负载熔断；Zero-LLM 下即任务预算）。
pub const DEFAULT_MAX_CYCLES_PER_DAY: usize = 8;
/// Dry-run 沙箱录像回放截断。
const STEP_INPUT_MAX: usize = 512;

// ──────────────────────────── 让路与预算门 ────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateCheck {
    Allowed,
    ForegroundActive,
    TooRecentActivity,
    DailyBudgetExhausted,
}

/// 睡眠巩固共享门状态（server 持有；observe 心跳写入，worker 周期检查）。
pub struct SleepGate {
    foreground: AtomicBool,
    last_activity_ms: AtomicI64,
    cycles_today: AtomicUsize,
    day: Mutex<String>,
    quiet_period: Duration,
    max_cycles_per_day: AtomicUsize,
    yield_foreground: AtomicBool,
}

impl Default for SleepGate {
    fn default() -> Self {
        Self::new()
    }
}

impl SleepGate {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_QUIET_PERIOD, DEFAULT_MAX_CYCLES_PER_DAY)
    }

    /// 自定义静默期与日预算（测试/宿主配置用）。
    pub fn with_limits(quiet_period: Duration, max_cycles_per_day: usize) -> Self {
        Self {
            foreground: AtomicBool::new(false),
            last_activity_ms: AtomicI64::new(0),
            cycles_today: AtomicUsize::new(0),
            day: Mutex::new(utc_day()),
            quiet_period,
            max_cycles_per_day: AtomicUsize::new(max_cycles_per_day),
            yield_foreground: AtomicBool::new(true),
        }
    }

    /// 运行期策略：日巩固预算（设置页滑块写入）。
    pub fn set_max_cycles_per_day(&self, n: usize) {
        self.max_cycles_per_day.store(n, Ordering::Relaxed);
    }

    pub fn max_cycles_per_day(&self) -> usize {
        self.max_cycles_per_day.load(Ordering::Relaxed)
    }

    /// 运行期策略：是否向前台会话让路（设置页开关写入）。
    pub fn set_yield_foreground(&self, on: bool) {
        self.yield_foreground.store(on, Ordering::Relaxed);
    }

    pub fn yields_foreground(&self) -> bool {
        self.yield_foreground.load(Ordering::Relaxed)
    }

    /// observe 心跳：前台会话活跃。
    pub fn note_activity(&self) {
        self.last_activity_ms.store(now_ms(), Ordering::Relaxed);
    }

    /// 显式前台会话信号（宿主声明"用户正在对话"）。
    pub fn set_foreground(&self, active: bool) {
        self.foreground.store(active, Ordering::Relaxed);
        if active {
            self.note_activity();
        }
    }

    /// 当前是否允许巩固（worker 每 tick 调用）。
    pub fn check(&self) -> GateCheck {
        if self.yield_foreground.load(Ordering::Relaxed)
            && self.foreground.load(Ordering::Relaxed)
        {
            return GateCheck::ForegroundActive;
        }
        let last = self.last_activity_ms.load(Ordering::Relaxed);
        if last > 0 && now_ms() - last < self.quiet_period.as_millis() as i64 {
            return GateCheck::TooRecentActivity;
        }
        let today = utc_day();
        let mut day = self.day.lock().unwrap_or_else(|e| e.into_inner());
        if *day != today {
            *day = today;
            self.cycles_today.store(0, Ordering::Relaxed);
        }
        drop(day);
        if self.cycles_today.load(Ordering::Relaxed)
            >= self.max_cycles_per_day.load(Ordering::Relaxed)
        {
            return GateCheck::DailyBudgetExhausted;
        }
        GateCheck::Allowed
    }

    /// 记一次已执行的巩固周期（日预算扣减）。
    pub fn record_cycle(&self) {
        self.cycles_today.fetch_add(1, Ordering::Relaxed);
    }

    pub fn cycles_today(&self) -> usize {
        self.cycles_today.load(Ordering::Relaxed)
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn utc_day() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

// ──────────────────────────── 巩固周期 ────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct CycleReport {
    pub workspace_id: String,
    pub crystals_created: usize,
    pub skills_promoted: Vec<String>,
    pub skills_failed_dry_run: Vec<String>,
    /// E3 质量门拒绝的链（run_id；单工具重复等，留 eval 痕）
    pub skills_rejected: Vec<String>,
    /// E5 待服务端 LLM 综合覆写 markdown 的技能 id（确定性口径兜底）
    pub synth_candidates: Vec<String>,
    pub eval_runs_written: usize,
    pub brief_updated: bool,
    pub wiki_refreshed: bool,
}

/// 对一个工作区执行完整巩固周期（写路径：Writer Actor 线程内调用）。
pub fn run_cycle(
    conn: &mut Connection,
    workspace_id: &str,
    outbox: &mut Vec<ProjectionEvent>,
) -> Result<CycleReport> {
    let now = crate::store::actor::now_rfc3339();

    // 1) 知识结晶
    let cryst = triage_distill::crystallize_scan(conn, workspace_id, &now, outbox)?;

    // 2) Skill 晋升（Dry-run 沙箱回放 + E3 质量门 + E2 已处理标记）
    let (promoted, failed, rejected, synth_candidates, evals) =
        promote_ready_chains(conn, workspace_id, &now)?;

    // 3) AI 晨报（只动 ai_brief_md）
    let brief_updated = update_ai_brief(conn, workspace_id)?;

    // 4) wiki 主题页：至多每日重算一次（全量 DELETE+INSERT 幂等；日上限
    //    防每 tick 全标签扫描）。旧行为：generate 只挂按需路由，主题页是
    //    某次手动触发的快照——「从最一开始到现在只有一个主题」即此。
    let wiki_refreshed = refresh_wiki_daily(conn, workspace_id)?;

    Ok(CycleReport {
        workspace_id: workspace_id.to_string(),
        crystals_created: cryst.crystals_created,
        skills_promoted: promoted,
        skills_failed_dry_run: failed,
        skills_rejected: rejected,
        synth_candidates,
        eval_runs_written: evals,
        brief_updated,
        wiki_refreshed,
    })
}

/// wiki 主题页日刷新：最近生成不在今天才重算。无活跃记忆直接跳过（无物可
/// 生成，也避免空主题集让 generated_at 恒 NULL 落入每 tick 重试）。已知
/// 边界：有活跃记忆但全无标签/结晶时 generate 产出空主题集，generated_at
/// 仍 NULL → 每 tick 重试（规模化触发器：标签缺失语料变大时补状态列）。
fn refresh_wiki_daily(conn: &mut Connection, workspace_id: &str) -> Result<bool> {
    let active: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units
             WHERE workspace_id = ?1 AND lifecycle_state = 'active'",
            params![workspace_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if active == 0 {
        return Ok(false);
    }
    let last: Option<String> = conn
        .query_row(
            "SELECT MAX(generated_at) FROM wiki_topics WHERE workspace_id = ?1",
            params![workspace_id],
            |r| r.get(0),
        )
        .ok()
        .flatten();
    if last.as_deref().map(|t| t.get(..10).unwrap_or(t)) == Some(utc_day().as_str()) {
        return Ok(false);
    }
    crate::store::wiki::generate(conn, workspace_id)?;
    Ok(true)
}

/// 全部工作区（tool_chain_runs ∪ semantic_units 出现过的 workspace）。
pub fn distinct_workspaces(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT workspace_id FROM tool_chain_runs
         UNION SELECT workspace_id FROM semantic_units
         UNION SELECT workspace_id FROM event_traces",
    )?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    Ok(rows)
}

// ── Skill 晋升：录像回放 Dry-run 沙箱 ──────────────────────────────

struct ChainCandidate {
    run_id: String,
    tool_chain_sig: String,
    success_count: i64,
}

fn promote_ready_chains(
    conn: &Connection,
    workspace_id: &str,
    now: &str,
) -> Result<(Vec<String>, Vec<String>, Vec<String>, Vec<String>, usize)> {
    // 已处理标记（E2，零 schema 变更）：eval_runs.details_json.chain_run_id。
    // 旧行为 passed 假 → promoted_skill_id 不回填 → 候选查询每周期命中同一批
    // 链重放+插 eval（生产实测 446 行全 passed=0 的无界增长循环）。
    let mut stmt = conn.prepare(
        "SELECT id, tool_chain_sig, success_count FROM tool_chain_runs
         WHERE workspace_id = ?1 AND success_count >= ?2 AND promoted_skill_id = ''
           AND NOT EXISTS (
             SELECT 1 FROM eval_runs e
              WHERE e.workspace_id = tool_chain_runs.workspace_id
                AND e.eval_kind = 'skill_dry_run'
                AND json_extract(e.details_json, '$.chain_run_id') = tool_chain_runs.id)",
    )?;
    let candidates: Vec<ChainCandidate> = stmt
        .query_map(params![workspace_id, TOOLCHAIN_PROMOTION_SUCCESSES], |r| {
            Ok(ChainCandidate {
                run_id: r.get(0)?,
                tool_chain_sig: r.get(1)?,
                success_count: r.get(2)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();

    let mut promoted = Vec::new();
    let mut failed = Vec::new();
    let mut rejected = Vec::new();
    let mut synth_candidates = Vec::new();
    let mut evals = 0usize;

    for cand in candidates {
        // E3 质量门（2026-12-14 用户拍板）：单工具重复不是「同一种做法」
        // （生产实证：三连 Bash、三连 memory_propose 都被提为候选）——
        // distinct 工具 < 2 拒绝；拒绝写 eval 留痕，chain_run_id 标记同时
        // 停掉复核循环。
        let distinct: std::collections::HashSet<&str> = cand
            .tool_chain_sig
            .split('>')
            .filter(|s| !s.is_empty())
            .collect();
        if distinct.len() < 2 {
            let details = serde_json::json!({
                "sandbox": "dry-run",
                "tool_chain_sig": cand.tool_chain_sig,
                "chain_run_id": cand.run_id,
                "reason": "single_tool_repeat",
            });
            insert_eval_row(conn, workspace_id, &cand.run_id, false, 0.0, &details, &now)?;
            evals += 1;
            rejected.push(cand.run_id);
            continue;
        }
        let traces = replay_traces(conn, workspace_id, &cand.tool_chain_sig)?;
        // 门口径收紧（2026-12-14 用户拍板）：纯工具名链不进队列——录像既无
        // 本体绑定（object_id/action_id）也无触发文本（query 类键）时，只是
        // 通用工具名的重复（hook 流水的常态形态），不承载「做法」语义；
        // 拒绝留痕，chain_run_id 标记停复核。
        let (trigger, object_id, action_id) = chain_bindings(conn, workspace_id, &traces);
        if trigger.is_empty() && object_id.is_empty() && action_id.is_empty() {
            let details = serde_json::json!({
                "sandbox": "dry-run",
                "tool_chain_sig": cand.tool_chain_sig,
                "chain_run_id": cand.run_id,
                "reason": "pure_tool_chain_no_binding",
            });
            insert_eval_row(conn, workspace_id, &cand.run_id, false, 0.0, &details, &now)?;
            evals += 1;
            rejected.push(cand.run_id);
            continue;
        }
        let (steps_json, passed_steps, total_steps) = dry_run_replay(conn, workspace_id, &traces)?;

        let existing = existing_skill(conn, workspace_id, &cand.tool_chain_sig);
        let is_new = existing.is_none();
        let skill_id = existing.unwrap_or_else(|| format!("sk_{}", ulid::Ulid::new()));

        // E4（2026-12-14）：正文不再灌录像原文（工具输入含命令/路径/文件内容，
        // bloat + 敏感内容滞留技能文本）；录像细节只留 steps_json。
        let skill_md = format!(
            "# 工具链 {}\n\nDry-run 回放 {} 步，通过 {} 步。Dry-run 为结构校验（绑定存在性与录像无错误标记），非真实工具执行。\n\n逐步录像与结论见 steps_json。\n",
            cand.tool_chain_sig, total_steps, passed_steps
        );
        let deps = bindings_deps(conn, workspace_id, &object_id, &action_id);
        let source_ids: Vec<String> = traces.iter().map(|(id, ..)| id.clone()).collect();

        if is_new {
            conn.execute(
                "INSERT INTO procedural_skills
                 (id, workspace_id, name, trigger_description, target_object_id, target_action_id,
                  tool_chain_sig, skill_markdown, recipe_kind, steps_json, bound_deps_json,
                  source_trace_ids_json, state, success_count, version, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'deterministic_steps', ?9, ?10, ?11, 'draft', ?12, 1, ?13)",
                params![
                    skill_id, workspace_id,
                    // E1（2026-12-14）：全 sig 入名——旧 short_sig take(8) 让
                    // Bash>Bash>Bash / Bash>Bash>Write / Bash>Bash>Read 显示成
                    // 同一个「工具链 Bash>Bas」，审阅队列里候选无法区分。
                    format!("工具链 {}", cand.tool_chain_sig),
                    trigger, object_id, action_id, cand.tool_chain_sig, skill_md,
                    steps_json, deps.to_string(), serde_json::to_string(&source_ids)?,
                    cand.success_count, now,
                ],
            )?;
        } else {
            conn.execute(
                "UPDATE procedural_skills
                 SET steps_json = ?3, bound_deps_json = ?4, source_trace_ids_json = ?5,
                     success_count = ?6, updated_at = ?7
                 WHERE id = ?1 AND workspace_id = ?2",
                params![skill_id, workspace_id, steps_json, deps.to_string(),
                         serde_json::to_string(&source_ids)?, cand.success_count, now],
            )?;
        }

        // 写评测记录（晋升证据链，SPEC §3.4「写入 eval_runs 才晋升」）
        let score = if total_steps == 0 {
            0.0
        } else {
            passed_steps as f64 / total_steps as f64
        };
        // E2（2026-12-14）：工具链配方没有本体绑定/触发文本（录像输入是
        // command/file_path 一类），要求 trigger 非空会让 'verified' 对该
        // recipe_kind 永不可达（生产 16 条 draft 全卡死）。质量已由 E3 在
        // 候选阶段把关；此处只看录像完整性。
        let passed = total_steps > 0 && passed_steps == total_steps;
        let details = serde_json::json!({
            "sandbox": "dry-run",
            "tool_chain_sig": cand.tool_chain_sig,
            "chain_run_id": cand.run_id,
            "steps": total_steps,
            "passed_steps": passed_steps,
            "success_count_at_promotion": cand.success_count,
        });
        insert_eval_row(conn, workspace_id, &skill_id, passed, score, &details, &now)?;
        evals += 1;
        // E5：确定性 markdown 可被服务端后 pass 的 LLM 综合覆写
        synth_candidates.push(skill_id.clone());

        if passed {
            conn.execute(
                "UPDATE procedural_skills SET state = 'verified', updated_at = ?3 WHERE id = ?1 AND workspace_id = ?2",
                params![skill_id, workspace_id, now],
            )?;
            conn.execute(
                "UPDATE tool_chain_runs SET promoted_skill_id = ?3 WHERE id = ?1 AND workspace_id = ?2",
                params![cand.run_id, workspace_id, skill_id],
            )?;
            promoted.push(skill_id);
        } else {
            failed.push(skill_id);
        }
    }

    Ok((promoted, failed, rejected, synth_candidates, evals))
}

/// eval_runs 单行写入（晋升证据链 + E2 已处理标记共用）。
fn insert_eval_row(
    conn: &Connection,
    workspace_id: &str,
    target_id: &str,
    passed: bool,
    score: f64,
    details: &serde_json::Value,
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO eval_runs (id, workspace_id, eval_kind, target_id, passed, score, metrics_json, details_json, created_at)
         VALUES (?1, ?2, 'skill_dry_run', ?3, ?4, ?5, '{}', ?6, ?7)",
        params![
            format!("ev_{}", ulid::Ulid::new()),
            workspace_id,
            target_id,
            i64::from(passed),
            score,
            details.to_string(),
            now,
        ],
    )?;
    Ok(())
}

/// 录像：链路的成功轨迹（无错误标记、非 tombstone，按 seq 序）。
/// 失败轨迹留在 event_traces 供分析，不参与沙箱回放。
pub fn replay_traces(
    conn: &Connection,
    workspace_id: &str,
    sig: &str,
) -> Result<Vec<(String, String, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, input_json, expected_outcome, actual_outcome FROM event_traces
         WHERE workspace_id = ?1 AND tool_chain_sig = ?2 AND event_type != 'tombstone'
         ORDER BY seq",
    )?;
    let rows = stmt
        .query_map(params![workspace_id, sig], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    Ok(rows
        .into_iter()
        .filter(|(_, _, expected, actual)| {
            !crate::memory::surprise_gate::local_surprise(
                "tool_result",
                &[actual.as_str(), expected.as_str()],
            )
            .1
        })
        .collect())
}

/// Dry-run 沙箱回放（离线、零 live write）：
/// 逐步校验录像输入在当前本体下仍合法——绑定对象/动作存在、
/// 动作必填参数在录像输入中齐备。返回 (steps_json, passed, total)。
/// `store::skills` 的单技能 Dry-run 复用同一回放核。
pub fn dry_run_replay(
    conn: &Connection,
    workspace_id: &str,
    traces: &[(String, String, String, String)],
) -> Result<(String, usize, usize)> {
    let mut steps = Vec::new();
    let mut passed = 0usize;
    for (i, (trace_id, input_json, expected, actual)) in traces.iter().enumerate() {
        let input: serde_json::Value = serde_json::from_str(input_json).unwrap_or_default();
        let mut step_ok = true;
        let mut issues = Vec::new();

        let object_id = input.get("object_id").and_then(|v| v.as_str());
        let action_id = input.get("action_id").and_then(|v| v.as_str());
        if let Some(obj) = object_id {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM world_objects WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id, obj],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if n == 0 {
                step_ok = false;
                issues.push(format!("对象 {obj} 已不存在"));
            }
        }
        if let Some(act) = action_id {
            let schema: Option<String> = conn
                .query_row(
                    "SELECT input_schema_json FROM world_actions WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id, act],
                    |r| r.get(0),
                )
                .ok();
            match schema {
                None => {
                    step_ok = false;
                    issues.push(format!("动作 {act} 已不存在"));
                }
                Some(s) => {
                    let schema: serde_json::Value = serde_json::from_str(&s).unwrap_or_default();
                    let required: Vec<String> = schema
                        .get("required")
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                        .unwrap_or_default();
                    for key in required {
                        let present = input.get(&key).map(|v| !v.is_null()).unwrap_or(false);
                        if !present {
                            step_ok = false;
                            issues.push(format!("录像输入缺必填参数 {key}"));
                        }
                    }
                }
            }
        }
        // 录像本身必须是成功轨迹（无错误标记）
        if crate::memory::surprise_gate::local_surprise(
            "tool_result",
            &[actual.as_str(), expected.as_str()],
        )
        .1
        {
            step_ok = false;
            issues.push("录像轨迹含错误标记".into());
        }

        if step_ok {
            passed += 1;
        }
        let input_trunc: String = input_json.chars().take(STEP_INPUT_MAX).collect();
        steps.push(serde_json::json!({
            "step": i + 1,
            "trace_id": trace_id,
            "input": input_trunc,
            "replay_passed": step_ok,
            "issues": issues,
        }));
    }
    Ok((serde_json::to_string(&steps)?, passed, traces.len()))
}

/// 链路绑定：从录像输入提取首个非空 object_id/action_id 与触发文本。
fn chain_bindings(
    conn: &Connection,
    workspace_id: &str,
    traces: &[(String, String, String, String)],
) -> (String, String, String) {
    let (mut object_id, mut action_id) = (String::new(), String::new());
    let mut trigger = String::new();
    for (_, input_json, _, _) in traces {
        let Ok(input) = serde_json::from_str::<serde_json::Value>(input_json) else {
            continue;
        };
        if object_id.is_empty() {
            object_id = input.get("object_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        }
        if action_id.is_empty() {
            action_id = input.get("action_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        }
        if trigger.is_empty() {
            for key in ["query", "q", "task", "message", "text"] {
                if let Some(s) = input.get(key).and_then(|v| v.as_str()) {
                    if !s.trim().is_empty() {
                        trigger = s.chars().take(120).collect();
                        break;
                    }
                }
            }
        }
    }
    // 绑定存在性兜底：本体里已消失的绑定不写入 deps（避免 skill 生来即失效）
    let obj_exists = |id: &str, c: &Connection| -> bool {
        c.query_row(
            "SELECT COUNT(*) FROM world_objects WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id, id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
            > 0
    };
    if !object_id.is_empty() && !obj_exists(&object_id, conn) {
        object_id.clear();
    }
    if !action_id.is_empty() {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM world_actions WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id, action_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if n == 0 {
            action_id.clear();
        }
    }
    (trigger, object_id, action_id)
}

/// 绑定依赖指纹：记录绑定时刻的实体版本（依赖失效重验的对照基准）。
fn bindings_deps(
    conn: &Connection,
    workspace_id: &str,
    object_id: &str,
    action_id: &str,
) -> serde_json::Value {
    let version_of = |table: &str, col: &str, id: &str| -> Option<i64> {
        conn.query_row(
            &format!("SELECT {col} FROM {table} WHERE workspace_id = ?1 AND id = ?2"),
            params![workspace_id, id],
            |r| r.get(0),
        )
        .ok()
    };
    let mut deps = Vec::new();
    if !object_id.is_empty() {
        deps.push(serde_json::json!({
            "kind": "object", "id": object_id,
            "version": version_of("world_objects", "schema_version", object_id),
        }));
    }
    if !action_id.is_empty() {
        deps.push(serde_json::json!({
            "kind": "action", "id": action_id,
            "version": version_of("world_actions", "action_version", action_id),
        }));
    }
    serde_json::Value::Array(deps)
}

fn existing_skill(conn: &Connection, workspace_id: &str, sig: &str) -> Option<String> {
    conn.query_row(
        "SELECT id FROM procedural_skills WHERE workspace_id = ?1 AND tool_chain_sig = ?2",
        params![workspace_id, sig],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

// ── AI 晨报（禁改人工置顶区） ──────────────────────────────

/// 「新增记忆」计数口径（2026-12-13 晨报盲区修复）：**今天 born-active** 的
/// 记忆 + **今天经评审转正** 的记忆。旧口径只数前者——agent 提案的 draft
///  born 为 draft、转正日 created_at 已过去，评审驱动的记忆流对晨报永久
///  不可见（五条教训全被数零）。转正识别：epistemics.adoption=digest_promoted
/// （转正路径写入）且 updated_at 为今天且未静音——静音也碰 updated_at 但不
///  改 adoption，被此条件排除。
pub fn count_new_memories(conn: &Connection, workspace_id: &str, today: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM semantic_units
         WHERE workspace_id = ?1 AND unit_type != 'crystal'
           AND lifecycle_state = 'active'
           AND ( date(created_at) = ?2
                 OR ( date(updated_at) = ?2 AND muted = 0
                      AND json_extract(metadata_json, '$.epistemics.adoption') = 'digest_promoted' ) )",
        params![workspace_id, today],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

fn update_ai_brief(conn: &Connection, workspace_id: &str) -> Result<bool> {
    let today = utc_day();
    let new_memories = count_new_memories(conn, workspace_id, &today);
    let crystals: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_units
             WHERE workspace_id = ?1 AND unit_type = 'crystal' AND date(created_at) = ?2",
            params![workspace_id, today],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let verified: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM procedural_skills
             WHERE workspace_id = ?1 AND state = 'verified' AND date(updated_at) = ?2",
            params![workspace_id, today],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let brief = format!(
        "## AI 晨报（{today}，睡眠巩固自动生成）\n\n\
         - 新增记忆：{new_memories} 条\n\
         - 知识结晶：{crystals} 篇\n\
         - 晋升 verified 技能：{verified} 个\n\n\
         > 本区由后台巩固任务维护；人工置顶区不受影响。"
    );

    let current = working_memory::get(conn, workspace_id, "default")?;
    if current.ai_brief_md == brief {
        return Ok(false); // 无变化不打 revision
    }
    working_memory::put(
        conn,
        workspace_id,
        WorkingMemoryPutReq {
            space_id: Some("default".into()),
            human_pinned_md: None, // AI 路径永远禁改置顶区
            ai_brief_md: Some(brief),
            expected_revision: current.revision,
        },
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c
    }

    fn seed_chain_success(c: &mut Connection, i: i64) {
        c.execute(
            "INSERT INTO event_traces
             (id, stream_id, seq, workspace_id, event_type, actor, tool_chain_sig,
              input_json, expected_outcome, actual_outcome, origin_uri, created_at)
             VALUES (?1, 's1', ?2, 'ws', 'tool_result', 'agent', 'Bash>Submit',
                     ?3, 'ok', 'ok', 'o://1', 't')",
            params![
                format!("evt_{i}"),
                i,
                serde_json::json!({
                    "query": "提交紧急备件单",
                    "object_id": "obj_order",
                    "action_id": "act_submit",
                    "amount": 1200
                })
                .to_string()
            ],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tool_chain_runs (id, workspace_id, tool_chain_sig, success_count, first_trace_id, first_seen_at, last_seen_at)
             VALUES ('tcr_1', 'ws', 'Bash>Submit', 1, 'evt_1', 't', 't')
             ON CONFLICT(workspace_id, tool_chain_sig) DO UPDATE SET success_count = success_count + 1",
            [],
        )
        .unwrap();
    }

    fn seed_ontology(c: &mut Connection) {
        c.execute(
            "INSERT INTO world_objects (id, workspace_id, system_id, name, display_name, primary_key, fields_json, updated_at)
             VALUES ('obj_order', 'ws', 'erp', 'order', '单据', 'id', '[]', 't')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO world_actions (id, workspace_id, object_id, action_name, risk_level, requires_confirmation, input_schema_json)
             VALUES ('act_submit', 'ws', 'obj_order', 'submit', 'low', 0, '{\"required\": [\"amount\"]}')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn three_successes_dry_run_promotes_skill_to_verified() {
        let mut c = conn();
        seed_ontology(&mut c);
        for i in 1..=3 {
            seed_chain_success(&mut c, i);
        }
        let mut outbox = Vec::new();
        let rep = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert_eq!(rep.skills_promoted.len(), 1);
        assert!(rep.skills_failed_dry_run.is_empty());
        assert_eq!(rep.eval_runs_written, 1);
        assert!(rep.brief_updated);

        let state: (String, String) = c
            .query_row(
                "SELECT state, trigger_description FROM procedural_skills",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state.0, "verified");
        assert_eq!(state.1, "提交紧急备件单");

        let eval: (i64, String) = c
            .query_row(
                "SELECT passed, eval_kind FROM eval_runs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(eval.0, 1);
        assert_eq!(eval.1, "skill_dry_run");

        // 晋升后不再重复处理
        let rep2 = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert!(rep2.skills_promoted.is_empty());
    }

    #[test]
    fn broken_dependency_blocks_promotion() {
        let mut c = conn();
        // 本体缺失：动作 act_submit 不存在 → 回放失败 → 不晋升
        for i in 1..=3 {
            seed_chain_success(&mut c, i);
        }
        let mut outbox = Vec::new();
        let rep = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert!(rep.skills_promoted.is_empty());
        assert_eq!(rep.skills_failed_dry_run.len(), 1);
        let state: String = c
            .query_row("SELECT state FROM procedural_skills", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "draft");
        // 录像错误轨迹也算失败步骤
    }

    /// E3 质量门（2026-12-14）：单工具重复拒绝——不建技能、eval 留痕
    /// （chain_run_id 标记），第二周期不复核（停掉无界 eval 增长循环）。
    #[test]
    fn single_tool_repeat_chain_is_rejected_without_skill() {
        let mut c = conn();
        c.execute(
            "INSERT INTO tool_chain_runs
               (id, workspace_id, tool_chain_sig, success_count, first_trace_id, first_seen_at, last_seen_at)
             VALUES ('tcr_r1', 'ws', 'Bash>Bash>Bash', 3, 'evt_r1', 't', 't')",
            [],
        )
        .unwrap();
        let mut outbox = Vec::new();
        let rep = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert_eq!(rep.skills_rejected.len(), 1);
        assert!(rep.skills_promoted.is_empty() && rep.skills_failed_dry_run.is_empty());
        let n_skills: i64 = c
            .query_row("SELECT COUNT(*) FROM procedural_skills", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n_skills, 0, "single-tool repeat must not create a skill");
        let (passed, details): (i64, String) = c
            .query_row(
                "SELECT passed, details_json FROM eval_runs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(passed, 0);
        assert!(details.contains("single_tool_repeat") && details.contains("tcr_r1"));

        // 已处理标记：第二周期不再命中该链
        let rep2 = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert_eq!(rep2.eval_runs_written, 0);
    }

    /// E2/E1/E4（2026-12-14）：有绑定（触发文本）的工具链 verified；名字全
    /// sig；正文不灌录像原文；promoted_skill_id 回填。
    #[test]
    fn bound_tool_chain_promotes_with_full_name_and_clean_markdown() {
        let mut c = conn();
        for (i, tool) in ["Bash", "Read", "Bash"].iter().enumerate() {
            c.execute(
                "INSERT INTO event_traces
                 (id, stream_id, seq, workspace_id, event_type, actor, tool_chain_sig,
                  input_json, expected_outcome, actual_outcome, origin_uri, created_at)
                 VALUES (?1, 's1', ?2, 'ws', 'tool_result', 'agent', 'Bash>Read>Bash',
                         ?3, 'ok', 'ok', 'o://1', 't')",
                params![
                    format!("evt_t{i}"),
                    i + 1,
                    format!("{{\"tool\": \"{tool}\", \"input\": \"x\", \"query\": \"跑测试链\"}}")
                ],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO tool_chain_runs
               (id, workspace_id, tool_chain_sig, success_count, first_trace_id, first_seen_at, last_seen_at)
             VALUES ('tcr_t1', 'ws', 'Bash>Read>Bash', 3, 'evt_t0', 't', 't')",
            [],
        )
        .unwrap();
        let mut outbox = Vec::new();
        let rep = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert_eq!(rep.skills_promoted.len(), 1);
        assert_eq!(rep.synth_candidates.len(), 1);
        let (state, name, md, promoted): (String, String, String, String) = c
            .query_row(
                "SELECT s.state, s.name, s.skill_markdown, r.promoted_skill_id
                   FROM procedural_skills s
                   JOIN tool_chain_runs r ON r.tool_chain_sig = s.tool_chain_sig",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(state, "verified", "triggerless chain must reach verified (E2)");
        assert_eq!(name, "工具链 Bash>Read>Bash", "full sig in name (E1)");
        assert!(!promoted.is_empty(), "promoted_skill_id backfilled (E2)");
        assert!(md.contains("steps_json") && !md.contains("\"tool\":"), "no raw recording in body (E4): {md}");
    }

    /// 门口径收紧（2026-12-14 用户拍板）：纯工具名链（录像无本体绑定/触发
    /// 文本）不进队列——拒绝留痕、不建技能、不复核。
    #[test]
    fn pure_tool_chain_never_enters_queue() {
        let mut c = conn();
        for (i, tool) in ["Bash", "Read", "Grep"].iter().enumerate() {
            c.execute(
                "INSERT INTO event_traces
                 (id, stream_id, seq, workspace_id, event_type, actor, tool_chain_sig,
                  input_json, expected_outcome, actual_outcome, origin_uri, created_at)
                 VALUES (?1, 's1', ?2, 'ws', 'tool_result', 'agent', 'Bash>Read>Grep',
                         ?3, 'ok', 'ok', 'o://1', 't')",
                params![format!("evt_p{i}"), i + 1, format!("{{\"tool\": \"{tool}\", \"input\": \"x\"}}")],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO tool_chain_runs
               (id, workspace_id, tool_chain_sig, success_count, first_trace_id, first_seen_at, last_seen_at)
             VALUES ('tcr_p1', 'ws', 'Bash>Read>Grep', 3, 'evt_p0', 't', 't')",
            [],
        )
        .unwrap();
        let mut outbox = Vec::new();
        let rep = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert_eq!(rep.skills_rejected.len(), 1);
        assert!(rep.skills_promoted.is_empty());
        let n_skills: i64 = c
            .query_row("SELECT COUNT(*) FROM procedural_skills", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n_skills, 0, "pure tool-name chain must not enter the queue");
        let details: String = c
            .query_row("SELECT details_json FROM eval_runs", [], |r| r.get(0))
            .unwrap();
        assert!(details.contains("pure_tool_chain_no_binding"), "{details}");
        let rep2 = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert_eq!(rep2.eval_runs_written, 0);
    }

    #[test]
    fn synth_parse_strips_fences_and_rejects_empty() {
        use crate::cognition::llm::{parse_synth, synth_prompt};
        assert_eq!(
            parse_synth("```markdown\n# 意图\n\n- 第一步\n```").as_deref(),
            Some("# 意图\n\n- 第一步")
        );
        assert_eq!(parse_synth("   "), None);
        assert!(synth_prompt("A>B", "steps").contains("A>B"));
    }

    #[test]
    fn below_threshold_not_promoted() {
        let mut c = conn();
        seed_ontology(&mut c);
        seed_chain_success(&mut c, 1);
        seed_chain_success(&mut c, 2);
        let mut outbox = Vec::new();
        let rep = run_cycle(&mut c, "ws", &mut outbox).unwrap();
        assert!(rep.skills_promoted.is_empty());
        assert!(rep.skills_failed_dry_run.is_empty());
    }

    #[test]
    fn ai_brief_never_touches_human_pinned() {
        let mut c = conn();
        working_memory::ensure_row(&c, "ws", "default").unwrap();
        working_memory::put(
            &c,
            "ws",
            WorkingMemoryPutReq {
                space_id: Some("default".into()),
                human_pinned_md: Some("📌 人工置顶内容".into()),
                ai_brief_md: None,
                expected_revision: 1,
            },
        )
        .unwrap();
        let mut outbox = Vec::new();
        run_cycle(&mut c, "ws", &mut outbox).unwrap();
        let wm = working_memory::get(&c, "ws", "default").unwrap();
        assert_eq!(wm.human_pinned_md, "📌 人工置顶内容", "AI 巩固禁改置顶区");
        assert!(wm.ai_brief_md.contains("AI 晨报"));
    }

    #[test]
    fn gate_yields_to_foreground_and_budget() {
        // 静默期 0：活动心跳不阻断预算断言
        let gate = SleepGate::with_limits(Duration::ZERO, 2);
        assert_eq!(gate.check(), GateCheck::Allowed);
        gate.note_activity();
        assert_eq!(gate.check(), GateCheck::Allowed);
        gate.set_foreground(true);
        assert_eq!(gate.check(), GateCheck::ForegroundActive);
        gate.set_foreground(false);
        // 日预算熔断
        gate.record_cycle();
        gate.record_cycle();
        assert_eq!(gate.check(), GateCheck::DailyBudgetExhausted);

        // 默认配置：observe 心跳后静默期内让路
        let gate2 = SleepGate::new();
        gate2.note_activity();
        assert_eq!(gate2.check(), GateCheck::TooRecentActivity);
    }
}
#[cfg(test)]
mod batch_a_tests {
    use super::*;

    /// wiki 主题重算要 graph_node_stats（004）与 wiki_topics（005）；
    /// 基础 MIGRATIONS（001）不含这两张表。
    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_GRAPH).unwrap();
        c.execute_batch(crate::store::db::MIGRATIONS_WIKI).unwrap();
        c
    }

    fn ins(c: &mut Connection, id: &str, meta: &str, created: &str, updated: &str, muted: i64) {
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, metadata_json,
              lifecycle_state, trust_tier, muted, created_at, updated_at, last_accessed_at)
             VALUES (?1, 'ws', 'learning', 'g', 'x', 'o', ?2, 'active', 'verified_memory', ?3, ?4, ?5, ?5)",
            params![id, meta, muted, created, updated],
        )
        .unwrap();
    }

    /// 晨报口径：born-active 今天 + digest_promoted 今天转正计入；
    /// 仅被静音触碰的旧记忆与未触碰旧记忆不计入。
    #[test]
    fn count_new_memories_criteria() {
        let mut c = conn();
        let now = crate::store::actor::now_rfc3339();
        let today = now[..10].to_string();
        let old = "2026-01-01T00:00:00.000Z";
        ins(&mut c, "su_new", "{}", &now, &now, 0);
        ins(
            &mut c,
            "su_prom",
            r#"{"epistemics":{"adoption":"digest_promoted"}}"#,
            old,
            &now,
            0,
        );
        ins(&mut c, "su_mute", "{}", old, &now, 1);
        ins(&mut c, "su_old", "{}", old, old, 0);
        assert_eq!(count_new_memories(&c, "ws", &today), 2);
    }

    /// wiki 日刷新：有活跃记忆的首次重算（标签产出主题）；同日第二次跳过。
    /// 直测 refresh_wiki_daily 而非 run_cycle——后者带结晶/晋升副作用，
    /// 依赖的 graph_node_stats 表不在内存库迁移集里。
    #[test]
    fn wiki_refresh_daily_gate() {
        let mut c = conn();
        c.execute(
            "INSERT INTO semantic_units
             (id, workspace_id, unit_type, gist, content_sha256, origin_uri, labels_json,
              lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at)
             VALUES ('su_w', 'ws', 'learning', '报销制度', 'x', 'o', '[\"tagA\"]',
                     'active', 'verified_memory', 't', 't', 't')",
            [],
        )
        .unwrap();
        assert!(
            refresh_wiki_daily(&mut c, "ws").unwrap(),
            "first refresh with active memories must regenerate"
        );
        let n_topics: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM wiki_topics WHERE workspace_id='ws'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(n_topics >= 1, "label must produce a topic");
        assert!(
            !refresh_wiki_daily(&mut c, "ws").unwrap(),
            "same-day second refresh must skip"
        );
    }
}
