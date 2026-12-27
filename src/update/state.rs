//! 檢查流程的狀態：同時只認一次檢查，手動優先於自動，過期結果一律拒收。

use super::{CheckError, Outcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Automatic,
    Manual,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// 尚未檢查，或自動檢查沒有需要告知的結果。
    #[default]
    Idle,
    Checking,
    Done(Outcome),
    Failed(CheckError),
}

#[derive(Debug, Default)]
pub struct CheckState {
    generation: u64,
    running: Option<Origin>,
    automatic_used: bool,
    phase: Phase,
}

impl CheckState {
    /// 開始檢查並回傳編號；不該開始時回傳 `None`。
    /// 自動檢查只有一次機會，且不打斷任何已開始過的檢查。
    pub fn begin(&mut self, origin: Origin) -> Option<u64> {
        let allowed = match origin {
            Origin::Automatic => !self.automatic_used && self.generation == 0,
            Origin::Manual => self.running != Some(Origin::Manual),
        };
        if !allowed {
            return None;
        }
        self.automatic_used = true;
        self.generation += 1;
        self.running = Some(origin);
        if origin == Origin::Manual {
            self.phase = Phase::Checking;
        }
        Some(self.generation)
    }

    /// 套用結果。過期的編號不改變任何狀態並回傳 `None`。
    pub fn finish(
        &mut self,
        generation: u64,
        result: Result<Outcome, CheckError>,
    ) -> Option<Origin> {
        if generation != self.generation {
            return None;
        }
        let origin = self.running.take()?;
        self.phase = match (origin, result) {
            (_, Ok(outcome @ Outcome::Available(_))) => Phase::Done(outcome),
            (Origin::Automatic, _) => Phase::Idle,
            (Origin::Manual, Ok(outcome)) => Phase::Done(outcome),
            (Origin::Manual, Err(error)) => Phase::Failed(error),
        };
        Some(origin)
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }
}
