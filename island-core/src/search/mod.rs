//! 决策接口：Phase 0 提供随机/贪心 baseline，Phase 2+ 接入 Race/CRN/D-ARC。

use crate::game::action::legal_actions;
use crate::game::IslandGame;
use crate::types::Action;
use crate::IslandResult;

/// 决策器契约。后续 Race/D-ARC 搜索实现同一 trait。
///
/// 要求 `Sync`：批量跑局与 Race 候选评估可按线程并行且保持结果顺序不变。
pub trait DecisionPolicy: Sync {
    /// 给定局面，返回本回合动作。
    fn decide(&self, game: &IslandGame) -> IslandResult<Action>;
    /// 策略名。
    fn name(&self) -> &'static str;
    /// 对已选动作给出人类可读理由（用于复盘轨迹；默认实现给通用描述）。
    fn explain(&self, game: &IslandGame, action: Action) -> String {
        format!(
            "{}（回合{}·{:?}·体力{}·券{}）",
            action.label(),
            game.turn + 1,
            game.phase,
            game.vital,
            game.tickets
        )
    }
}

/// 随机 baseline：在合法动作中均匀随机选取。
pub struct RandomPolicy;

impl DecisionPolicy for RandomPolicy {
    fn decide(&self, game: &IslandGame) -> IslandResult<Action> {
        let acts = legal_actions(game)?;
        if acts.is_empty() {
            return Err(crate::IslandError::NoLegalAction(game.turn));
        }
        let mut rng = game.rng.derive(game.turn as u64 ^ 0xA5A5_A5A5);
        let idx = rng.below(acts.len() as u64) as usize;
        Ok(acts[idx])
    }

    fn name(&self) -> &'static str {
        "random"
    }
}

/// `ScorePolicy` 的可调权重。
///
/// 默认值逐项复现调参前的行为；`ScoreWeights::parse` 支持
/// `key=value,key=value` 形式的覆盖（用于 CLI 与 CEM 搜索复现）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScoreWeights {
    /// 每点技能 Pt 的折算价值（默认 2.0）。
    pub skill_pt_value: f64,
    /// 训练/合宿中每张未满羁绊支援卡的价值（默认 25.0）。
    pub bond_value: f64,
    /// 失败率惩罚系数：`base * (1 - failure_penalty * p)`（默认 0.5）。
    pub failure_penalty: f64,
    /// 每点发展 Pt 的折算价值（默认 0.4）。
    pub devpt_value: f64,
    /// 岛训中每张未满羁绊卡的价值（默认 15.0）。
    pub island_bond_value: f64,
    /// 休息恢复每点体力的价值（默认 15.0）。
    pub rest_vital_value: f64,
    /// 休息计价的体力目标线（默认 50.0）。
    pub rest_target_vital: f64,
    /// 塔克外出固定估值（默认 220.0）。
    pub tucker_value: f64,
    /// 可选比赛固定估值（默认 140.0）。
    pub optional_race_value: f64,
    /// 岛训附加固定估值（默认 0.0）。
    pub island_bonus: f64,
    /// 券面临被覆盖/URA 清零时，本回合用掉一张券的时机价值（默认 300）。
    pub ticket_waste_value: f64,
    /// 跨前半阈值发券/覆券的价值；持券跨线时为负（默认 60）。
    pub threshold_ticket_value: f64,
    /// 跨满额阈值（评价会大好评悬崖）的价值（默认 100）。
    pub eval_cliff_value: f64,
    /// 面板 Hint 标记命中时的期望 Hint 价值（默认 56）。
    pub hint_level_value: f64,
    /// 塔克次日临时得意率 +100% 的连携价值（默认 20）。
    pub tucker_combo_value: f64,
}

impl Default for ScoreWeights {
    fn default() -> Self {
        Self {
            skill_pt_value: 2.0,
            bond_value: 25.0,
            failure_penalty: 0.5,
            devpt_value: 0.4,
            island_bond_value: 15.0,
            rest_vital_value: 15.0,
            rest_target_vital: 50.0,
            tucker_value: 220.0,
            optional_race_value: 140.0,
            island_bonus: 0.0,
            ticket_waste_value: 300.0,
            threshold_ticket_value: 60.0,
            eval_cliff_value: 100.0,
            hint_level_value: 56.0,
            tucker_combo_value: 20.0,
        }
    }
}

impl ScoreWeights {
    /// GA 调参定稿的推荐权重：在 4 个独立种子上相对 CEM 的 W2 再 +75~92 分
    /// （score，配对 z≈4），rollout 持平或略升；相对默认权重约 +2.7k（score）。
    ///
    /// 后 5 项为无人岛剧本机制特征（券时机 / 阈值悬崖 / Hint / 塔克次日连携）的
    /// 初始权重，沿用默认档；它们把原先静态常数的 ScorePolicy 扩展为规则感知估值。
    pub const RECOMMENDED: ScoreWeights = ScoreWeights {
        skill_pt_value: 2.2662,
        bond_value: 62.6677,
        failure_penalty: 1.0108,
        devpt_value: 0.9822,
        island_bond_value: 61.9420,
        rest_vital_value: 31.2692,
        rest_target_vital: 62.1075,
        tucker_value: 305.8348,
        optional_race_value: 74.1536,
        island_bonus: -166.1870,
        ticket_waste_value: 300.0,
        threshold_ticket_value: 60.0,
        eval_cliff_value: 100.0,
        hint_level_value: 56.0,
        tucker_combo_value: 20.0,
    };

    /// 解析 `key=value,...` 形式的权重覆盖；未列出的项保持默认值。
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut w = Self::default();
        for part in s.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (key, val) = part
                .split_once('=')
                .ok_or_else(|| format!("权重项需要 key=value: {part}"))?;
            let v: f64 = val
                .trim()
                .parse()
                .map_err(|_| format!("无法解析权重值: {part}"))?;
            if !v.is_finite() {
                return Err(format!("权重值必须有限: {part}"));
            }
            match key.trim() {
                "skill_pt_value" => w.skill_pt_value = v,
                "bond_value" => w.bond_value = v,
                "failure_penalty" => w.failure_penalty = v,
                "devpt_value" => w.devpt_value = v,
                "island_bond_value" => w.island_bond_value = v,
                "rest_vital_value" => w.rest_vital_value = v,
                "rest_target_vital" => w.rest_target_vital = v,
                "tucker_value" => w.tucker_value = v,
                "optional_race_value" => w.optional_race_value = v,
                "island_bonus" => w.island_bonus = v,
                "ticket_waste_value" => w.ticket_waste_value = v,
                "threshold_ticket_value" => w.threshold_ticket_value = v,
                "eval_cliff_value" => w.eval_cliff_value = v,
                "hint_level_value" => w.hint_level_value = v,
                "tucker_combo_value" => w.tucker_combo_value = v,
                _ => return Err(format!("未知权重项: {key}")),
            }
        }
        Ok(w)
    }

    /// 以 `key=value,...` 形式输出当前权重（便于 CLI 复现）。
    pub fn to_kv(self) -> String {
        format!(
            "skill_pt_value={:.4},bond_value={:.4},failure_penalty={:.4},devpt_value={:.4},island_bond_value={:.4},rest_vital_value={:.4},rest_target_vital={:.4},tucker_value={:.4},optional_race_value={:.4},island_bonus={:.4},ticket_waste_value={:.4},threshold_ticket_value={:.4},eval_cliff_value={:.4},hint_level_value={:.4},tucker_combo_value={:.4}",
            self.skill_pt_value,
            self.bond_value,
            self.failure_penalty,
            self.devpt_value,
            self.island_bond_value,
            self.rest_vital_value,
            self.rest_target_vital,
            self.tucker_value,
            self.optional_race_value,
            self.island_bonus,
            self.ticket_waste_value,
            self.threshold_ticket_value,
            self.eval_cliff_value,
            self.hint_level_value,
            self.tucker_combo_value,
        )
    }
}

/// 终局分导向的贪心策略：按本回合面板估算每个动作的即时属性/技能点/
/// 发展 Pt 折算评分（扣失败期望），不依赖「最弱属性」排序。
///
/// 适用于任意编成与阶段：普通训练、岛训、合宿均使用真实发牌面板与
/// 卡面词条；塔克外出、可选赛与休息按收益近似估值。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScorePolicy {
    /// 可调估值权重；默认值即原固定常数。
    pub weights: ScoreWeights,
}

impl ScorePolicy {
    /// 以给定权重构造。
    pub fn new(weights: ScoreWeights) -> Self {
        Self { weights }
    }

    /// 一次属性/技能点增益折算为终局属性分 + PT 折算分的近似增量。
    fn gain_value(&self, game: &IslandGame, gain: &crate::types::Stats) -> f64 {
        let mut value = 0.0f64;
        for i in 0..5 {
            let cap = game.stat_limits[i];
            let cur = game.stats.values[i].min(cap);
            let actual = crate::data::apply_stat_gain(cur, gain.values[i], cap);
            let before = crate::game::scoring::status_point(cur);
            let after = crate::game::scoring::status_point((cur + actual).min(cap));
            value += f64::from(after - before);
        }
        value + f64::from(gain.skill_pt) * self.weights.skill_pt_value
    }

    fn bond_bonus(&self, game: &IslandGame, mask: u8) -> f64 {
        game.cards
            .iter()
            .enumerate()
            .filter(|(ci, c)| (mask >> ci) & 1 != 0 && c.friendship < 80)
            .count() as f64
            * self.weights.bond_value
    }

    /// 发展 Pt 跨越本期阈值（发券线 / 评价会大好评线）的悬崖增量估值。
    fn devpt_cliff_bonus(&self, game: &IslandGame, extra_pt: i32) -> IslandResult<f64> {
        if extra_pt <= 0 || game.turn > 59 {
            return Ok(0.0);
        }
        let phase = game.current_plan.min(crate::NUM_PLANS - 1);
        let tier = game.tucker_tier();
        let (first, full) = crate::data::thresholds(phase, tier)?;
        let dev = game.dev_pt[phase].max(0);
        let after = dev.saturating_add(extra_pt);
        let (first, full) = (first as i32, full as i32);
        let mut bonus = 0.0;
        if dev < first && after >= first {
            // 未持券时跨前半线净赚 1 张券；持券时新券覆盖旧券，损失 1 张券的价值。
            bonus += if game.tickets == 0 {
                self.weights.threshold_ticket_value
            } else {
                -self.weights.threshold_ticket_value
            };
        }
        if dev < full && after >= full {
            bonus += self.weights.eval_cliff_value;
        }
        Ok(bonus)
    }

    /// 面板 Hint 标记命中时的期望 Hint 收益（普通/合宿只随机结算 1 张）。
    fn hint_bonus(&self, game: &IslandGame, mask: u8, success_prob: f64) -> f64 {
        if (game.panel.hint_mask & mask) != 0 {
            self.weights.hint_level_value * success_prob
        } else {
            0.0
        }
    }

    /// 塔克次日连携价值：本动作制造的下一回合临时得意率增量。
    fn tucker_combo_bonus(&self, game: &IslandGame, bonus: i32) -> f64 {
        if !game.config.has_tucker() || bonus <= 0 {
            return 0.0;
        }
        self.weights.tucker_combo_value * f64::from(bonus) / 100.0
    }

    fn train_value(
        &self,
        game: &IslandGame,
        stat: usize,
        panel: &crate::game::panel::TrainingPanel,
    ) -> IslandResult<f64> {
        let mask = panel.cards[stat];
        let level = game.train_levels[stat];
        let guests = panel.guest_count(stat);
        let mods = crate::game::train::card_training_mods_for_mask(&game.cards, stat, mask);
        let (gain, _) = crate::game::train::normal_train_gain_for_mask_with_mods(
            level,
            stat,
            game.buff.train_upper_bps,
            game.motivation,
            &game.trainee_growth,
            &mods,
            guests,
        )?;
        let k = crate::data::failure_rate_k(stat, level).unwrap_or(0);
        let pct =
            crate::data::failure_rate_percent_with_reductions(k, game.vital, mods.reductions());
        let p = f64::from(pct.clamp(0, 100)) / 100.0;
        let base = self.gain_value(game, &gain);
        let pt = crate::data::devpt_training(
            mods.supporters + guests,
            game.buff.devpt_bps,
            mods.friendship_eligible,
        );
        let combo = if mods.tucker_present {
            self.tucker_combo_bonus(
                game,
                crate::data::tucker_affinity_bonus(crate::types::TuckerAffinitySource::SameSlot),
            )
        } else {
            0.0
        };
        Ok(base * (1.0 - self.weights.failure_penalty * p)
            + self.bond_bonus(game, mask) * (1.0 - p)
            + f64::from(pt) * self.weights.devpt_value
            + self.devpt_cliff_bonus(game, pt)?
            + self.hint_bonus(game, mask, 1.0 - p)
            + combo)
    }

    fn camp_value(
        &self,
        game: &IslandGame,
        stat: usize,
        panel: &crate::game::panel::TrainingPanel,
    ) -> IslandResult<f64> {
        let kind = crate::types::FacilityKind::from_index(stat)?;
        let mask = panel.cards[stat];
        let guests = panel.guest_count(stat);
        let mods = crate::game::train::card_training_mods_for_mask(&game.cards, stat, mask);
        let (gain, _) = crate::game::camp::camp_train_gain_for_mask_with_mods(
            &game.facilities,
            kind,
            game.motivation,
            &game.trainee_growth,
            &mods,
            guests,
        )?;
        let k = crate::data::failure_rate_k(stat, 5).unwrap_or(0);
        let pct =
            crate::data::failure_rate_percent_with_reductions(k, game.vital, mods.reductions());
        let p = f64::from(pct.clamp(0, 100)) / 100.0;
        let base = self.gain_value(game, &gain);
        let pt = crate::data::devpt_training(
            mods.supporters + guests,
            game.buff.devpt_bps,
            mods.friendship_eligible,
        );
        let combo = if mods.tucker_present {
            self.tucker_combo_bonus(
                game,
                crate::data::tucker_affinity_bonus(crate::types::TuckerAffinitySource::SameSlot),
            )
        } else {
            0.0
        };
        Ok(base * (1.0 - self.weights.failure_penalty * p)
            + self.bond_bonus(game, mask) * (1.0 - p)
            + f64::from(pt) * self.weights.devpt_value
            + self.devpt_cliff_bonus(game, pt)?
            + self.hint_bonus(game, mask, 1.0 - p)
            + combo)
    }

    fn island_value(
        &self,
        game: &IslandGame,
        panel: &crate::game::panel::TrainingPanel,
    ) -> IslandResult<f64> {
        let house_level = game.facilities[crate::types::FacilityKind::SeaHouse.index()].level;
        let house_bps = crate::data::sea_house_effect(house_level)
            .map(|e| e.island_all_bps)
            .unwrap_or(0);
        // 公开信息口径的期望收益：穷举海之家超额抽卡的所有等概率结果，
        // 不读取 `game.config.seed` / RNG 预知隐藏抽卡结果（修复偷看答案）。
        let outcomes = crate::game::stationing::island_train_outcomes_from_panel(
            &game.cards,
            &game.facilities,
            panel,
            house_bps,
            &game.trainee_growth,
            game.motivation,
            game.pj_members,
        )?;
        let bond: f64 = game.cards.iter().filter(|c| c.friendship < 80).count() as f64
            * self.weights.island_bond_value;
        let mut expected = 0.0;
        for outcome in &outcomes {
            let plan = &outcome.plan;
            let people = plan
                .ctx
                .outdoor_cards_per_station
                .iter()
                .copied()
                .sum::<u8>() as i32
                + i32::from(plan.ctx.house_cards)
                + i32::from(plan.ctx.outdoor_pj)
                + i32::from(plan.ctx.house_pj);
            let pt = crate::data::devpt_island_train(
                people,
                game.buff.devpt_bps,
                plan.ctx.outdoor_friendship,
            );
            let participating_mask: u8 = plan
                .assignment
                .iter()
                .enumerate()
                .filter(|(_, &st)| st != crate::game::stationing::EXCLUDED)
                .fold(0u8, |acc, (ci, _)| acc | (1u8 << ci));
            let mut v = self.gain_value(game, &outcome.gain)
                + bond
                + f64::from(pt) * self.weights.devpt_value
                + self.devpt_cliff_bonus(game, pt)?
                + self.hint_bonus(game, participating_mask, 1.0)
                + self.weights.island_bonus;
            if crate::game::stationing::tucker_present_in_stationing(&game.cards, plan) {
                v += self.tucker_combo_bonus(
                    game,
                    crate::data::tucker_affinity_bonus(
                        crate::types::TuckerAffinitySource::IslandTrainPresent,
                    ),
                );
            }
            expected += outcome.probability * v;
        }
        // 券时机：清零倒计时（65–72 回合）或临近阈值覆券风险时，本回合用券的价值。
        if crate::game::ticket::in_clear_countdown(game)
            || crate::game::ticket::at_risk_of_waste(game, 80)?
        {
            expected += self.weights.ticket_waste_value;
        }
        Ok(expected)
    }

    fn rest_value(&self, game: &IslandGame) -> f64 {
        let recovery = if game.phase.is_camp() { 40 } else { 20 };
        // 体力接近目标线（默认 50，Lv5 训练系数 k/10）后失败率才显著下降；
        // 只对补到目标线的缺口计价。
        let max_gain = (game.max_vital - game.vital).max(0) as f64;
        let deficit = (self.weights.rest_target_vital - game.vital as f64).clamp(0.0, max_gain);
        deficit.min(f64::from(recovery)) * self.weights.rest_vital_value
    }
}

impl DecisionPolicy for ScorePolicy {
    fn decide(&self, game: &IslandGame) -> IslandResult<Action> {
        let acts = legal_actions(game)?;
        if acts.is_empty() {
            return Err(crate::IslandError::NoLegalAction(game.turn));
        }
        if acts.len() == 1 {
            return Ok(acts[0]);
        }
        // 主循环/rollout 已在决策前 `ensure_panel`；直接命中缓存面板，避免重复发牌。
        let panel = if game.panel_turn == game.turn {
            game.panel
        } else {
            crate::game::panel::draw_panel(game)
        };
        let mut best = acts[0];
        let mut best_v = f64::NEG_INFINITY;
        for a in acts {
            let v = match a {
                Action::Train(stat) => self.train_value(game, stat, &panel)?,
                Action::CampTrain(stat) => self.camp_value(game, stat, &panel)?,
                Action::IslandTrain => self.island_value(game, &panel)?,
                Action::Rest => self.rest_value(game),
                Action::TuckerOuting(n) => {
                    self.weights.tucker_value
                        + self.tucker_combo_bonus(
                            game,
                            crate::data::tucker_affinity_bonus(
                                crate::types::TuckerAffinitySource::Outing(n),
                            ),
                        )
                }
                Action::OptionalRace => self.weights.optional_race_value,
                Action::TargetRace => 0.0,
                Action::EventUp | Action::EventDown => 0.0,
            };
            if v > best_v {
                best_v = v;
                best = a;
            }
        }
        Ok(best)
    }

    fn name(&self) -> &'static str {
        "score"
    }
}

/// 贪心 baseline：优先岛训 > 训练相对最弱属性 > 目标赛 > 休息 > 其它。
pub struct GreedyPolicy;

impl DecisionPolicy for GreedyPolicy {
    fn decide(&self, game: &IslandGame) -> IslandResult<Action> {
        let acts = legal_actions(game)?;
        if acts.is_empty() {
            return Err(crate::IslandError::NoLegalAction(game.turn));
        }
        // 训练属性按「当前值 / 上限」归一化的升序排名（越靠前越弱，越优先练）。
        // 5 元素稳定插入排序（栈数组，零分配）；与 `sort_by` 的稳定顺序一致。
        let caps = game.stat_limits;
        let ratio = |stat: usize| game.stats.values[stat] as f64 / caps[stat] as f64;
        let mut weakest_first = [0usize, 1, 2, 3, 4];
        for i in 1..5 {
            let key = weakest_first[i];
            let key_ratio = ratio(key);
            let mut j = i;
            while j > 0 && key_ratio < ratio(weakest_first[j - 1]) {
                weakest_first[j] = weakest_first[j - 1];
                j -= 1;
            }
            weakest_first[j] = key;
        }
        let rank =
            |stat: usize| -> usize { weakest_first.iter().position(|&s| s == stat).unwrap_or(5) };
        let priority = |a: Action| -> (u8, usize) {
            match a {
                Action::IslandTrain => (0, 0),
                Action::Train(stat) => (1, rank(stat)),
                Action::CampTrain(stat) => (1, rank(stat)),
                Action::TargetRace => (2, 0),
                Action::Rest => (3, 0),
                Action::OptionalRace => (4, 0),
                Action::TuckerOuting(_) => (5, 0),
                Action::EventUp | Action::EventDown => (6, 0),
            }
        };
        let best = acts
            .iter()
            .copied()
            .min_by_key(|&a| priority(a))
            .ok_or(crate::IslandError::NoLegalAction(game.turn))?;
        Ok(best)
    }

    fn name(&self) -> &'static str {
        "greedy"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::IslandConfig;

    #[test]
    fn random_policy_returns_legal() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 10;
        g.tickets = 1;
        let a = RandomPolicy.decide(&g).unwrap();
        assert!(legal_actions(&g).unwrap().contains(&a));
    }

    #[test]
    fn greedy_prefers_island_train() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 10;
        g.tickets = 1;
        assert_eq!(GreedyPolicy.decide(&g).unwrap(), Action::IslandTrain);
    }

    #[test]
    fn score_weights_parse_and_roundtrip() {
        let default = ScoreWeights::default();
        assert_eq!(ScoreWeights::parse("").unwrap(), default);
        let w = ScoreWeights::parse("skill_pt_value=2.5,bond_value=10,island_bonus=-20").unwrap();
        assert_eq!(w.skill_pt_value, 2.5);
        assert_eq!(w.bond_value, 10.0);
        assert_eq!(w.island_bonus, -20.0);
        assert_eq!(w.devpt_value, default.devpt_value);
        assert_eq!(ScoreWeights::parse(&w.to_kv()).unwrap(), w);
        assert!(ScoreWeights::parse("unknown=1").is_err());
        assert!(ScoreWeights::parse("skill_pt_value=NaN").is_err());
        assert!(ScoreWeights::parse("skill_pt_value").is_err());
    }

    #[test]
    fn score_island_value_does_not_peek_at_seed() {
        // 同一公开局面（面板、设施、属性、状态完全一致），只改内部种子：
        // 估值与决策必须一致，不能通过 seed 预知海之家超额抽卡的隐藏结果。
        let panel = crate::game::panel::TrainingPanel {
            cards: [0; 5],
            pj: [0; 5],
            appeared: 0b0011_1111,
            hint_mask: 0b0001_1111,
        };
        let mk = |seed: u64| {
            let mut g = IslandGame::new(IslandConfig {
                seed,
                ..Default::default()
            })
            .unwrap();
            g.turn = 10;
            g.stage = crate::types::Stage::Train;
            g.phase = crate::game::phase_for_turn(10);
            g.tickets = 1;
            g.facilities[crate::types::FacilityKind::SeaHouse.index()] = crate::types::Facility {
                level: 1,
                route: None,
            };
            g.panel = panel;
            g.panel_turn = g.turn;
            g
        };
        let g1 = mk(1);
        let g2 = mk(2);
        let p = ScorePolicy::default();
        let v1 = p.island_value(&g1, &panel).unwrap();
        let v2 = p.island_value(&g2, &panel).unwrap();
        assert_eq!(v1, v2, "同公开局面的岛训估值不得依赖 config.seed");
        assert_eq!(p.decide(&g1).unwrap(), p.decide(&g2).unwrap());
    }
}
