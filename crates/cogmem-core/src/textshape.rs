//! 文本形态判定（共享单一真相）：人话 vs 机器形态。
//!
//! 机器形态 = 工具 stdout JSON 转储、JSON 对象/数组、或含字面转义序列
//! （`\n` `\t` `\r` `\uXXXX`）的文本。消费方：
//! - `store::wiki` 主题页净化（ISSUE 6：机器形态不得 inline 进正文）；
//! - `memory::distill_queue` 蒸馏抽取闸门（机器形态不成记忆候选）；
//! - server digest「低风险清理」扫描（机器形态记忆治理入口）。
//!
//! 判定必须确定性、零 LLM、无随机（与底座铁律一致）。

/// 机器形态判定：JSON 对象/数组、stdout 转储、会话系统标记（command/环境上下文
/// XML 标签）、技能/AGENTS.md/续会话样板前缀，或含字面转义序列（\n \t \r \uXXXX）
/// 或前缀后内嵌 JSON 对象（如「学习: {"tool":…}」）的文本。
pub fn is_machine_shaped(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with('{') || t.starts_with('[') {
        return true;
    }
    if t.contains("\\n") || t.contains("\\t") || t.contains("\\r") || has_unicode_escape(t) {
        return true;
    }
    if let Some(i) = t.find('{') {
        if t[i + 1..].trim_start().starts_with('"') {
            return true;
        }
    }
    // 会话系统标记与样板前缀（二轮真机测试：命令标记/技能基目录/续会话样板
    // 不是 JSON 也不是转义串，但同样不是人类记忆素材）
    const MARKUP_PREFIXES: &[&str] = &[
        "<command-",
        "<local-command",
        "<environment_context",
        "<system-",
        "<context-",
        "<recommended_plugins",
        "<system-reminder",
        "<user-prompt",
    ];
    if MARKUP_PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    const BOILERPLATE_PREFIXES: &[&str] = &[
        "Base directory for this skill:",
        "# AGENTS.md instructions for",
        "Name this chat",
        "This session is being continued from",
        "Read C:\\",
        "Read D:\\",
        "Read E:\\",
        "Read /",
    ];
    if BOILERPLATE_PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    false
}

/// 是否含 `\uXXXX`（4 位十六进制）转义。
fn has_unicode_escape(s: &str) -> bool {
    let b = s.as_bytes();
    (0..b.len().saturating_sub(5)).any(|i| {
        b[i] == b'\\'
            && b[i + 1] == b'u'
            && b[i + 2..i + 6].iter().all(|c| c.is_ascii_hexdigit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_vs_human_shaped() {
        // 机器形态：JSON 转储 / 字面转义 / 前缀后内嵌 JSON
        assert!(is_machine_shaped(r#"{"a":1}"#));
        assert!(is_machine_shaped("[1,2,3]"));
        assert!(is_machine_shaped("学习: \"构建\\n测试\""));
        assert!(is_machine_shaped(r#"学习: {"tool":"Bash"}"#));
        assert!(is_machine_shaped("\\u4e2d\\u6587"));
        assert!(is_machine_shaped(r#"{"stdout": "pid 33292\nhealth 200"}"#));
        // 二轮真机测试新增：会话系统标记与样板前缀
        assert!(is_machine_shaped(
            "<command-message>pstack:poteto-mode</command-message>"
        ));
        assert!(is_machine_shaped(
            "<local-command-stdout>Error: Fetching the marketplace"
        ));
        assert!(is_machine_shaped(
            "<environment_context>\n  <cwd>E:\\proj</cwd>"
        ));
        assert!(is_machine_shaped(
            "<recommended_plugins>
Here is a list of plugins"
        ));
        assert!(is_machine_shaped("<system-reminder>hook fired"));
        assert!(is_machine_shaped(
            "Base directory for this skill: C:\\Users\\op\\.claude\\skills\\x"
        ));
        assert!(is_machine_shaped("# AGENTS.md instructions for C:\\Users\\op"));
        assert!(is_machine_shaped("Name this chat from the user's first request."));
        assert!(is_machine_shaped(
            "This session is being continued from a previous conversation"
        ));
        // 人话：普通文本 / Windows 路径 / 空串 / 提及标签或路径的聊天句
        assert!(!is_machine_shaped("SQLite WAL gives concurrency"));
        assert!(!is_machine_shaped("我偏好 PDF 报表，一律用 PDF 格式"));
        assert!(!is_machine_shaped("C:\\Users\\op\\Desktop\\proj"));
        assert!(!is_machine_shaped(""));
        assert!(!is_machine_shaped("帮我看看 [xerrors/Yuxi](https://github.com/xerrors/Yuxi) 这个项目"));
        assert!(!is_machine_shaped("我记得有个团队用的 llm wiki 项目叫 cowiki，你看看怎么用"));
    }
}