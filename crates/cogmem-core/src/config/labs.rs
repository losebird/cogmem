//! 实验室开关（P9）：实验特性的隔离持久化（`<home>/labs.json`）。
//!
//! 隔离铁律：实验特性未经显式开启**不得触及默认面**。读取侧一律以
//! [`LabsConfig::enabled`] 为门；文件缺失/损坏全回落为关（零 LLM 同构：
//! 未配置 = 不启用，不报错）。

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{CogMemError, Result};

/// 已知实验开关 ID 注册表（UI 按 ID 映射各自 i18n 文案）。
pub const KNOWN_LABS: &[&str] = &["home_feed", "home_briefing"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LabsConfig {
    #[serde(default)]
    pub flags: BTreeMap<String, bool>,
}

impl LabsConfig {
    pub fn path(home: &Path) -> std::path::PathBuf {
        home.join("labs.json")
    }

    /// 读取开关；文件不存在或损坏均返回全关（实验特性不触及默认面）。
    pub fn load(home: &Path) -> Self {
        std::fs::read(Self::path(home))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    /// 落盘开关文件。
    pub fn save(&self, home: &Path) -> Result<()> {
        let body = serde_json::to_string_pretty(self)?;
        std::fs::write(Self::path(home), body)?;
        Ok(())
    }

    /// 开关是否开启；未登记 = 关。
    pub fn enabled(&self, id: &str) -> bool {
        self.flags.get(id).copied().unwrap_or(false)
    }

    /// 置开关；未登记 ID 拒绝（防 UI 误写注册表外键）。
    pub fn set(&mut self, id: &str, on: bool) -> Result<()> {
        if !KNOWN_LABS.contains(&id) {
            return Err(CogMemError::Invalid(format!("unknown lab: {id}")));
        }
        self.flags.insert(id.to_string(), on);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_home(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cogmem-labs-{tag}-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_is_all_off() {
        let home = tmp_home("missing");
        let labs = LabsConfig::load(&home);
        for id in KNOWN_LABS {
            assert!(!labs.enabled(id), "{id} must default off");
        }
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn corrupt_file_is_all_off() {
        let home = tmp_home("corrupt");
        std::fs::write(LabsConfig::path(&home), b"not json").unwrap();
        let labs = LabsConfig::load(&home);
        assert!(!labs.enabled("home_feed"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn save_load_roundtrip_and_set_gates_registry() {
        let home = tmp_home("roundtrip");
        let mut labs = LabsConfig::load(&home);
        labs.set("home_feed", true).unwrap();
        assert!(labs.set("nope", true).is_err(), "unknown lab rejected");
        labs.save(&home).unwrap();
        let loaded = LabsConfig::load(&home);
        assert!(loaded.enabled("home_feed"));
        assert!(!loaded.enabled("home_briefing"));
        std::fs::remove_dir_all(&home).ok();
    }
}