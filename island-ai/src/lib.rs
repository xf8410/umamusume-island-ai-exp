//! 在线/基线决策装配层。
//! Phase 0：random / greedy；Phase 1：refined（用券时机感知）；
//! Phase 2：race（1-ply Race + CRN + D-ARC，见 [`race`]）与 rollout（1-ply 确定性 Rollout，见 [`rollout`]）。

pub mod darc;
pub mod race;
pub mod rollout;

use island_core::game::action::legal_actions;
use island_core::game::ticket::{
    at_risk_of_waste, in_clear_countdown, should_hold_for_maturity, should_use_ticket,
};
use island_core::game::IslandGame;
use island_core::search::{DecisionPolicy, GreedyPolicy, RandomPolicy, ScorePolicy};
use island_core::types::Action;
use island_core::{IslandError, IslandResult};
use race::RacePolicy;
use std::sync::OnceLock;

/// 策略选择。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyKind {
    /// 随机（Phase 0 baseline）。
    Random,
    /// 贪心（Phase 0 baseline）。
    Greedy,
    /// 细化策略（Phase 1）：用券时机感知。
    Refined,
    /// 1-ply Race + CRN + D-ARC 搜索（Phase 2）。
    Race,
    /// 终局分导向的即时收益贪心（按回合面板）。
    Score,
    /// 以 ScorePolicy 为基策略的 1-ply 确定性 Rollout。
    Rollout,
}

impl PolicyKind {
    /// 由字符串解析策略名。
    pub fn parse(s: &str) -> IslandResult<Self> {
        match s {
            "random" => Ok(Self::Random),
            "greedy" | "" => Ok(Self::Greedy),
            "refined" => Ok(Self::Refined),
            "race" => Ok(Self::Race),
            "score" => Ok(Self::Score),
            "rollout" | "lookahead" => Ok(Self::Rollout),
            _ => Err(IslandError::NoLegalAction(0)),
        }
    }

    /// 构造策略实例（trait object）。
    pub fn build(self) -> &'static dyn DecisionPolicy {
        match self {
            Self::Random => &RandomPolicy,
            Self::Greedy => &GreedyPolicy,
            Self::Refined => &RefinedPolicy,
            Self::Race => {
                static RACE: OnceLock<RacePolicy> = OnceLock::new();
                RACE.get_or_init(RacePolicy::default)
            }
            Self::Score => {
                static SCORE: OnceLock<ScorePolicy> = OnceLock::new();
                SCORE.get_or_init(ScorePolicy::default)
            }
            Self::Rollout => {
                static ROLLOUT: OnceLock<rollout::RolloutPolicy> = OnceLock::new();
                ROLLOUT.get_or_init(rollout::RolloutPolicy::default)
            }
        }
    }

    /// 策略名。
    pub fn name(self) -> &'static str {
        match self {
            Self::Random => "random",
            Self::Greedy => "greedy",
            Self::Refined => "refined",
            Self::Race => "race",
            Self::Score => "score",
            Self::Rollout => "rollout",
        }
    }
}

/// Phase 1 细化策略：用券时机感知的贪心。
///
/// 相对 `GreedyPolicy` 的改进：
/// - 清零倒计时（65–72 回合）：岛训券优先用尽（避免 URA 清零浪费）。
/// - 阈值覆盖风险：临近阈值且持券时，优先岛训推进跨线（避免旧券被覆盖）。
/// - 其余情况沿用贪心（训练最弱属性）。
pub struct RefinedPolicy;

impl DecisionPolicy for RefinedPolicy {
    fn decide(&self, game: &IslandGame) -> IslandResult<Action> {
        let acts = legal_actions(game)?;
        if acts.is_empty() {
            return Err(IslandError::NoLegalAction(game.turn));
        }
        let near_pt = 80; // 一次岛训约贡献的发展 Pt 量级。
                          // 清零倒计时 / 阈值覆盖风险：岛训优先用尽。
        let ticket_urgent = acts.contains(&Action::IslandTrain)
            && should_use_ticket(game, near_pt)?
            && (in_clear_countdown(game) || at_risk_of_waste(game, near_pt)?);
        if ticket_urgent {
            return Ok(Action::IslandTrain);
        }
        // 攒券等待设施成熟：从候选中排除岛训，按贪心选次优动作。
        if acts.contains(&Action::IslandTrain) && should_hold_for_maturity(game, 1.5)? {
            return self.greedy_excluding(&acts, game);
        }
        GreedyPolicy.decide(game)
    }

    fn name(&self) -> &'static str {
        "refined"
    }
}

impl RefinedPolicy {
    /// 在给定候选（已排除岛训）上按贪心优先级选最优动作。
    fn greedy_excluding(&self, acts: &[Action], game: &IslandGame) -> IslandResult<Action> {
        let caps = game.stat_limits;
        let mut weakest_first: Vec<usize> = (0..5).collect();
        weakest_first.sort_by(|&a, &b| {
            let ra = game.stats.values[a] as f64 / caps[a] as f64;
            let rb = game.stats.values[b] as f64 / caps[b] as f64;
            ra.partial_cmp(&rb).unwrap_or(core::cmp::Ordering::Equal)
        });
        let rank = |stat: usize| weakest_first.iter().position(|&s| s == stat).unwrap_or(5);
        let priority = |a: Action| -> (u8, usize) {
            match a {
                Action::Train(stat) | Action::CampTrain(stat) => (1, rank(stat)),
                Action::TargetRace => (2, 0),
                Action::Rest => (3, 0),
                Action::OptionalRace => (4, 0),
                Action::TuckerOuting(_) => (5, 0),
                Action::EventUp | Action::EventDown => (6, 0),
                Action::IslandTrain => (7, 0), // 攒券时排除，理论上不会出现。
            }
        };
        acts.iter()
            .copied()
            .filter(|&a| a != Action::IslandTrain)
            .min_by_key(|&a| priority(a))
            .ok_or(IslandError::NoLegalAction(game.turn))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use island_core::config::IslandConfig;

    #[test]
    fn parse_all_policies() {
        assert_eq!(PolicyKind::parse("random").unwrap(), PolicyKind::Random);
        assert_eq!(PolicyKind::parse("greedy").unwrap(), PolicyKind::Greedy);
        assert_eq!(PolicyKind::parse("refined").unwrap(), PolicyKind::Refined);
        assert_eq!(PolicyKind::parse("rollout").unwrap(), PolicyKind::Rollout);
        assert_eq!(PolicyKind::parse("lookahead").unwrap(), PolicyKind::Rollout);
        assert_eq!(
            PolicyKind::parse("rollout").unwrap().build().name(),
            "rollout"
        );
        assert_eq!(
            PolicyKind::parse("refined").unwrap().build().name(),
            "refined"
        );
    }

    #[test]
    fn refined_prefers_ticket_in_countdown() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 70;
        g.tickets = 2;
        assert_eq!(RefinedPolicy.decide(&g).unwrap(), Action::IslandTrain);
    }

    #[test]
    fn refined_matches_greedy_without_ticket() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 20;
        g.tickets = 0;
        assert_eq!(
            RefinedPolicy.decide(&g).unwrap(),
            GreedyPolicy.decide(&g).unwrap()
        );
    }
}
