//! 无人岛剧本适配的 D-ARC：零漂移 LuckTracker + 安全门控 + 动态 λ(z_luck)。
//!
//! 与 umaai-matsuri 的 D-ARC 同构，但改成无人岛可观测口径：
//! - `IslandLuckTracker` 逐回合记录「基准策略估值（领跑臂 rollout 均值）」的漂移，
//!   用剩余随机方差归一化为 `z_luck`；同一回合重复查询幂等，`turn==0` 或回退自动清零。
//! - `IslandRiskGate` 在早盘 / 评价会临近且未满额 / 券面临作废 / 体力过低时强制 λ=0，
//!   只有顺风安全局才按 logistic 动态释放右尾权重。
//! - 不再使用「小样本中位数护栏」：无人岛终局方差极大且右尾来自罕见高分，
//!   中位数护栏会把真正的右尾臂误杀；尾部控制交给大样本配对 Race + UCVaR。

use island_core::game::{evaluation_turn, ticket, IslandGame};
use island_core::{data, NUM_PLANS, TOTAL_TURNS};
use std::collections::HashMap;
use std::sync::Mutex;

/// D-ARC 参数（默认值对齐 umaai-matsuri `DarcConfig`）。
#[derive(Clone, Copy, Debug)]
pub struct DarcConfig {
    /// 右尾权重上限（安全局顺风时）。
    pub lambda_max: f64,
    /// z_luck 的 logistic 斜率。
    pub lambda_k: f64,
    /// z_luck 中心点（z=z0 时 λ=λ_max/2）。
    pub z0: f64,
    /// z_luck 死区：≤ z_cut 直接 λ=0。
    pub z_cut: f64,
    /// λ 过小截断阈值。
    pub lambda_eps: f64,
    /// 早盘强制安全门控的最小回合数（索引）。
    pub min_turn: usize,
    /// UCVaR 尾部带宽 α。
    pub alpha: f64,
    /// gambler 剩余方差衰减 gamma0。
    pub gamma0: f64,
    /// 剩余方差在末回合的兜底标准差。
    pub final_sigma: f64,
}

impl Default for DarcConfig {
    fn default() -> Self {
        Self {
            lambda_max: 0.35,
            lambda_k: 2.5,
            z0: 0.75,
            z_cut: 0.20,
            lambda_eps: 0.02,
            min_turn: 12,
            alpha: 0.15,
            gamma0: 0.70,
            final_sigma: 500.0,
        }
    }
}

/// 无人岛 D-ARC 风险安全门控。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IslandRiskGate {
    /// 早盘（尚未进入中盘）。
    pub early_turn: bool,
    /// 距下次评价会 ≤6 回合且本期尚未达到大好评满额线。
    pub checkpoint_tight: bool,
    /// 券临近清零（65–72 回合）或即将被阈值新券覆盖。
    pub ticket_expiring: bool,
    /// 体力过低，训练失败风险抬头。
    pub low_vital: bool,
}

impl IslandRiskGate {
    /// 是否允许开启右尾风险偏好。
    pub fn is_safe(&self) -> bool {
        !(self.early_turn || self.checkpoint_tight || self.ticket_expiring || self.low_vital)
    }
}

/// 从当前公开局面构造安全门控。
pub fn island_risk_gate(game: &IslandGame, cfg: &DarcConfig) -> IslandRiskGate {
    let early_turn = game.turn < cfg.min_turn;
    let phase = game.current_plan.min(NUM_PLANS - 1);
    let tier = game.tucker_tier();
    let target = data::great_threshold(phase, tier).unwrap_or(0) as i32;
    let dev = game.dev_pt[phase];
    let near_evaluation = (0..=6).any(|d| {
        game.turn
            .checked_add(d)
            .is_some_and(|t| t < TOTAL_TURNS && evaluation_turn(t).is_some())
    });
    let checkpoint_tight = near_evaluation && dev < target;
    let ticket_expiring =
        ticket::in_clear_countdown(game) || ticket::at_risk_of_waste(game, 60).unwrap_or(false);
    let low_vital = game.vital < 30;
    IslandRiskGate {
        early_turn,
        checkpoint_tight,
        ticket_expiring,
        low_vital,
    }
}

/// 单回合冻结的 D-ARC 上下文（同一决策内的各轮 Racing 共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DarcSnapshot {
    pub lambda: f64,
    pub z_luck: Option<f64>,
    pub sigma_rem: f64,
    pub gate: IslandRiskGate,
}

/// λ(z_luck) 动态开关：门控不安全 / 死区 / 非有限值一律 0。
pub fn effective_lambda(cfg: &DarcConfig, z_luck: Option<f64>, gate: &IslandRiskGate) -> f64 {
    if !gate.is_safe() || cfg.lambda_max <= 0.0 {
        return 0.0;
    }
    let Some(z) = z_luck.filter(|z| z.is_finite()) else {
        return 0.0;
    };
    if z <= cfg.z_cut {
        return 0.0;
    }
    let raw = cfg.lambda_max / (1.0 + (-cfg.lambda_k * (z - cfg.z0)).exp());
    if raw < cfg.lambda_eps {
        0.0
    } else {
        raw
    }
}

/// 零漂移 LuckTracker 的内部状态。
#[derive(Clone, Debug, Default)]
struct TrackerState {
    last_turn: Option<usize>,
    first_turn: usize,
    initial_stdev: Option<f64>,
    prev_pred: Option<f64>,
    total_luck: f64,
    sum_sq_luck: f64,
    cached: Option<DarcSnapshot>,
}

impl TrackerState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn snapshot(
        &mut self,
        turn: usize,
        pred: f64,
        rollout_stdev: f64,
        gate: IslandRiskGate,
        cfg: &DarcConfig,
    ) -> DarcSnapshot {
        if turn == 0 || self.last_turn.is_some_and(|lt| turn < lt) {
            self.reset();
        }
        // 同一回合重复调用（例如外部重复查询同一局面）保持幂等。
        if self.last_turn == Some(turn) {
            if let Some(s) = self.cached {
                return s;
            }
        }
        let first = self.last_turn.is_none();
        if first {
            self.first_turn = turn;
            self.initial_stdev = (rollout_stdev > 0.0).then_some(rollout_stdev);
        } else if let Some(prev) = self.prev_pred {
            let delta = pred - prev;
            if delta.is_finite() {
                self.total_luck += delta;
                self.sum_sq_luck += delta * delta;
            }
        }
        if pred.is_finite() {
            self.prev_pred = Some(pred);
        }
        let elapsed = turn.saturating_sub(self.first_turn);
        let total = TOTAL_TURNS as f64;
        let rem_frac = (TOTAL_TURNS.saturating_sub(turn) as f64 / total).max(0.0);
        let gamma_t = 1.0 - (1.0 - cfg.gamma0) * rem_frac;
        let mut sigma_rem = if rollout_stdev > 0.0 {
            gamma_t * rollout_stdev
        } else {
            0.0
        };
        if sigma_rem <= 0.0 {
            sigma_rem = cfg.final_sigma * rem_frac.sqrt();
        }
        let z_luck = if elapsed == 0 {
            None
        } else {
            let sd0 = self.initial_stdev.unwrap_or(rollout_stdev.max(0.0));
            let v_theory = (sd0 * sd0 - rollout_stdev * rollout_stdev).max(0.0);
            let v0_turn = (cfg.gamma0 * sd0).powi(2) / total;
            let v_prior = v_theory.max(v0_turn * elapsed as f64);
            let v_elapsed = 0.5 * (v_prior + self.sum_sq_luck);
            Some(self.total_luck / v_elapsed.max(1.0).sqrt())
        };
        let lambda = effective_lambda(cfg, z_luck, &gate);
        let snap = DarcSnapshot {
            lambda,
            z_luck,
            sigma_rem,
            gate,
        };
        self.last_turn = Some(turn);
        self.cached = Some(snap);
        snap
    }
}

/// 按对局主种子隔离的 LuckTracker 表（策略可在多线程/多局间共享）。
#[derive(Debug, Default)]
pub struct IslandLuckTracker {
    states: Mutex<HashMap<u64, TrackerState>>,
}

impl IslandLuckTracker {
    /// 观测本回合领跑臂的基准估值与 rollout 标准差，返回冻结后的 D-ARC 上下文。
    pub fn observe(
        &self,
        game: &IslandGame,
        pred_score: f64,
        rollout_stdev: f64,
        cfg: &DarcConfig,
    ) -> DarcSnapshot {
        let gate = island_risk_gate(game, cfg);
        let mut states = self
            .states
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let state = states.entry(game.config.seed).or_default();
        state.snapshot(game.turn, pred_score, rollout_stdev, gate, cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn safe_gate() -> IslandRiskGate {
        IslandRiskGate::default()
    }

    #[test]
    fn lambda_is_zero_when_gate_unsafe_or_in_deadzone() {
        let cfg = DarcConfig::default();
        let unsafe_gate = IslandRiskGate {
            checkpoint_tight: true,
            ..Default::default()
        };
        assert_eq!(effective_lambda(&cfg, Some(5.0), &unsafe_gate), 0.0);
        assert_eq!(effective_lambda(&cfg, None, &safe_gate()), 0.0);
        assert_eq!(effective_lambda(&cfg, Some(0.1), &safe_gate()), 0.0);
        let l = effective_lambda(&cfg, Some(2.0), &safe_gate());
        assert!(l > 0.0 && l <= cfg.lambda_max);
    }

    #[test]
    fn tracker_freezes_within_turn_and_resets_on_new_game() {
        let cfg = DarcConfig::default();
        let mut st = TrackerState::default();
        let g = safe_gate();
        let s1 = st.snapshot(12, 1000.0, 100.0, g, &cfg);
        assert_eq!(s1.lambda, 0.0, "首回合无漂移，z 未定义");
        // 同回合重复调用幂等。
        let s1b = st.snapshot(12, 9999.0, 50.0, g, &cfg);
        assert_eq!(s1, s1b);
        // 下一回合顺风漂移开启 λ。
        let s2 = st.snapshot(13, 1600.0, 90.0, g, &cfg);
        assert!(s2.z_luck.unwrap() > 0.0);
        assert!(s2.lambda > 0.0);
        // 新对局 turn=0 自动清零。
        let s3 = st.snapshot(0, 0.0, 100.0, g, &cfg);
        assert_eq!(s3.lambda, 0.0);
        assert_eq!(s3.z_luck, None);
    }

    #[test]
    fn tracker_zero_drift_gives_non_positive_z() {
        let cfg = DarcConfig::default();
        let mut st = TrackerState::default();
        let g = safe_gate();
        st.snapshot(12, 1000.0, 100.0, g, &cfg);
        // 预测终局分没有漂移（甚至略低）→ z ≤ 0 → λ=0。
        let s = st.snapshot(14, 990.0, 95.0, g, &cfg);
        assert!(s.z_luck.unwrap() <= 0.0);
        assert_eq!(s.lambda, 0.0);
    }
}
