//! 写前脱敏与 Blob 卸载（SPEC §0.2 铁律 1、§3.1.3）。
//!
//! - `redact_text`：入库前过滤银行卡号、API Key、Bearer Token、AWS AKIA 等敏感串；
//! - `offload_if_large`：>8KB 载荷卸载至 `.artifacts/<sha256>`，DB 仅存摘要与哈希。

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use crate::error::{CogMemError, Result};

/// 卸载阈值（字节）：SPEC 铁律 1「>8KB 载荷卸载」。
pub const OFFLOAD_THRESHOLD: usize = 8 * 1024;

fn card_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        // 卡号两种真实书写形态：
        //   1) 4 位一组带分隔符：`4111 1111 1111 1111` / `4111-1111-1111-1111`
        //   2) 16–19 位连续数字（现代卡号标准长度）
        //
        // 旧规则 `(?:\d[ -]?){12,22}\d` 还捕获 13–15 位「裸」数字串，而那正是
        // agent 会话里 Unix 毫秒时间戳（13 位，如 1765612345678）的形态 ——
        // 实测被误判成卡号打码，静默破坏会话内容。裸串下界提到 16 位后，
        // 时间戳/端口/计数器放行，分组形态与 16–19 位卡号照常拦截。
        // 取舍：放弃 13–15 位无分隔符的裸卡号（多为早已停发的旧 Visa），
        // 换取时间戳不被破坏。
        Regex::new(r"\b(?:\d{4}[ -]){2,4}\d{1,4}\b|\b\d{16,19}\b").unwrap()
    })
}

fn secret_kv_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        // key/token/secret/password/api_key 等字段后跟 >=12 位凭据值。
        //
        // 分隔符组必须容许 JSON 转义形态：tool_result 常把整份 JSON 文件内容
        // 二次转义后存入 actual_outcome，实际字面是 `\"auth_token\": \"cgm_…\"`
        // ——key 与值之间夹着反斜杠。旧正则只吃 `["']?`，遇到 `\` 即匹配失败，
        // 于是 admin token 明文入库并进 FTS 索引（可被检索）。这里在引号与
        // 冒号两侧都允许可选反斜杠，覆盖 `\": \"` / `\":\"` / `= \` 等形态。
        Regex::new(
            r#"(?i)\b(api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|secret[_-]?key|client[_-]?secret|password|passwd|token|key)((?:\\?["']?|\s)*[:=](?:\\?["']?|\s)*)([A-Za-z0-9_\-\.+/=]{12,})"#,
        )
        .unwrap()
    })
}

fn prefixed_key_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        // sk-xxx / pk-xxx / gho_xxx / xoxb-xxx 等常见前缀密钥
        Regex::new(r"\b(?:sk|pk|rk|gho|ghp|github_pat|xox[baprs]|ya29)[A-Za-z0-9_\-]{16,}\b").unwrap()
    })
}

fn aws_key_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap())
}

fn bearer_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)\b(bearer\s+)([A-Za-z0-9_\-\.=]{16,})").unwrap()
    })
}

/// 脱敏结果：命中的规则名列表（空 = 未命中）。
#[derive(Debug, Clone, Default)]
pub struct RedactionReport {
    pub hits: Vec<String>,
}

impl RedactionReport {
    pub fn is_redacted(&self) -> bool {
        !self.hits.is_empty()
    }
}

/// 对任意文本做写前脱敏。保留可读性：卡号只露后 4 位，凭据只露键名。
pub fn redact_text(input: &str) -> (String, RedactionReport) {
    let mut report = RedactionReport::default();
    let mut out = input.to_string();

    // 1) 银行卡号：13–19 位数字（含分隔形态），保留后 4 位
    out = card_re()
        .replace_all(&out, |caps: &regex::Captures| {
            let m = caps.get(0).unwrap().as_str();
            let digits: String = m.chars().filter(|c| c.is_ascii_digit()).collect();
            let looks_like_card = (13..=19).contains(&digits.len());
            if !looks_like_card {
                return m.to_string();
            }
            push_hit(&mut report, "card");
            let tail = &digits[digits.len().saturating_sub(4)..];
            format!("[REDACTED_CARD:****{tail}]")
        })
        .into_owned();

    // 2) 键值型凭据：保留键名，值打码
    out = secret_kv_re()
        .replace_all(&out, |caps: &regex::Captures| {
            push_hit(&mut report, "secret_kv");
            format!("{}{}[REDACTED]", &caps[1], &caps[2])
        })
        .into_owned();

    // 3) 前缀型密钥（sk- 等）：只露前 6 字符
    out = prefixed_key_re()
        .replace_all(&out, |_caps: &regex::Captures| {
            let m = _caps.get(0).unwrap().as_str();
            let head: String = m.chars().take(6).collect();
            push_hit(&mut report, "prefixed_key");
            format!("{head}…[REDACTED_KEY]")
        })
        .into_owned();

    // 4) AWS Access Key
    out = aws_key_re()
        .replace_all(&out, |_caps: &regex::Captures| {
            push_hit(&mut report, "aws_key");
            "[REDACTED_AWS_KEY]".to_string()
        })
        .into_owned();

    // 5) Bearer token
    out = bearer_re()
        .replace_all(&out, |caps: &regex::Captures| {
            push_hit(&mut report, "bearer");
            format!("{}[REDACTED_BEARER]", &caps[1])
        })
        .into_owned();

    (out, report)
}

fn push_hit(report: &mut RedactionReport, kind: &str) {
    if !report.hits.iter().any(|h| h == kind) {
        report.hits.push(kind.to_string());
    }
}

// ── 结构化脱敏（主路径） ────────────────────────────────────────────────
//
// 为什么不只靠正则：凭据的可靠标识是**键名**，不是值的字符形态。
// 正则路径有两个结构性盲区——
//   1) 值必须匹配 `[A-Za-z0-9_\-\.+/=]{12,}`，短口令或含特殊字符的凭据漏网；
//   2) 跑在**序列化后**的字符串上，JSON 二次转义（`\"auth_token\": \"…\"`）
//      会让面向明文设计的模式失配（实测曾因此让 admin token 明文入库）。
// 这里先解析 JSON、按键名脱敏，再递归进嵌套的 JSON 字符串（tool 输出常把
// 整份 JSON 再序列化成字符串），正则退居兜底。

/// 强键名：语义上就是凭据载体，**无条件**脱敏（不设长度门槛——短口令
/// 同样是要保护的，6 位的 `password` 也是口令）。
fn is_strong_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    const STRONG: &[&str] = &[
        "api_key", "apikey", "access_token", "accesstoken", "refresh_token",
        "refreshtoken", "auth_token", "authtoken", "secret_key", "secretkey",
        "client_secret", "clientsecret", "password", "passwd", "credential",
        "private_key", "privatekey", "authorization",
    ];
    STRONG.iter().any(|p| k.contains(p))
}

/// 弱键名：`token` / `key` 这类词在业务数据里也常指别的东西
/// （`daily_token_spent`、`token_type`），需再看值的形态。
fn is_weak_secret_key(key: &str) -> bool {
    if is_strong_secret_key(key) {
        return false;
    }
    let k = key.to_ascii_lowercase();
    k.contains("token") || k.contains("key") || k.contains("secret")
}

/// 弱键名下值是否像凭据：排除纯数字计数与过短的普通字符串。
fn looks_like_secret(v: &str) -> bool {
    let t = v.trim();
    t.len() >= 8 && !t.chars().all(|c| c.is_ascii_digit())
}

/// 递归脱敏。返回是否发生过改动。
fn walk_value(v: &mut serde_json::Value, report: &mut RedactionReport) -> bool {
    match v {
        serde_json::Value::Object(map) => {
            let mut changed = false;
            for (k, val) in map.iter_mut() {
                // 强键名无条件脱敏；弱键名再看值形态
                let redact_it = match val {
                    serde_json::Value::String(s) => {
                        if is_strong_secret_key(k) {
                            true
                        } else if is_weak_secret_key(k) && looks_like_secret(s) {
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if redact_it {
                    // 标签沿用既有的 `secret_kv`：结构化识别与正则识别做的都是
                    // 「键值型凭据脱敏」这件事，对外契约（redaction_hits 取值）
                    // 保持稳定，不因识别方式升级而改变。机制差异体现在标记文本
                    // `[REDACTED_SECRET]` 与正则路径的 `[REDACTED]` 上。
                    *val = serde_json::Value::String("[REDACTED_SECRET]".into());
                    push_hit(report, "secret_kv");
                    changed = true;
                    continue;
                }
                // 凭据键下若挂的是对象/数组，也要下去找；非凭据键同样递归
                if walk_value(val, report) {
                    changed = true;
                }
            }
            changed
        }
        serde_json::Value::Array(arr) => {
            let mut changed = false;
            for item in arr.iter_mut() {
                if walk_value(item, report) {
                    changed = true;
                }
            }
            changed
        }
        serde_json::Value::String(s) => {
            // 嵌套 JSON 字符串：解析后递归，改动才回写（未改则保留原字节）
            if let Ok(mut inner) = serde_json::from_str::<serde_json::Value>(s) {
                if walk_value(&mut inner, report) {
                    if let Ok(reser) = serde_json::to_string(&inner) {
                        *s = reser;
                        return true;
                    }
                }
            }
            false
        }
        _ => false,
    }
}

/// 结构化脱敏 + 正则兜底。
///
/// 能解析成 JSON 就先按键名脱敏（递归进嵌套 JSON 字符串）；未命中则保留
/// 原始字节，不做无谓的重新序列化。随后**始终**再跑一遍 `redact_text`，
/// 兜住非键名形态的凭据（`sk-…` / `AKIA…` / `Bearer …` / 卡号）与纯文本。
pub fn redact_structured(input: &str) -> (String, RedactionReport) {
    let mut report = RedactionReport::default();
    let mut working = input.to_string();

    if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(input) {
        if walk_value(&mut v, &mut report) {
            if let Ok(s) = serde_json::to_string(&v) {
                working = s;
            }
        }
    }

    let (out, r2) = redact_text(&working);
    for h in r2.hits {
        if !report.hits.contains(&h) {
            report.hits.push(h);
        }
    }
    (out, report)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut s = String::with_capacity(64);
    use std::fmt::Write;
    for b in digest {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// 若内容超过 `OFFLOAD_THRESHOLD`，写入 `<artifacts_dir>/<sha256>` 并返回哈希；
/// 否则原样返回。调用方负责把超大内容的 DB 字段置空/置摘要。
pub fn offload_if_large(
    artifacts_dir: &Path,
    content: &str,
) -> Result<Option<(String, String)>> {
    if content.len() <= OFFLOAD_THRESHOLD {
        return Ok(None);
    }
    let sha = sha256_hex(content.as_bytes());
    std::fs::create_dir_all(artifacts_dir)?;
    let path = artifacts_dir.join(&sha);
    if !path.exists() {
        std::fs::write(&path, content.as_bytes())?;
    }
    Ok(Some((sha, content.to_string())))
}

/// 按哈希读回已卸载的 Blob（VFS / 审计用）。
pub fn load_artifact(artifacts_dir: &Path, sha256: &str) -> Result<Vec<u8>> {
    let path = artifacts_dir.join(sha256);
    if !path.exists() {
        return Err(CogMemError::NotFound(format!("artifact {sha256}")));
    }
    Ok(std::fs::read(&path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_bank_card_keeps_last4() {
        let (out, report) = redact_text("卡号 6222 0202 0000 1234 567 已登记");
        assert!(report.is_redacted());
        assert!(out.contains("REDACTED_CARD"));
        assert!(out.contains("0567") || out.contains("4567") || out.contains("567"));
        assert!(!out.contains("6222 0202"));
    }

    #[test]
    fn redacts_secret_kv() {
        let (out, report) = redact_text(r#"{"api_key": "abc123DEF456ghi789", "name": "ok"}"#);
        assert!(report.hits.contains(&"secret_kv".to_string()));
        assert!(!out.contains("abc123DEF456"));
        assert!(out.contains("\"name\": \"ok\""));
    }

    /// 回归：JSON 二次转义形态必须也能脱敏。tool_result 常把整份文件内容转义后
    /// 存入 actual_outcome，字面是 `\"auth_token\": \"cgm_…\"` —— key 与值之间夹
    /// 反斜杠。旧正则的分隔符组只吃 `["']?`，遇 `\` 即失败，导致 admin token
    /// 明文入库并进 FTS 索引（实测库中 5 条 trace 因此泄漏，且 redacted=1 仍泄漏）。
    #[test]
    fn redacts_secret_kv_in_json_escaped_form() {
        // 与生产库中实际观测到的字面形态一致（二次转义）
        let escaped = r#"--- runtime.json ---\n{\n  \"auth_token\": \"cgm_ed98d5ae4ac7cbc87be84118de6175208c4f18b497127f9dcc12885273479592\",\n  \"pid\": 28184\n}"#;
        let (out, report) = redact_text(escaped);
        assert!(
            report.hits.contains(&"secret_kv".to_string()),
            "escaped JSON key/value must be recognised; hits={:?}",
            report.hits
        );
        assert!(
            !out.contains("cgm_ed98d5ae4ac7"),
            "token must not survive redaction: {out}"
        );
        assert!(out.contains("auth_token"), "key name should stay readable");

        // 无空格转义形态 `\":\"` 同样要覆盖
        let tight = r#"\"password\":\"Sup3rSecretValue123456\""#;
        let (out2, rep2) = redact_text(tight);
        assert!(rep2.hits.contains(&"secret_kv".to_string()));
        assert!(!out2.contains("Sup3rSecretValue123456"), "{out2}");
    }

    #[test]
    fn redacts_prefixed_and_aws_and_bearer() {
        let (out, report) =
            redact_text("sk-ant-api03-ABCDEFGHIJKLMNOPQRST AKIAIOSFODNN7EXAMPLE Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig");
        assert!(report.hits.len() >= 3);
        assert!(!out.contains("ABCDEFGHIJKLMNOPQRST"));
        assert!(!out.contains("AKIAIOSFODNN7EXAMPLE"));
    }

    #[test]
    fn leaves_benign_text_untouched() {
        let (out, report) = redact_text("鹅厂上个月那笔紧急备件单 seq=12 金额 50000");
        assert!(!report.is_redacted());
        assert_eq!(out, "鹅厂上个月那笔紧急备件单 seq=12 金额 50000");
    }

    /// 结构化脱敏：凭据由键名识别，不依赖值的字符形态。
    /// 这里覆盖正则路径的结构性盲区——短口令、特殊字符、嵌套 JSON 字符串。
    #[test]
    fn structured_redaction_catches_what_regex_misses() {
        // 1) 短口令：正则要求 >=12 位，结构化按键名命中
        let (out, rep) = redact_structured(r#"{"password": "abc123", "user": "bob"}"#);
        assert!(rep.hits.contains(&"secret_kv".to_string()), "{:?}", rep.hits);
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("bob"), "非凭据字段不得受影响: {out}");

        // 2) 特殊字符值：正则字符集 [A-Za-z0-9_\-\.+/=] 之外的凭据
        let (out2, rep2) = redact_structured(r#"{"api_key": "p@$$w0rd!#%^&*"}"#);
        assert!(rep2.hits.contains(&"secret_kv".to_string()));
        assert!(!out2.contains("p@$$w0rd"), "{out2}");

        // 3) 嵌套 JSON 字符串：tool 输出常把整份 JSON 再序列化成字符串
        let nested = r#"{"stdout": "{\"auth_token\": \"cgm_abcdef0123456789\", \"pid\": 1}"}"#;
        let (out3, rep3) = redact_structured(nested);
        assert!(rep3.hits.contains(&"secret_kv".to_string()));
        assert!(!out3.contains("cgm_abcdef0123456789"), "{out3}");

        // 4) 计数类字段不得误伤（daily_token_spent 是数字，不是凭据）
        let (out4, rep4) = redact_structured(r#"{"daily_token_spent": 123456, "tokens": 987654}"#);
        assert!(out4.contains("123456"), "计数不应被脱敏: {out4}");
        assert!(out4.contains("987654"), "{out4}");
        assert!(!rep4.hits.contains(&"secret_kv".to_string()), "{:?}", rep4.hits);

        // 5) 非 JSON 纯文本：结构化路径跳过，正则兜底仍生效
        let (out5, rep5) = redact_structured("用 sk-ant-api03-ABCDEFGHIJKLMNOPQRST 调用");
        assert!(!out5.contains("ABCDEFGHIJKLMNOPQRST"), "{out5}");
        assert!(!rep5.hits.is_empty());
    }

    /// 结构化未命中时保留原始字节，不做无谓的重新序列化改写内容。
    #[test]
    fn structured_redaction_preserves_bytes_when_nothing_matches() {
        let original = "{  \"a\" :  1,   \"b\": \"x\"  }";
        let (out, rep) = redact_structured(original);
        assert!(!rep.is_redacted(), "{:?}", rep.hits);
        assert_eq!(out, original, "未命中时应逐字保留");
    }
    /// 时间戳被当成卡号打码，静默破坏会话内容（与溯源丢失同属「可检索内容
    /// 被静默 narrowing」）。这里锁住常见形态全部放行。
    #[test]
    fn card_rule_does_not_eat_timestamps_or_counters() {
        let cases = [
            ("unix_ms_timestamp", r#"{"ts": 1765612345678}"#),
            ("unix_s_timestamp", r#"{"ts": 1765612345}"#),
            ("duration_float", r#"{"durationSeconds": 6.0355}"#),
            ("port_and_pid", r#""port": 55985, "pid": 28184"#),
            ("iso_timestamp", "started_at: 2026-12-13T05:53:30.434Z"),
            ("memory_size", r#""42,076 K""#),
            ("seq_and_count", r#"{"seq": 2857, "searchCount": 0}"#),
            ("http_status_run", "401s=1 403s=0 uptime=181"),
            ("sha_prefix", "evt_01M9G5F45W7BFTFCGMTS3X8TR0"),
        ];
        let mut wrongly = Vec::new();
        for (name, input) in cases {
            let (out, report) = redact_text(input);
            if report.is_redacted() {
                wrongly.push(format!("{}: {} -> {}", name, input, out));
            }
        }
        assert!(
            wrongly.is_empty(),
            "benign numeric forms must not be redacted:\n{}",
            wrongly.join("\n")
        );
    }

    #[test]
    fn offload_roundtrip() {
        let dir = std::env::temp_dir().join(format!("cogmem-redact-test-{}", ulid::Ulid::new()));
        let big = "x".repeat(OFFLOAD_THRESHOLD + 1);
        let small = "tiny".to_string();
        assert!(offload_if_large(&dir, &small).unwrap().is_none());
        let (sha, _) = offload_if_large(&dir, &big).unwrap().unwrap();
        assert_eq!(sha.len(), 64);
        let back = load_artifact(&dir, &sha).unwrap();
        assert_eq!(back.len(), big.len());
        std::fs::remove_dir_all(&dir).ok();
    }
}