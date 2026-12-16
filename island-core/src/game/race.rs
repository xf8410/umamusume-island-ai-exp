//! 赛程、比赛名次（捕获口径：第 1 名）与粉丝/奖励结算。
//!
//! 数值来源：
//! - 赛程与粉丝表：`data::race`（Android master 预提取）；
//! - 奖励与粉丝公式：UmaAiSharp `PioneerScenario.HomeActions.cs`（目标赛全属性+技能Pt、
//!   可选赛按等级单属性+技能Pt、3,677 次捕获的粉丝倍率池、可选赛 500 粉丝加成窗口）。

use crate::data::{self, race as race_table};
use crate::game::IslandGame;
use crate::types::FacilityKind;
use crate::{IslandError, IslandResult};

/// 粉丝倍率池总样本数（UmaAiSharp 捕获 3,677 次胜利）。
pub const FAN_MULTIPLIER_WEIGHT: u64 = 3_677;
/// 可选赛 500 粉丝奖励的档位窗口（`(触发次数, 总窗口)`，按 grade）。
const OPTIONAL_FAN_BONUS_WINDOWS: [(u64, u64); 4] = [
    (264, 895), // grade 100
    (15, 56),   // grade 200
    (24, 69),   // grade 300
    (20, 50),   // grade 400 及其他
];
/// 比赛结算随机流盐值（与回合键一起派生，保证跨回合场景嵌套一致）。
const RACE_FAN_RNG_SALT: u64 = 0x5241_4345_4641_4E00;
const RACE_STAT_RNG_SALT: u64 = 0x5241_4345_5354_4154;

fn race_reward_percent(cards: &[crate::types::SupportCard; 6]) -> i32 {
    100 + cards
        .iter()
        .map(|c| data::card_template_for(c).race_bonus)
        .sum::<i32>()
}

fn fan_reward_percent(cards: &[crate::types::SupportCard; 6]) -> i32 {
    100 + cards
        .iter()
        .map(|c| data::card_template_for(c).fan_bonus)
        .sum::<i32>()
}

/// 当前回合是否存在固定目标赛。
pub fn has_target_race(turn: usize) -> bool {
    race_table::target_race(turn).is_some()
}

/// 当前回合是否存在可报名的可选赛（满足粉丝门槛）。
pub fn has_optional_race(game: &IslandGame) -> bool {
    race_table::optional_races(game.turn)
        .iter()
        .any(|race| game.fans >= race.required_fans)
}

fn draw_fan_multiplier(rng: &mut crate::rng::Rng) -> i32 {
    match rng.below(FAN_MULTIPLIER_WEIGHT) {
        0..=28 => 100,
        29..=186 => 102,
        187..=597 => 104,
        598..=1029 => 106,
        1030..=1326 => 108,
        1327..=2375 => 109,
        _ => 111,
    }
}

fn add_fans(game: &mut IslandGame, first_place_fans: u32, target: bool, grade: u16) {
    let mut rng = crate::rng::turn_rng(
        game.config.seed,
        game.turn,
        RACE_FAN_RNG_SALT ^ u64::from(target),
    );
    let percent = draw_fan_multiplier(&mut rng);
    let fan_pct = fan_reward_percent(&game.cards);
    let base = i64::from(first_place_fans) * i64::from(fan_pct) * i64::from(percent);
    game.fans = game
        .fans
        .saturating_add(((base + 5_000) / 10_000).max(0) as u32);
    if !target {
        let (bonus_windows, windows) = match grade {
            100 => OPTIONAL_FAN_BONUS_WINDOWS[0],
            200 => OPTIONAL_FAN_BONUS_WINDOWS[1],
            300 => OPTIONAL_FAN_BONUS_WINDOWS[2],
            _ => OPTIONAL_FAN_BONUS_WINDOWS[3],
        };
        if windows > 0 && rng.below(windows) < bonus_windows {
            game.fans = game.fans.saturating_add(500);
        }
    }
}

fn add_stat_raw(game: &mut IslandGame, stat: usize, raw: i32) {
    if raw <= 0 || stat >= 5 {
        return;
    }
    let cur = game.stats.values[stat];
    let gained = data::apply_stat_gain(cur, raw, game.stat_limits[stat]);
    game.stats.values[stat] = cur + gained;
}

/// 目标赛结算（固定目标赛程回合，第 1 名捕获口径）。
pub fn settle_target_race(game: &mut IslandGame) -> IslandResult<()> {
    let race = race_table::target_race(game.turn).ok_or(IslandError::NoLegalAction(game.turn))?;
    let pct = race_reward_percent(&game.cards);
    let stat_gain = 3 * pct / 100;
    for stat in 0..5 {
        add_stat_raw(game, stat, stat_gain);
    }
    game.stats.skill_pt = game.stats.skill_pt.saturating_add(45 * pct / 100);
    // 目标赛不扣体力（UmaAiSharp ApplyHomeAction 目标赛分支）；理事长羁绊 +4。
    game.chairman_bond = (game.chairman_bond + 4).min(100);
    let house = data::sea_house_effect(game.facilities[FacilityKind::SeaHouse.index()].level)?;
    let dev = data::devpt_race(true, house.non_target_race_percent, game.buff.devpt_bps);
    game.add_dev_pt(dev);
    add_fans(game, race.first_place_fans, true, race.grade);
    Ok(())
}

/// 可选赛结算：自动选择当前可报名、第一着粉丝最多的赛事。
pub fn settle_optional_race(game: &mut IslandGame) -> IslandResult<()> {
    let race = race_table::optional_races(game.turn)
        .iter()
        .filter(|race| game.fans >= race.required_fans)
        .max_by_key(|race| race.first_place_fans)
        .copied()
        .ok_or(IslandError::NoLegalAction(game.turn))?;
    let pct = race_reward_percent(&game.cards);
    let (attribute_base, skill_base) = match race.grade {
        100 => (10, 45),
        200 | 300 => (8, 35),
        _ => (5, 30),
    };
    let stat =
        crate::rng::turn_rng(game.config.seed, game.turn, RACE_STAT_RNG_SALT).below(5) as usize;
    add_stat_raw(game, stat, attribute_base * pct / 100);
    game.stats.skill_pt = game.stats.skill_pt.saturating_add(skill_base * pct / 100);
    game.vital = (game.vital - 15).max(0);
    let house = data::sea_house_effect(game.facilities[FacilityKind::SeaHouse.index()].level)?;
    let dev = data::devpt_race(false, house.non_target_race_percent, game.buff.devpt_bps);
    game.add_dev_pt(dev);
    add_fans(game, race.first_place_fans, false, race.grade);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::IslandConfig;
    use crate::types::Action;

    fn new_game() -> IslandGame {
        IslandGame::new(IslandConfig {
            search_n: 0,
            ..Default::default()
        })
        .unwrap()
    }

    #[test]
    fn target_race_rewards_and_fans() {
        let mut g = new_game();
        g.turn = 11; // 第 12 回合新马战
        let before_fans = g.fans;
        let before_sp = g.stats.skill_pt;
        settle_target_race(&mut g).unwrap();
        assert!(g.fans > before_fans);
        assert!(g.stats.skill_pt > before_sp);
        assert_eq!(g.chairman_bond, 4);
        assert!(g.stats.values.iter().all(|&v| v >= 4));
    }

    #[test]
    fn optional_race_requires_fans_and_table() {
        let mut g = new_game();
        g.turn = 12; // 可选赛回合
        assert!(!has_optional_race(&g));
        g.fans = 50_000;
        assert!(has_optional_race(&g));
        let sp0 = g.stats.skill_pt;
        settle_optional_race(&mut g).unwrap();
        assert!(g.stats.skill_pt > sp0);
        assert!(g.vital < 100);
    }

    #[test]
    fn target_race_schedule_only_on_route_turns() {
        let mut g = new_game();
        assert!(has_target_race(11));
        assert!(!has_target_race(12));
        g.turn = 11;
        let legal = crate::game::action::legal_actions(&g).unwrap();
        assert_eq!(legal, vec![Action::TargetRace]);
    }
}
