//! 真相源存储（SPEC §1.3、§3.1）：单写者 Writer Actor、rusqlite SoT、
//! 写前脱敏与 Blob 卸载、分节工作记忆、Cognitive VFS、索引重建。

pub mod actor;
pub mod backup;
pub mod db;
pub mod redact;
pub mod vfs;
pub mod working_memory;