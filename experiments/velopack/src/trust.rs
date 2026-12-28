// 驗收程式與正式版使用相同的完整套件驗證。
#[path = "../../../src/update/pack/trust.rs"]
mod shared;
pub use shared::*;
use super::{APP_ID, Version};
const MAIN_EXE: &str = "folderhelm-velopack.exe";
