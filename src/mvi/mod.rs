//! MVI 内核：`Intent`（唯一的输入词汇表）→ `reducer`（唯一的状态转移处）→ `Effect`（唯一的
//! 与世界打交道的方式），单向数据流。
//!
//! ```text
//!   View (src/ui)  ──dispatch(Intent)──▶  Store (store.rs)
//!        ▲                                  │  reduce(&mut Model, Intent) -> Vec<Effect>
//!        │                                  ▼
//!        └────── 只读快照 (state.rs) ── Model ── Effect ─▶ 世界（FS / 窗口 / 后台线程）
//!                                              ▲                    │
//!                                              └──── 回执 Intent ───┘
//! ```
//!
//! 三条规矩，违反任何一条就不算 MVI：
//! 1. UI 里不许出现「直接改数据」的代码——想干什么都得 `dispatch(Intent::…)`。
//! 2. `reducer` 只改 `Model`，不碰文件系统、不碰窗口、不碰组合运行时；需要就返回 `Effect`。
//! 3. 后台结果、定时器、对话框回执都从 `Intent` 这同一个门进，不开第二条改状态的路。
//!
//! 状态变了怎么通知视图：`Model::stamp` 每被改一次加一，`store` 在归约前后比一下，
//! 变了就在整个队列排空后 `bump()` 一次。这样既保住了「重组只读一个 u64」的性能，
//! 又不用再散落几十个 `bump()` 调用。

mod effect;
mod intent;
mod reducer;
mod store;

pub use effect::Effect;
pub use intent::{Intent, PendingOp};
pub use store::{dispatch, pump, startup};
