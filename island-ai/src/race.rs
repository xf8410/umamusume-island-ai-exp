//! Phase 2：无人岛剧本适配的 RACE + D-ARC 搜索策略。
//!
//! 与通用模板的差异（按无人岛实际剧本特性建模）：
//! 1. **候选全集**：`Stage::Train` 直接评估全部合法动作（通常 ≤9 个），不再按
//!    `greedy_priority` 截断到 8 个（旧实现会把优先级靠后的 `TuckerOuting` 砍掉）。
//! 2. **自适应 CRN 配对 Racing**：首轮 `init_rollouts=64` 逐臂采样，之后每轮样本数
//!    翻倍（上限 `max_rollouts`）；每轮用配对的单侧 z 检验淘汰统计显著劣于领跑臂
//!    的候选，算力集中到头部竞争臂。`z_threshold(n)` 阶梯与 umaai-matsuri 对齐。
//! 3. **D-ARC 风险开关**：`IslandLuckTracker` 记录零漂移 `z_luck`，`IslandRiskGate`
//!    在早盘/评价会紧迫/券临期/低体力时强制 λ=0；只有顺风安全局才按
//!    `λ = λ_max / (1 + exp(-k(z−z0)))` 动态释放右尾权重。参数在首轮冻结，
//!    同一决策内的各轮 Racing 与最终裁决共用同一 `(λ, z_luck, σ_rem, gate)`。
//! 4. **无中位数护栏**：无人岛终局方差大、右尾来自罕见高分，16 样本上的中位数
//!    护栏会误杀真正右尾臂；这里按用户结论移除，仅用大样本配对统计 + UCVaR。
//! 5. **时间一致 CRN 场景流**：场景槽种子 `seed_at(game.config.seed, slot)` 与回合
//!    无关，且模拟内全部随机流按 `(scenario_seed, turn, salt)` 无状态派生，因此
//!    第 t 回合和第 t+1 回合的 UCVaR 评估是同一组场景世界的嵌套延续（不再是
//!    每回合重新洗一套不相关样本）。

use crate::darc::{DarcConfig, DarcSnapshot, IslandLuckTracker};
use island_core::game::action::legal_actions;
use island_core::game::IslandGame;
use island_core::rng::seed_at;
use island_core::search::{DecisionPolicy, ScorePolicy, ScoreWeights};
use island_core::stats::{mean, paired_diff_stats, risk_objective, stddev};
use island_core::types::Action;
use island_core::{IslandError, IslandResult};
use island_sim::rollout_after_action_with_seed;

/// RACE 自适应淘汰的 z 阈值阶梯（对齐 umaai-matsuri `race_z_threshold`）。
pub fn race_z_threshold(n_planned: usize) -> f64 {
    if n_planned < 128 {
        3.5
    } else if n_planned < 256 {
        3.25
    } else if n_planned < 1024 {
        3.0
    } else {
        2.75
    }
}

/// Race 搜索参数。
#[derive(Clone, Debug)]
pub struct RaceConfig {
    /// 首轮每臂 rollout 数（对齐 umaai-matsuri `RACE_INIT_N = 64`）。
    pub init_rollouts: usize,
    /// 每臂 rollout 数上限（逐轮翻倍；默认 256 控制单局耗时，可用 `--race-max 8192`
    /// 打开完整预算）。
    pub max_rollouts: usize,
    /// 允许开始显著性淘汰的最小配对数。
    pub min_paired: usize,
    /// D-ARC / UCVaR 参数。
    pub darc: DarcConfig,
    /// rollout 基策略（增强后的规则感知 ScorePolicy）。
    pub base_policy: ScorePolicy,
}

impl Default for RaceConfig {
    fn default() -> Self {
        Self {
            init_rollouts: 64,
            max_rollouts: 256,
            min_paired: 32,
            darc: DarcConfig::default(),
            base_policy: ScorePolicy::new(ScoreWeights::RECOMMENDED),
        }
    }
}

/// 1-ply 自适应 RACE + D-ARC 策略（可跨线程/多局共享）。
#[derive(Default)]
pub struct RacePolicy {
    /// 搜索参数。
    pub config: RaceConfig,
    /// 按对局主种子隔离的零漂移 LuckTracker。
    luck: IslandLuckTracker,
}

impl RacePolicy {
    /// 用给定配置构造策略。
    pub fn new(config: RaceConfig) -> Self {
        Self {
            config,
            luck: IslandLuckTracker::default(),
        }
    }

    /// 场景槽种子：只依赖对局主种子与槽位，与当前回合无关（时间一致 CRN）。
    pub fn scenario_seed(game: &IslandGame, slot: u64) -> u64 {
        seed_at(game.config.seed, slot)
    }

    /// 当前存活臂上的纯均值领跑者（平局保留靠前臂）。
    fn mean_leader(alive: &[usize], samples: &[Vec<f64>]) -> usize {
        let mut leader = alive[0];
        let mut best = mean(&samples[leader]);
        for &i in &alive[1..] {
            let m = mean(&samples[i]);
            if m > best {
                best = m;
                leader = i;
            }
        }
        leader
    }

    /// 在存活臂上按冻结的 D-ARC 上下文做终局裁决；样本数相等，平局优先均值领跑。
    fn final_pick(
        alive: &[usize],
        samples: &[Vec<f64>],
        snap: &DarcSnapshot,
        alpha: f64,
    ) -> IslandResult<usize> {
        let leader = Self::mean_leader(alive, samples);
        let objective = |idx: usize| -> IslandResult<f64> {
            if snap.lambda > 0.0 {
                risk_objective(&samples[idx], snap.lambda, alpha)
            } else {
                Ok(mean(&samples[idx]))
            }
        };
        let mut best = alive[0];
        let mut best_j = objective(best)?;
        for &i in &alive[1..] {
            let j = objective(i)?;
            let tie_better = if i == leader && best != leader {
                true
            } else if i == leader || best == leader {
                false
            } else {
                i < best
            };
            if j > best_j || (j == best_j && tie_better) {
                best = i;
                best_j = j;
            }
        }
        Ok(best)
    }
}

impl DecisionPolicy for RacePolicy {
    fn decide(&self, game: &IslandGame) -> IslandResult<Action> {
        let cands = legal_actions(game)?;
        if cands.is_empty() {
            return Err(IslandError::NoLegalAction(game.turn));
        }
        if cands.len() == 1 || self.config.max_rollouts == 0 || self.config.init_rollouts == 0 {
            return Ok(cands[0]);
        }
        // 候选全集：不截断（无人岛 Train 阶段合法动作 ≤9，TuckerOuting 等必须入池）。
        let k = cands.len();
        let init = self
            .config
            .init_rollouts
            .min(self.config.max_rollouts)
            .max(1);
        let max_n = self.config.max_rollouts.max(init);

        let mut samples: Vec<Vec<f64>> = vec![Vec::new(); k];
        let mut alive: Vec<usize> = (0..k).collect();
        let mut frozen: Option<DarcSnapshot> = None;
        let mut target = init;

        loop {
            // 1) 对所有存活臂补齐 [n_planned, target) 的配对槽位样本。
            for &idx in &alive {
                let cand = cands[idx];
                let row = &mut samples[idx];
                for slot in row.len()..target {
                    let seed = Self::scenario_seed(game, slot as u64);
                    let r =
                        rollout_after_action_with_seed(game, cand, &self.config.base_policy, seed)?;
                    row.push(f64::from(r.final_score));
                }
            }
            let n_planned = target;
            alive.retain(|&i| samples[i].len() >= n_planned);
            if alive.is_empty() {
                return Ok(cands[0]);
            }

            // 2) 首轮后冻结 D-ARC 上下文（λ / z_luck / σ_rem / gate）。
            let leader = Self::mean_leader(&alive, &samples);
            if frozen.is_none() {
                let leader_mean = mean(&samples[leader]);
                let leader_sd = stddev(&samples[leader]);
                frozen = Some(
                    self.luck
                        .observe(game, leader_mean, leader_sd, &self.config.darc),
                );
            }
            let Some(snap) = frozen else {
                return Ok(cands[0]);
            };

            if alive.len() <= 1 || n_planned >= max_n {
                break;
            }

            // 3) D-ARC 保护集：均值领跑 + 当前 D-ARC 首选 + 目标值不劣于领跑的右尾臂。
            let mut protected = vec![false; k];
            protected[leader] = true;
            if snap.lambda > 0.0 {
                let alpha = self.config.darc.alpha;
                let leader_j = risk_objective(&samples[leader], snap.lambda, alpha)?;
                let mut top = leader;
                let mut top_j = f64::NEG_INFINITY;
                for &i in &alive {
                    let j = risk_objective(&samples[i], snap.lambda, alpha)?;
                    if j >= leader_j {
                        protected[i] = true;
                    }
                    if j > top_j || (j == top_j && i == leader) {
                        top_j = j;
                        top = i;
                    }
                }
                protected[top] = true;
            }

            // 4) 配对 z 检验淘汰显著劣于领跑臂的候选（保护集免淘汰）。
            let z_thr = race_z_threshold(n_planned);
            let min_paired = self.config.min_paired.min(max_n);
            let mut next_alive = Vec::with_capacity(alive.len());
            for &i in &alive {
                if protected[i] || i == leader {
                    next_alive.push(i);
                    continue;
                }
                let (dmean, se) = paired_diff_stats(&samples[leader], &samples[i]);
                let significant = n_planned >= min_paired
                    && dmean > 0.0
                    && se.is_finite()
                    && se > 0.0
                    && dmean / se > z_thr;
                if !significant {
                    next_alive.push(i);
                }
            }
            alive = next_alive;
            if alive.len() <= 1 {
                break;
            }
            let next_target = n_planned.saturating_mul(2).min(max_n);
            if next_target <= n_planned {
                break;
            }
            target = next_target;
        }

        let snap = frozen.ok_or(IslandError::NoLegalAction(game.turn))?;
        let pick = Self::final_pick(&alive, &samples, &snap, self.config.darc.alpha)?;
        Ok(cands[pick])
    }

    fn name(&self) -> &'static str {
        "race"
    }

    fn explain(&self, game: &IslandGame, action: Action) -> String {
        format!(
            "race RACE+DARC(init_n={}, max_n={}, α={}, λ_max={}) 选 {}（回合{}·体力{}·券{}）",
            self.config.init_rollouts,
            self.config.max_rollouts,
            self.config.darc.alpha,
            self.config.darc.lambda_max,
            action.label(),
            game.turn + 1,
            game.vital,
            game.tickets
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use island_core::config::IslandConfig;
    use island_core::game::phase_for_turn;
    use island_core::types::Stage;

    fn test_policy(init: usize, max: usize) -> RacePolicy {
        RacePolicy::new(RaceConfig {
            init_rollouts: init,
            max_rollouts: max,
            min_paired: 2,
            ..Default::default()
        })
    }

    #[test]
    fn z_threshold_ladder_matches_reference() {
        assert_eq!(race_z_threshold(64), 3.5);
        assert_eq!(race_z_threshold(128), 3.25);
        assert_eq!(race_z_threshold(256), 3.0);
        assert_eq!(race_z_threshold(1024), 2.75);
    }

    #[test]
    fn scenario_seed_is_turn_independent() {
        let mut g = IslandGame::new(IslandConfig {
            seed: 7,
            ..Default::default()
        })
        .unwrap();
        g.turn = 10;
        let s10 = RacePolicy::scenario_seed(&g, 3);
        g.turn = 11;
        let s11 = RacePolicy::scenario_seed(&g, 3);
        assert_eq!(s10, s11, "CRN 场景槽种子不得随回合变化");
        assert_ne!(s10, RacePolicy::scenario_seed(&g, 4));
    }

    #[test]
    fn race_returns_legal_and_is_deterministic() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 10;
        g.stage = Stage::Train;
        g.phase = phase_for_turn(10);
        g.tickets = 1;
        g.tucker_met = true;
        g.ensure_panel();
        let p = test_policy(4, 8);
        let a = p.decide(&g).unwrap();
        let b = p.decide(&g).unwrap();
        assert_eq!(a, b);
        assert!(legal_actions(&g).unwrap().contains(&a));
    }

    #[test]
    fn full_candidate_set_keeps_tucker_outing() {
        // 第 11 回合（索引 10）：外出开放区间 8..=60 内，应保留 TuckerOuting。
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 10;
        g.stage = Stage::Train;
        g.phase = phase_for_turn(10);
        g.tucker_met = true;
        g.ensure_panel();
        let acts = legal_actions(&g).unwrap();
        assert!(
            acts.iter().any(|a| matches!(a, Action::TuckerOuting(_))),
            "测试局面应允许塔克外出，实际动作={acts:?}"
        );
        let p = test_policy(2, 2);
        let chosen = p.decide(&g).unwrap();
        assert!(acts.contains(&chosen));
    }

    #[test]
    fn race_zero_budget_falls_back_to_legal_order() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 5;
        g.ensure_panel();
        let acts = legal_actions(&g).unwrap();
        assert!(acts.len() > 1);
        let p = RacePolicy::new(RaceConfig {
            init_rollouts: 0,
            max_rollouts: 0,
            ..Default::default()
        });
        assert_eq!(p.decide(&g).unwrap(), acts[0]);
    }

    #[test]
    fn final_pick_uses_darc_only_when_lambda_positive() {
        // 两臂同均值：A 右尾更肥；λ=0 保持均值领跑（平局靠前），λ>0 应选右尾臂 B。
        let samples = vec![
            vec![100.0, 100.0, 100.0, 100.0],
            vec![80.0, 80.0, 80.0, 160.0],
        ];
        let safe = crate::darc::IslandRiskGate::default();
        let snap0 = DarcSnapshot {
            lambda: 0.0,
            z_luck: None,
            sigma_rem: 100.0,
            gate: safe,
        };
        assert_eq!(
            RacePolicy::final_pick(&[0, 1], &samples, &snap0, 0.25).unwrap(),
            0
        );
        let snap1 = DarcSnapshot {
            lambda: 0.35,
            z_luck: Some(2.0),
            sigma_rem: 100.0,
            gate: safe,
        };
        // λ=0.35 时 A: 100；B: 0.65*100 + 0.35*160 = 121 → 选 B。
        assert_eq!(
            RacePolicy::final_pick(&[0, 1], &samples, &snap1, 0.25).unwrap(),
            1
        );
    }
}
