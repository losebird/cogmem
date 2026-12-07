-- ==========================================
-- 0. 空间与跨工作区显式桥接
-- ==========================================
CREATE TABLE IF NOT EXISTS spaces (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  name TEXT NOT NULL,
  shared_context TEXT NOT NULL DEFAULT '',
  is_default INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS memory_bridges (
  id TEXT PRIMARY KEY,
  source_workspace_id TEXT NOT NULL,
  target_workspace_id TEXT NOT NULL,
  scope_filter TEXT NOT NULL DEFAULT 'beliefs_only',
  created_at TEXT NOT NULL,
  UNIQUE(source_workspace_id, target_workspace_id)
);

-- ==========================================
-- 1. 情景不可变事件流（服务端原子 seq + Blob 卸载 + Tombstone）
-- ==========================================
CREATE TABLE IF NOT EXISTS event_traces (
  id TEXT PRIMARY KEY,
  stream_id TEXT NOT NULL,
  seq INTEGER NOT NULL,                 -- 严格由 Writer Actor 单事务原子自增分配
  workspace_id TEXT NOT NULL,
  caller_id TEXT NOT NULL DEFAULT '',   -- 宿主来源标识，如 'fde-x-desktop' | 'claude-code'
  event_type TEXT NOT NULL,             -- 'turn'|'tool_call'|'tool_result'|'human_edit'|'breakdown'|'impasse'|'tombstone'
  actor TEXT NOT NULL,
  tool_chain_sig TEXT NOT NULL DEFAULT '',
  input_json TEXT NOT NULL DEFAULT '{}', -- 已写前脱敏
  expected_outcome TEXT DEFAULT '',
  actual_outcome TEXT DEFAULT '',        -- <=8KB 摘要；超大卸载至 .artifacts/<sha256>
  artifact_sha256 TEXT NOT NULL DEFAULT '',
  surprise_score REAL NOT NULL DEFAULT 0.0,
  novelty_flag INTEGER NOT NULL DEFAULT 0,
  causal_parents_json TEXT NOT NULL DEFAULT '[]',
  redacted INTEGER NOT NULL DEFAULT 0,
  origin_uri TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(stream_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_traces_gate ON event_traces(workspace_id, surprise_score, novelty_flag, created_at);

-- ==========================================
-- 2. 语义记忆与知识结晶表（Tulving 语义持久层）
-- ==========================================
CREATE TABLE IF NOT EXISTS semantic_units (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  space_id TEXT NOT NULL DEFAULT 'default',
  scope_tier TEXT NOT NULL DEFAULT 'workspace', -- 'company' | 'workspace' | 'personal'
  unit_type TEXT NOT NULL,              -- 'fact'|'preference'|'decision'|'plan'|'learning'|'event'|'context'|'crystal'
  gist TEXT NOT NULL,
  delta TEXT NOT NULL DEFAULT '',
  labels_json TEXT NOT NULL DEFAULT '[]',
  metadata_json TEXT NOT NULL DEFAULT '{}',
  importance REAL NOT NULL DEFAULT 0.5,
  confidence REAL NOT NULL DEFAULT 0.5,
  decay_score REAL NOT NULL DEFAULT 1.0,
  access_count INTEGER NOT NULL DEFAULT 0,
  muted INTEGER NOT NULL DEFAULT 0,
  last_accessed_at TEXT NOT NULL,
  event_time TEXT,
  event_precision TEXT,
  lifecycle_state TEXT NOT NULL DEFAULT 'draft', -- 'draft'|'active'|'superseded'|'archived'|'removed'
  superseded_by TEXT,
  trust_tier TEXT NOT NULL DEFAULT 'verified_memory', -- 'trusted_policy'|'verified_memory'|'untrusted_corpus'
  origin_uri TEXT NOT NULL,
  content_sha256 TEXT NOT NULL,
  embedding_model_id TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sem_active ON semantic_units(workspace_id, space_id, scope_tier, lifecycle_state, muted);

-- ==========================================
-- 3. 语义演化、结晶、血缘与本体锚定边
-- ==========================================
CREATE TABLE IF NOT EXISTS cognitive_edges (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  from_id TEXT NOT NULL,
  to_id TEXT NOT NULL,
  edge_family TEXT NOT NULL,            -- 'evolves' | 'crystal' | 'lineage' | 'ontology_anchor'
  edge_kind TEXT NOT NULL,              -- 'replaces'|'enriches'|'confirms'|'challenges'|'crystallized_from'|'data_flow'|'affordance_enable'|'trust_taint'|'advises_action'|'advises_object'
  confidence REAL NOT NULL DEFAULT 0.8,
  reason TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_edges_from_to ON cognitive_edges(workspace_id, from_id, to_id);

-- ==========================================
-- 4. 程序性技能目录（推荐配方 + 依赖失效追踪；执行权归宿主）
-- ==========================================
CREATE TABLE IF NOT EXISTS procedural_skills (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  name TEXT NOT NULL,
  trigger_description TEXT NOT NULL,
  target_object_id TEXT NOT NULL DEFAULT '',
  target_action_id TEXT NOT NULL DEFAULT '',
  tool_chain_sig TEXT NOT NULL DEFAULT '',
  skill_markdown TEXT NOT NULL,
  recipe_kind TEXT NOT NULL,            -- 'deterministic_steps' | 'prompt_playbook'
  steps_json TEXT,
  bound_deps_json TEXT NOT NULL DEFAULT '[]',
  source_trace_ids_json TEXT NOT NULL DEFAULT '[]',
  state TEXT NOT NULL DEFAULT 'draft',  -- 'draft' | 'verified' | 'needs_reverify' | 'deprecated'
  success_count INTEGER NOT NULL DEFAULT 0,
  failure_count INTEGER NOT NULL DEFAULT 0,
  version INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL
);

-- 批审中心批量操作台账（幂等键去重：同 key 重放返回既有结果）
CREATE TABLE IF NOT EXISTS batch_runs (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  idempotency_key TEXT NOT NULL,
  result_json TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  UNIQUE(workspace_id, idempotency_key)
);

-- 工具链成功台账（Phase 3 双门控）： novelty 工具链计数，
-- 3 次成功后由夜间 sleep_worker 经 Dry-run 沙箱回放晋升 Skill。
CREATE TABLE IF NOT EXISTS tool_chain_runs (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  tool_chain_sig TEXT NOT NULL,
  success_count INTEGER NOT NULL DEFAULT 0,
  first_trace_id TEXT NOT NULL DEFAULT '',
  promoted_skill_id TEXT NOT NULL DEFAULT '',
  first_seen_at TEXT NOT NULL,
  last_seen_at TEXT NOT NULL,
  UNIQUE(workspace_id, tool_chain_sig)
);

-- ==========================================
-- 5. 世界本体（Schema 级）+ 实例级实体消歧（Instance 级）
-- ==========================================
CREATE TABLE IF NOT EXISTS world_objects (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  scope_tier TEXT NOT NULL DEFAULT 'workspace',
  system_id TEXT NOT NULL,
  account_fingerprint TEXT NOT NULL DEFAULT '',
  name TEXT NOT NULL,
  display_name TEXT NOT NULL,
  aliases_json TEXT NOT NULL DEFAULT '[]',
  primary_key TEXT NOT NULL,
  fields_json TEXT NOT NULL,
  schema_version INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS world_links (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  from_object_id TEXT NOT NULL,
  to_object_id TEXT NOT NULL,
  relation TEXT NOT NULL,
  from_field TEXT NOT NULL,
  to_field TEXT NOT NULL,
  cardinality TEXT NOT NULL DEFAULT '1:N',
  origin TEXT NOT NULL DEFAULT 'schema',
  status TEXT NOT NULL DEFAULT 'active'
);

CREATE TABLE IF NOT EXISTS canonical_entities (
  id TEXT PRIMARY KEY,                  -- 'ent_<ulid>'
  workspace_id TEXT NOT NULL,
  object_type TEXT NOT NULL,
  canonical_name TEXT NOT NULL,
  aliases_json TEXT NOT NULL DEFAULT '[]',
  match_keys_json TEXT NOT NULL DEFAULT '{}', -- 如 {"tax_id":"914403..."}
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS entity_xref (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  canonical_entity_id TEXT NOT NULL,
  system_id TEXT NOT NULL,
  object_id TEXT NOT NULL,
  external_pk TEXT NOT NULL,
  confidence REAL NOT NULL DEFAULT 1.0,
  verified INTEGER NOT NULL DEFAULT 0,
  UNIQUE(workspace_id, system_id, object_id, external_pk)
);
CREATE INDEX IF NOT EXISTS idx_xref_canon ON entity_xref(workspace_id, canonical_entity_id);

CREATE TABLE IF NOT EXISTS world_actions (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  object_id TEXT NOT NULL,
  action_name TEXT NOT NULL,
  risk_level TEXT NOT NULL,             -- 'low' | 'medium' | 'high' | 'critical'
  requires_confirmation INTEGER NOT NULL DEFAULT 1,
  input_schema_json TEXT NOT NULL,
  rule_fields_json TEXT NOT NULL DEFAULT '[]',
  preconditions_json TEXT NOT NULL DEFAULT '[]',
  hateoas_hint TEXT NOT NULL DEFAULT '',
  action_version INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS world_policies (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  scope_tier TEXT NOT NULL DEFAULT 'company', -- 'company' > 'workspace' > 'personal'（下级只收紧不放宽）
  effect TEXT NOT NULL DEFAULT 'require', -- 'deny' | 'require' | 'warn'
  title TEXT NOT NULL,
  rule_text TEXT NOT NULL,
  rule_expr_json TEXT,                  -- datalogic-rs::compileChecked() 验证过的 JSONLogic
  target_object_id TEXT,
  target_action_id TEXT,
  doc_uri TEXT NOT NULL,
  effective_from TEXT,
  effective_to TEXT,
  supersedes_id TEXT,
  policy_version INTEGER NOT NULL DEFAULT 1,
  lifecycle_state TEXT NOT NULL DEFAULT 'draft',
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS world_proposals (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  proposal_kind TEXT NOT NULL,          -- 'alias' | 'link' | 'entity_merge' | 'policy' | 'precondition' | 'auto_rule_from_impasse'
  target_id TEXT NOT NULL DEFAULT '',
  payload_json TEXT NOT NULL,
  reason TEXT NOT NULL DEFAULT '',
  origin_uri TEXT NOT NULL DEFAULT '',
  confidence REAL NOT NULL DEFAULT 0.5,
  status TEXT NOT NULL DEFAULT 'pending',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

-- ==========================================
-- 6. 持久化中断（按 caller_id 隔离）、分节工作记忆与评测
-- ==========================================
CREATE TABLE IF NOT EXISTS pending_interventions (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  caller_id TEXT NOT NULL DEFAULT '',
  session_id TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL,                   -- 'impasse' | 'precheck_advisory'
  mode TEXT NOT NULL DEFAULT 'breakdown',
  payload_json TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending', -- 'pending' | 'resolved' | 'expired' | 'cancelled'
  idempotency_key TEXT NOT NULL DEFAULT '',
  revision INTEGER NOT NULL DEFAULT 1,
  expires_at TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_pending_caller ON pending_interventions(workspace_id, caller_id, session_id, status);

CREATE TABLE IF NOT EXISTS working_memory (
  workspace_id TEXT NOT NULL,
  space_id TEXT NOT NULL DEFAULT 'default',
  human_pinned_md TEXT NOT NULL DEFAULT '', -- 人类专属（<=800字）
  ai_brief_md TEXT NOT NULL DEFAULT '',     -- 后台晨报专属
  active_goals_json TEXT NOT NULL DEFAULT '[]',
  unresolved_conflicts_json TEXT NOT NULL DEFAULT '[]',
  revision INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (workspace_id, space_id)
);

CREATE TABLE IF NOT EXISTS eval_runs (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  eval_kind TEXT NOT NULL,
  target_id TEXT NOT NULL DEFAULT '',
  passed INTEGER NOT NULL,
  score REAL NOT NULL DEFAULT 0.0,
  metrics_json TEXT NOT NULL DEFAULT '{}',
  details_json TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
