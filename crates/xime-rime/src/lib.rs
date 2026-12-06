//! 高层 Rime 引擎门面。
//!
//! 两个后端二选一，**不混用**：
//!
//! - 默认：C++ librime（`engine.rs`，经 `librime` / `librime-sys2` 绑定）；
//! - `--features libxime`：纯 Rust 引擎（`engine_libxime.rs`，来自 ../libxime）。
//!
//! 两者对外暴露同一套类型与函数，宿主（XimeYi / XimeYao）不需要改调用点。

#[cfg(not(feature = "libxime"))]
pub mod engine;
#[cfg(feature = "libxime")]
#[path = "engine_libxime.rs"]
pub mod engine;

pub use engine::{
    Candidate, CandidateList, Composition, RimeEngine, RimeEngineStatus, RimeError, rime_init,
    rime_init_with, user_data_dir,
};
