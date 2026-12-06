//! 真相源存储（SPEC §1.3、§3.1）：单写者 Writer Actor、rusqlite SoT、HawDB 投影、VFS 与备份。

pub mod actor;
pub mod backup;
pub mod db;
pub mod projection;
pub mod vfs;