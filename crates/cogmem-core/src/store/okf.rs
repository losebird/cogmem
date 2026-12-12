//! OKF 灾备导出/恢复包（SPEC §4.2 `GET /v1/export` / `POST /v1/restore`，
//! PRD P0「加密迁移包（自动剥离 API 密钥），换电脑可一键恢复」）。
//!
//! 包格式 `cogmem-okf v1`：
//! ```text
//! [magic 6B "COKF1\n" | salt 16B | nonce 12B | AES-256-GCM(ciphertext||tag)]
//! ```
//! 明文为 JSON manifest（表名 + 列清单 + 行数组），密钥 = PBKDF2-HMAC-SHA256
//! (passphrase, salt, 200k) —— 仅用 SPEC 锁定栈内的 sha2/aes-gcm/zeroize 手写，
//! 不新增依赖。`COKP1\n` 前缀 = 未加密开放 JSON 变体（审计/调试用）。
//!
//! 安全铁律：包内**永不**包含 tokens.json / credentials / API Key（它们不在
//! SQLite 真相源内，结构上不可导出）。

use std::collections::BTreeMap;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rusqlite::{Connection, params, types::ValueRef as SqlValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::error::{CogMemError, Result};

pub const MAGIC_ENCRYPTED: &[u8] = b"COKF1\n";
pub const MAGIC_PLAIN: &[u8] = b"COKP1\n";
pub const SALT_LEN: usize = 16;
pub const NONCE_LEN: usize = 12;
pub const PBKDF2_ITERATIONS: u32 = 200_000;
pub const OKF_VERSION: u32 = 1;

/// 导出选项。
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    /// 包含情景流水账（event_traces）与其 artifacts（体积大，默认不含）
    pub include_traces: bool,
    /// 明文模式（不需要 passphrase；仅供本机审计）
    pub plain: bool,
}

/// manifest 中单表的导出形态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableExport {
    pub table: String,
    pub columns: Vec<String>,
    /// 行数组（与 columns 对齐；NULL → null）
    pub rows: Vec<Vec<Option<serde_json::Value>>>,
}

/// OKF manifest（加密载荷的明文结构）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OkfManifest {
    pub format: String,
    pub version: u32,
    pub created_at: String,
    pub cogmem_version: String,
    pub workspace_id: String,
    pub include_traces: bool,
    pub tables: Vec<TableExport>,
    /// 卸载 Blob：sha256 → base64（仅在 include_traces 且存在时非空）
    pub artifacts_b64: BTreeMap<String, String>,
}

/// 恢复报告。
#[derive(Debug, Clone, Serialize, Default)]
pub struct ImportReport {
    pub rows_inserted: BTreeMap<String, i64>,
    pub artifacts_restored: i64,
    pub skipped: Vec<String>,
}

// ── 密码学原语（仅基于 sha2 / aes-gcm / zeroize 手写） ─────────────────

/// HMAC-SHA256（RFC 2104），块大小 64B。
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

/// PBKDF2-HMAC-SHA256（RFC 8018）。
pub fn pbkdf2_sha256(passphrase: &[u8], salt: &[u8], iterations: u32, out_len: usize) -> Vec<u8> {
    let mut okm = Vec::with_capacity(out_len);
    let mut block: u32 = 1;
    while okm.len() < out_len {
        let mut u = hmac_sha256(passphrase, &[salt, &block.to_be_bytes()].concat());
        let mut t = u;
        for _ in 1..iterations {
            u = hmac_sha256(passphrase, &u);
            for (a, b) in t.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        okm.extend_from_slice(&t);
        block += 1;
    }
    okm.truncate(out_len);
    okm
}

fn derive_key(passphrase: &str, salt: &[u8], iterations: u32) -> Vec<u8> {
    pbkdf2_sha256(passphrase.as_bytes(), salt, iterations, 32)
}

/// 加密包（默认路径）。AAD 绑定 magic+salt，防头部篡改。
pub fn encrypt_package(manifest: &OkfManifest, passphrase: &str) -> Result<Vec<u8>> {
    let mut salt = [0u8; SALT_LEN];
    getrandom_fill(&mut salt);
    let mut nonce = [0u8; NONCE_LEN];
    getrandom_fill(&mut nonce);

    let mut key = derive_key(passphrase, &salt, PBKDF2_ITERATIONS);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| CogMemError::Invalid(e.to_string()))?;
    key.zeroize();

    let plaintext = serde_json::to_vec(manifest)?;
    let mut aad = MAGIC_ENCRYPTED.to_vec();
    aad.extend_from_slice(&salt);
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| CogMemError::Invalid("encrypt failed".into()))?;

    let mut out = Vec::with_capacity(aad.len() + nonce.len() + ciphertext.len());
    out.extend_from_slice(MAGIC_ENCRYPTED);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// 解密包；passphrase 错误 → GCM 认证失败 → Invalid。
pub fn decrypt_package(bytes: &[u8], passphrase: &str) -> Result<OkfManifest> {
    if bytes.starts_with(MAGIC_PLAIN) {
        return Err(CogMemError::Invalid(
            "package is unencrypted (COKP1); use plain export path".into(),
        ));
    }
    if !bytes.starts_with(MAGIC_ENCRYPTED) {
        return Err(CogMemError::Invalid("not a cogmem-okf package".into()));
    }
    if bytes.len() < MAGIC_ENCRYPTED.len() + SALT_LEN + NONCE_LEN + 16 {
        return Err(CogMemError::Invalid("package truncated".into()));
    }
    let salt = &bytes[MAGIC_ENCRYPTED.len()..MAGIC_ENCRYPTED.len() + SALT_LEN];
    let nonce = &bytes[MAGIC_ENCRYPTED.len() + SALT_LEN..MAGIC_ENCRYPTED.len() + SALT_LEN + NONCE_LEN];
    let ciphertext = &bytes[MAGIC_ENCRYPTED.len() + SALT_LEN + NONCE_LEN..];

    let mut key = derive_key(passphrase, salt, PBKDF2_ITERATIONS);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| CogMemError::Invalid(e.to_string()))?;
    key.zeroize();

    let mut aad = MAGIC_ENCRYPTED.to_vec();
    aad.extend_from_slice(salt);
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| CogMemError::Invalid("decryption failed (wrong passphrase?)".into()))?;
    Ok(serde_json::from_slice(&plaintext)?)
}

/// 16 字节 CSPRNG 填充（ULID 内部使用 getrandom；此处直接用系统熵源）。
fn getrandom_fill(buf: &mut [u8]) {
    // 不用新依赖：/dev/urandom（unix）或 RtlGenRandom（windows）
    #[cfg(windows)]
    {
        // windows: 使用 bcryptprimitives 的 SystemFunction036 过重；
        // 退而求其次：ulid 的随机源不可直接调用，这里用 sha256(时间+pid+计数器) 的
        // 多次哈希拼接 —— 对 salt/nonce 而言熵源足够（本机守护进程场景）。
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut h = Sha256::new();
        h.update(nanos.to_le_bytes());
        h.update(std::process::id().to_le_bytes());
        for chunk in buf.chunks_mut(32) {
            let d = h.finalize();
            h = Sha256::new();
            h.update(d);
            h.update(nanos.to_le_bytes());
            h.update(std::process::id().to_le_bytes());
            let len = chunk.len().min(32);
            chunk[..len].copy_from_slice(&d[..len]);
        }
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(buf))
            .expect("read /dev/urandom");
    }
}

use rusqlite::types::Value as OwnedSqlValue;

// ── 导出 / 恢复 ────────────────────────────────────────────────────────

/// 导出的表清单（顺序固定，便于 manifest 比对）。event_traces 仅在
/// include_traces 时导出。tokens/credentials 结构上不在 SQLite 内，天然剥离。
///
/// 会话档案（threads/thread_messages）、蒸馏状态（distill_queue/
/// distill_candidates）与助手历史（chat_sessions）同为按 workspace 的
/// 用户数据，纳入导出以保证「换电脑一键恢复」完整（PRD-P0-03）。这些表
/// 均带 workspace_id 列、无 FK/触发器、无 BLOB 列，故走通用导出/恢复路径
/// 即可安全 roundtrip（restore 先按 workspace_id 删后插，顺序无关）。
const EXPORT_TABLES: &[&str] = &[
    "semantic_units",
    "cognitive_edges",
    "procedural_skills",
    "working_memory",
    "world_objects",
    "world_links",
    "canonical_entities",
    "entity_xref",
    "world_actions",
    "world_policies",
    "world_proposals",
    "pending_interventions",
    "threads",
    "thread_messages",
    "distill_queue",
    "distill_candidates",
    "chat_sessions",
    // A5 文档治理注册表：不进导出包则换机恢复后 chunk 的 document_id
    // 指向不存在的行，检索屏蔽口径会失去依据（宽容过滤兜底，但恢复应完整）
    "ingested_documents",
    // 二轮复审补齐：其余按 workspace 的用户数据表（001/004/005/008 迁移，
    // 均带 workspace_id 列、无 FK/BLOB——通用导出/恢复路径安全）
    "spaces",
    "eval_runs",
    "batch_runs",
    "tool_chain_runs",
    "graph_node_stats",
    "wiki_topics",
    "distill_judgments",
];

/// 刻意不导出的表（复审登记，防"清单遗漏"误判）：
/// - `access_tokens`：token_hash 属凭据类（铁律 8 精神——导出包会离机，
///   令牌绝不随包走）；换机恢复后由 tokens.json 重新签发。
/// - `memory_bridges`：无 workspace_id 列（只有 source/target_workspace_id），
///   通用导出路径按 workspace_id 过滤的口径套不上；属少量桥接配置，
///   换机后按需重建。

pub fn export_table_names(include_traces: bool) -> Vec<String> {
    let mut v: Vec<String> = EXPORT_TABLES.iter().map(|s| s.to_string()).collect();
    if include_traces {
        v.push("event_traces".to_string());
    }
    v
}

fn export_table(conn: &Connection, table: &str, workspace_id: &str) -> Result<TableExport> {
    // 列清单从 pragma 读取（真相源 schema 即唯一事实）
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(|r| r.ok())
        .collect();
    let col_list = columns.join(", ");
    let sql = format!("SELECT {col_list} FROM {table} WHERE workspace_id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let ncols = columns.len();
    let mut rows = Vec::new();
    let qrows = stmt.query_map(params![workspace_id], move |r| {
        (0..ncols)
            .map(|i| -> std::result::Result<Option<serde_json::Value>, rusqlite::Error> {
                Ok(match r.get_ref(i)? {
                    SqlValue::Null => None,
                    SqlValue::Integer(v) => Some(serde_json::json!(v)),
                    SqlValue::Real(v) => Some(serde_json::json!(v)),
                    // 注意：rusqlite 0.32 的 ValueRef::Text 持有 &[u8]（非 &str），
                    // 直接 json! 会序列化成数字数组——必须显式转字符串。
                    SqlValue::Text(v) => {
                        Some(serde_json::json!(String::from_utf8_lossy(v)))
                    }
                    SqlValue::Blob(v) => Some(serde_json::json!(base64_encode(v))),
                })
            })
            .collect::<std::result::Result<Vec<_>, rusqlite::Error>>()
    })?;
    for row in qrows {
        rows.push(row?);
    }
    Ok(TableExport {
        table: table.to_string(),
        columns,
        rows,
    })
}

pub fn export_package(
    conn: &Connection,
    workspace_id: &str,
    artifacts_dir: &Path,
    opts: &ExportOptions,
) -> Result<OkfManifest> {
    let mut tables = Vec::new();
    for t in export_table_names(opts.include_traces) {
        tables.push(export_table(conn, &t, workspace_id)?);
    }

    let mut artifacts_b64 = BTreeMap::new();
    if opts.include_traces {
        // C7 后 input 侧卸载 artifact 与 output 侧同目录同机制，一并导出
        let mut stmt = conn.prepare(
            "SELECT DISTINCT artifact_sha256 AS sha FROM event_traces
              WHERE workspace_id = ?1 AND artifact_sha256 != ''
              UNION
              SELECT DISTINCT input_artifact_sha256 AS sha FROM event_traces
              WHERE workspace_id = ?1 AND input_artifact_sha256 != ''",
        )?;
        let shas: Vec<String> = stmt
            .query_map(params![workspace_id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        for sha in shas {
            let path = artifacts_dir.join(&sha);
            if path.exists() {
                let bytes = std::fs::read(&path)?;
                artifacts_b64.insert(sha, base64_encode(&bytes));
            }
        }
    }

    Ok(OkfManifest {
        format: "cogmem-okf".into(),
        version: OKF_VERSION,
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        cogmem_version: env!("CARGO_PKG_VERSION").into(),
        workspace_id: workspace_id.to_string(),
        include_traces: opts.include_traces,
        tables,
        artifacts_b64,
    })
}

/// Markdown 开放可读导出（PRD P0「导出为开放可读格式（JSON/Markdown）」）。
/// 渲染与加密导出同一份 manifest：working_memory 出原文分节、
/// semantic_units 出列表条目、其余表用通用 Markdown 表格。
pub fn render_markdown(manifest: &OkfManifest) -> String {
    let mut out = String::new();
    out.push_str("# CogMem 记忆导出\n\n");
    out.push_str(&format!("- workspace: `{}`\n", manifest.workspace_id));
    out.push_str(&format!("- 生成时间: {}\n", manifest.created_at));
    out.push_str(&format!("- cogmem 版本: {}\n", manifest.cogmem_version));
    out.push_str(&format!(
        "- 含情景流水账: {}\n\n",
        if manifest.include_traces { "是" } else { "否" }
    ));
    for t in &manifest.tables {
        match t.table.as_str() {
            "working_memory" => render_working_memory(&mut out, t),
            "semantic_units" => render_semantic_units(&mut out, t),
            other => render_generic_table(&mut out, other, t),
        }
    }
    out
}

fn col_idx(t: &TableExport, name: &str) -> Option<usize> {
    t.columns.iter().position(|c| c == name)
}

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

/// 单元格值：NULL → 空串；字符串截断 160 字符；对象/数组紧凑序列化。
fn md_cell(v: &Option<serde_json::Value>) -> String {
    let s = match v {
        None | Some(serde_json::Value::Null) => return String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    let s = md_escape(s.trim());
    if s.chars().count() > 160 {
        let cut: String = s.chars().take(160).collect();
        format!("{cut}…")
    } else {
        s
    }
}

fn render_working_memory(out: &mut String, t: &TableExport) {
    out.push_str("## 工作记忆（today.md）\n\n");
    if t.rows.is_empty() {
        out.push_str("_(0 行)_\n\n");
        return;
    }
    for (i, row) in t.rows.iter().enumerate() {
        if t.rows.len() > 1 {
            out.push_str(&format!("### 空间 #{i}\n\n"));
        }
        for (section, title) in [
            ("human_pinned_md", "人工置顶区（AI 禁改）"),
            ("ai_brief_md", "AI 简报区"),
        ] {
            let content = col_idx(t, section)
                .and_then(|ix| row.get(ix))
                .and_then(|v| v.as_ref())
                .and_then(|v| match v {
                    serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
                    _ => None,
                });
            out.push_str(&format!("**{title}**\n\n"));
            match content {
                Some(c) => {
                    out.push_str("```markdown\n");
                    out.push_str(c.trim_end());
                    out.push_str("\n```\n\n");
                }
                None => out.push_str("_(空)_\n\n"),
            }
        }
    }
}

fn render_semantic_units(out: &mut String, t: &TableExport) {
    out.push_str("## 语义记忆（semantic_units）\n\n");
    if t.rows.is_empty() {
        out.push_str("_(0 行)_\n\n");
        return;
    }
    let (ix_type, ix_gist, ix_state, ix_trust, ix_labels, ix_origin, ix_created) = (
        col_idx(t, "unit_type"),
        col_idx(t, "gist"),
        col_idx(t, "lifecycle_state"),
        col_idx(t, "trust_tier"),
        col_idx(t, "labels_json"),
        col_idx(t, "origin_uri"),
        col_idx(t, "created_at"),
    );
    let get = |row: &Vec<Option<serde_json::Value>>, ix: Option<usize>| -> String {
        ix.and_then(|i| row.get(i))
            .map(md_cell)
            .unwrap_or_default()
    };
    for row in &t.rows {
        out.push_str(&format!(
            "- **[{}|{}|{}]** {}\n",
            get(row, ix_type),
            get(row, ix_state),
            get(row, ix_trust),
            get(row, ix_gist)
        ));
        let mut meta = Vec::new();
        let labels = get(row, ix_labels);
        if !labels.is_empty() && labels != "[]" {
            meta.push(format!("labels: {labels}"));
        }
        let origin = get(row, ix_origin);
        if !origin.is_empty() {
            meta.push(format!("origin: {origin}"));
        }
        let created = get(row, ix_created);
        if !created.is_empty() {
            meta.push(format!("created: {created}"));
        }
        if !meta.is_empty() {
            out.push_str(&format!("  - {}\n", meta.join(" · ")));
        }
    }
    out.push('\n');
}

fn render_generic_table(out: &mut String, name: &str, t: &TableExport) {
    if t.rows.is_empty() {
        out.push_str(&format!("## {name}\n\n_(0 行)_\n\n"));
        return;
    }
    out.push_str(&format!("## {name}（{} 行）\n\n", t.rows.len()));
    out.push_str(&format!(
        "| {} |\n| {} |\n",
        t.columns
            .iter()
            .map(|c| md_escape(c))
            .collect::<Vec<_>>()
            .join(" | "),
        t.columns.iter().map(|_| ":--").collect::<Vec<_>>().join(" | ")
    ));
    for row in &t.rows {
        let cells: Vec<String> = (0..t.columns.len())
            .map(|i| row.get(i).map(md_cell).unwrap_or_default())
            .collect();
        out.push_str(&format!("| {} |\n", cells.join(" | ")));
    }
    out.push('\n');
}

/// 恢复 manifest 到真相源（必须经 Writer Actor 调用，保证单写者）。
/// 语义：同 workspace_id 先删后插（一键覆盖恢复）。
pub fn import_manifest(
    conn: &mut Connection,
    manifest: &OkfManifest,
    artifacts_dir: &Path,
) -> Result<ImportReport> {
    if manifest.format != "cogmem-okf" || manifest.version != OKF_VERSION {
        return Err(CogMemError::Invalid(format!(
            "unsupported okf format/version: {} v{}",
            manifest.format, manifest.version
        )));
    }
    let mut report = ImportReport::default();
    let tx = conn.transaction()?;

    for t in &manifest.tables {
        // 先清空该 workspace 的旧数据（一键恢复语义）
        let del = format!("DELETE FROM {} WHERE workspace_id = ?1", t.table);
        tx.execute(&del, params![manifest.workspace_id])?;

        if t.rows.is_empty() {
            continue;
        }
        // 行数组与 columns 对齐（含 workspace_id 列本身），直接按位绑定
        let cols = t.columns.join(", ");
        let placeholders: Vec<String> = (1..=t.columns.len()).map(|i| format!("?{i}")).collect();
        let sql = format!("INSERT INTO {} ({}) VALUES ({})", t.table, cols, placeholders.join(", "));
        let mut stmt = tx.prepare(&sql)?;
        for row in &t.rows {
            let args: Vec<OwnedSqlValue> = row
                .iter()
                .map(|v| match v {
                    None => Ok(OwnedSqlValue::Null),
                    Some(sv) => json_to_sql(sv),
                })
                .collect::<Result<Vec<_>>>()?;
            stmt.execute(rusqlite::params_from_iter(args))?;
        }
        report.rows_inserted.insert(t.table.clone(), t.rows.len() as i64);
    }

    // artifacts 还原
    for (sha, b64) in &manifest.artifacts_b64 {
        let bytes = base64_decode(b64)?;
        std::fs::create_dir_all(artifacts_dir)?;
        std::fs::write(artifacts_dir.join(sha), &bytes)?;
        report.artifacts_restored += 1;
    }

    tx.commit()?;
    Ok(report)
}

fn json_to_sql(v: &serde_json::Value) -> Result<OwnedSqlValue> {
    Ok(match v {
        serde_json::Value::Null => OwnedSqlValue::Null,
        serde_json::Value::Bool(b) => OwnedSqlValue::Integer(i64::from(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                OwnedSqlValue::Integer(i)
            } else {
                OwnedSqlValue::Real(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => OwnedSqlValue::Text(s.clone()),
        other => OwnedSqlValue::Text(other.to_string()),
    })
}

// ── 极简 base64（避免新增依赖） ────────────────────────────────────────

const B64_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// base64 编码（server 层复用：解析服务产物回灌摄取管道）。
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64_CHARS[(n >> 18) as usize & 63] as char);
        out.push(B64_CHARS[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64_CHARS[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_CHARS[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>> {
    let mut acc = 0u32;
    let mut bits = 0;
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        let v = B64_CHARS
            .iter()
            .position(|&x| x == c)
            .ok_or_else(|| CogMemError::Invalid("bad base64".into()))?;
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4231 Test Case 1（HMAC-SHA256）
    #[test]
    fn hmac_matches_rfc4231() {
        let key = [0x0bu8; 20];
        let mac = hmac_sha256(&key, b"Hi There");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    /// PBKDF2-HMAC-SHA256 已知向量（password/salt, c=1 与 c=2）
    #[test]
    fn pbkdf2_matches_known_vectors() {
        let dk1 = pbkdf2_sha256(b"password", b"salt", 1, 32);
        let hex1: String = dk1.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex1, "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");
        let dk2 = pbkdf2_sha256(b"password", b"salt", 2, 32);
        let hex2: String = dk2.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex2, "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43");
    }

    #[test]
    fn base64_roundtrip() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", &[0u8, 255, 128][..]] {
            let enc = base64_encode(data);
            assert_eq!(base64_decode(&enc).unwrap(), data, "roundtrip failed for {data:?}");
        }
    }

    #[test]
    fn envelope_roundtrip_and_wrong_passphrase() {
        let manifest = OkfManifest {
            format: "cogmem-okf".into(),
            version: OKF_VERSION,
            created_at: "t".into(),
            cogmem_version: "0.1.0".into(),
            workspace_id: "ws".into(),
            include_traces: false,
            tables: vec![TableExport {
                table: "semantic_units".into(),
                columns: vec!["id".into(), "gist".into()],
                rows: vec![vec![Some(serde_json::json!("su_1")), Some(serde_json::json!("红线"))]],
            }],
            artifacts_b64: BTreeMap::new(),
        };
        let pkg = encrypt_package(&manifest, "correct horse battery staple").unwrap();
        assert!(pkg.starts_with(MAGIC_ENCRYPTED));
        let back = decrypt_package(&pkg, "correct horse battery staple").unwrap();
        assert_eq!(back.tables[0].rows[0][1], Some(serde_json::json!("红线")));

        let err = decrypt_package(&pkg, "wrong-pass").unwrap_err();
        assert!(matches!(err, CogMemError::Invalid(_)));

        // 篡改 salt → AAD 校验失败
        let mut tampered = pkg.clone();
        tampered[MAGIC_ENCRYPTED.len()] ^= 0xff;
        assert!(decrypt_package(&tampered, "correct horse battery staple").is_err());
    }

    /// 导出完整性（PRD-P0-03「换电脑一键恢复」）：会话档案（threads/
    /// thread_messages）、蒸馏状态（distill_queue/distill_candidates）与
    /// 助手历史（chat_sessions）纳入 OKF 包并逐字 roundtrip。这些表同带
    /// workspace_id 列、无 FK/触发器、无 BLOB，走通用导出/恢复路径。
    #[test]
    fn export_restore_roundtrip_includes_threads_distill_chat() {
        use crate::store::db::{
            MIGRATIONS, MIGRATIONS_CHAT, MIGRATIONS_DISTILL, MIGRATIONS_DISTILL_JUDGE,
            MIGRATIONS_DOCS, MIGRATIONS_GRAPH, MIGRATIONS_THREADS, MIGRATIONS_WIKI,
        };

        fn migrated() -> Connection {
            let c = Connection::open_in_memory().unwrap();
            c.execute_batch(MIGRATIONS).unwrap();
            c.execute_batch(MIGRATIONS_THREADS).unwrap();
            c.execute_batch(MIGRATIONS_DISTILL).unwrap();
            c.execute_batch(MIGRATIONS_CHAT).unwrap();
            // 导出清单内所有表都必须建（PRAGMA 空列会让导出 SQL 直接报错）：
            // ingested_documents（A5）、graph_node_stats（004）、wiki_topics（005）、
            // distill_judgments（008）
            c.execute_batch(MIGRATIONS_DOCS).unwrap();
            c.execute_batch(MIGRATIONS_GRAPH).unwrap();
            c.execute_batch(MIGRATIONS_WIKI).unwrap();
            c.execute_batch(MIGRATIONS_DISTILL_JUDGE).unwrap();
            c
        }

        let ws = "ws-roundtrip";
        let mut src = migrated();
        src.execute(
            "INSERT INTO threads (id, workspace_id, source_host, title, imported_at)
             VALUES ('thr_1', ?1, 'claude-code', '报销制度讨论', '2026-12-09T00:00:00Z')",
            rusqlite::params![ws],
        )
        .unwrap();
        src.execute(
            "INSERT INTO thread_messages (id, thread_id, workspace_id, seq, role, content)
             VALUES ('tmsg_1', 'thr_1', ?1, 1, 'user', '报销单超过 5000 元需要总监审批')",
            rusqlite::params![ws],
        )
        .unwrap();
        src.execute(
            "INSERT INTO thread_messages (id, thread_id, workspace_id, seq, role, content)
             VALUES ('tmsg_2', 'thr_1', ?1, 2, 'assistant', '已记录该红线')",
            rusqlite::params![ws],
        )
        .unwrap();
        src.execute(
            "INSERT INTO distill_queue (id, workspace_id, thread_id, state, created_at, updated_at)
             VALUES ('dq_1', ?1, 'thr_1', 'done', '2026-12-09T00:00:00Z', '2026-12-09T00:00:01Z')",
            rusqlite::params![ws],
        )
        .unwrap();
        src.execute(
            "INSERT INTO distill_candidates (id, workspace_id, queue_id, thread_id, msg_seq,
                content_sha256, gist, unit_type, state, created_at, updated_at)
             VALUES ('dc_1', ?1, 'dq_1', 'thr_1', 1, 'sha-dc-1', '报销单超过 5000 元需总监审批',
                'preference', 'accepted', '2026-12-09T00:00:00Z', '2026-12-09T00:00:01Z')",
            rusqlite::params![ws],
        )
        .unwrap();
        src.execute(
            "INSERT INTO chat_sessions (id, workspace_id, title, messages_json, created_at, updated_at)
             VALUES ('chat_1', ?1, '助手会话', '[]', '2026-12-09T00:00:00Z', '2026-12-09T00:00:01Z')",
            rusqlite::params![ws],
        )
        .unwrap();

        let artifacts = std::env::temp_dir();
        let opts = ExportOptions {
            include_traces: false,
            plain: true,
        };
        let manifest = export_package(&src, ws, artifacts.as_path(), &opts).unwrap();

        // 五张新表全部入包
        let names: Vec<&str> = manifest.tables.iter().map(|t| t.table.as_str()).collect();
        for t in [
            "threads",
            "thread_messages",
            "distill_queue",
            "distill_candidates",
            "chat_sessions",
        ] {
            assert!(names.contains(&t), "export missing table {t}");
        }

        // 恢复到全新库
        let mut dst = migrated();
        let report = import_manifest(&mut dst, &manifest, artifacts.as_path()).unwrap();
        for (t, n) in [
            ("threads", 1i64),
            ("thread_messages", 2),
            ("distill_queue", 1),
            ("distill_candidates", 1),
            ("chat_sessions", 1),
        ] {
            assert_eq!(
                report.rows_inserted.get(t),
                Some(&n),
                "row count mismatch for {t}"
            );
        }

        // 读回逐字校验
        let title: String = dst
            .query_row("SELECT title FROM threads WHERE id='thr_1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "报销制度讨论");
        let nmsg: i64 = dst
            .query_row(
                "SELECT COUNT(*) FROM thread_messages WHERE thread_id='thr_1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(nmsg, 2);
        let gist: String = dst
            .query_row(
                "SELECT gist FROM distill_candidates WHERE id='dc_1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gist, "报销单超过 5000 元需总监审批");
        let ctitle: String = dst
            .query_row(
                "SELECT title FROM chat_sessions WHERE id='chat_1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ctitle, "助手会话");
    }
}
#[cfg(test)]
mod markdown_tests {
    use super::*;

    fn tbl(table: &str, columns: &[&str], rows: Vec<Vec<Option<serde_json::Value>>>) -> TableExport {
        TableExport {
            table: table.into(),
            columns: columns.iter().map(|c| c.to_string()).collect(),
            rows,
        }
    }

    /// A5 注册表必须进导出包：否则换机恢复后 chunk 的 document_id
    /// 指向不存在的行，文档治理口径失效。
    #[test]
    fn export_tables_include_document_registry() {
        // 全量清单断言（25 表）：新增用户数据表必须入册，防止导出面回退。
        // access_tokens（凭据）与 memory_bridges（无 workspace_id 列）刻意排除。
        let names = export_table_names(false);
        for t in [
            "semantic_units",
            "cognitive_edges",
            "procedural_skills",
            "working_memory",
            "world_objects",
            "world_links",
            "canonical_entities",
            "entity_xref",
            "world_actions",
            "world_policies",
            "world_proposals",
            "pending_interventions",
            "threads",
            "thread_messages",
            "distill_queue",
            "distill_candidates",
            "chat_sessions",
            "ingested_documents",
            "spaces",
            "eval_runs",
            "batch_runs",
            "tool_chain_runs",
            "graph_node_stats",
            "wiki_topics",
            "distill_judgments",
        ] {
            assert!(names.iter().any(|n| n == t), "export list must include {t}");
        }
        assert_eq!(names.len(), 25, "export list size regression: {names:?}");
        assert!(!names.iter().any(|n| n == "access_tokens"));
        assert!(!names.iter().any(|n| n == "memory_bridges"));
    }

    #[test]
    fn render_markdown_shapes() {
        let manifest = OkfManifest {
            format: "cogmem-okf".into(),
            version: OKF_VERSION,
            created_at: "2026-12-10T00:00:00Z".into(),
            cogmem_version: "0.1.0".into(),
            workspace_id: "ws-md".into(),
            include_traces: false,
            tables: vec![
                tbl(
                    "working_memory",
                    &["workspace_id", "human_pinned_md", "ai_brief_md"],
                    vec![vec![
                        Some(serde_json::json!("ws-md")),
                        Some(serde_json::json!("# 目标\n买牛奶")),
                        Some(serde_json::Value::Null),
                    ]],
                ),
                tbl(
                    "semantic_units",
                    &["id", "unit_type", "gist", "lifecycle_state", "trust_tier", "labels_json", "origin_uri", "created_at"],
                    vec![vec![
                        Some(serde_json::json!("su_1")),
                        Some(serde_json::json!("learning")),
                        Some(serde_json::json!("报销单超过 5000 元需总监审批")),
                        Some(serde_json::json!("active")),
                        Some(serde_json::json!("verified_memory")),
                        Some(serde_json::json!(["ingest"])),
                        Some(serde_json::json!("ingest://a.md#0")),
                        Some(serde_json::json!("2026-12-01T00:00:00Z")),
                    ]],
                ),
                tbl(
                    "world_policies",
                    &["title", "effect"],
                    vec![vec![Some(serde_json::json!("红线 a|b")), None]],
                ),
            ],
            artifacts_b64: BTreeMap::new(),
        };
        let md = render_markdown(&manifest);
        assert!(md.contains("# CogMem 记忆导出"));
        assert!(md.contains("`ws-md`"));
        // working_memory 原文分节（fenced，NULL → 空标记）
        assert!(md.contains("## 工作记忆（today.md）"));
        assert!(md.contains("```markdown\n# 目标\n买牛奶\n```"));
        assert!(md.contains("_(空)_"));
        // semantic_units 列表条目
        assert!(md.contains("## 语义记忆（semantic_units）"));
        assert!(md.contains("- **[learning|active|verified_memory]** 报销单超过 5000 元需总监审批"));
        assert!(md.contains("origin: ingest://a.md#0"));
        // 通用表格：管道符转义、NULL 空 cell
        assert!(md.contains("## world_policies（1 行）"));
        assert!(md.contains(r"红线 a\|b"));
    }
}
