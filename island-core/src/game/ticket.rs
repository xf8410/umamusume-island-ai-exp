//! 用券时机判据：避免阈值覆盖浪费、URA 清零前用尽、夏合宿延迟窗口。
//!
//! 岛训券机制（见 `docs/mechanism.md` §3.2）：
//! - 第 64 回合前「不叠加」：持券时再跨阈值会覆盖旧券（浪费 1 张）。
//! - 第 65 回合固定赠送 2 张，持券上限升为 3。
//! - 第 73 回合进入 URA 时剩余券全部清零。
//!
//! 因此合理用券时机是：跨阈值前用掉、65–72 回合窗口内用尽。

use crate::data;
use crate::game::IslandGame;
use crate::{IslandResult, NUM_PLANS};

/// 距离本期下一道阈值还差多少 Pt（已跨满额则返回 `None`）。
pub fn pt_to_next_threshold(game: &IslandGame) -> IslandResult<Option<i32>> {
    let phase = game.current_plan.min(NUM_PLANS - 1);
    let (first, full) = data::thresholds(phase, game.tucker_tier())?;
    let dev = game.dev_pt[phase].max(0);
    let next = match game.threshold_crossed {
        0 => Some(i64::from(first)),
        1 => Some(i64::from(full)),
        _ => None,
    };
    Ok(next.map(|n| (n - i64::from(dev)).max(0) as i32))
}

/// 是否处于「清零倒计时」：第 65–72 回合（0 基索引 64..=71），持有券应尽快用掉。
///
/// 第 73 回合（索引 72）进入 URA 时券清零，因此最后可用回合是索引 71。
pub fn in_clear_countdown(game: &IslandGame) -> bool {
    (64..=71).contains(&game.turn) && game.tickets > 0
}

/// 是否应立刻用券（供决策层在 `IslandTrain` 动作上做门控）。
///
/// 判据（满足任一即用）：
/// 1. 清零倒计时（65–72 回合且有券）：URA 清零前必须用尽。
/// 2. 临近阈值：本期距下一道阈值 ≤ `near_pt`（默认用一次岛训能贡献的发展 Pt 量级），
///    先用券推进跨线，避免持券被新券覆盖浪费。
/// 3. 常规策略：无特殊窗口时也允许用券（岛训本身高收益），此处返回 `true`。
///
/// `near_pt` 为阈值邻近判据的 Pt 容差。
pub fn should_use_ticket(game: &IslandGame, near_pt: i32) -> IslandResult<bool> {
    if game.tickets == 0 {
        return Ok(false);
    }
    if in_clear_countdown(game) {
        return Ok(true);
    }
    if let Some(remaining) = pt_to_next_threshold(game)? {
        if remaining <= near_pt {
            return Ok(true);
        }
    }
    // 无特殊约束：岛训高收益，正常用券。
    Ok(true)
}

/// 持券是否面临「被覆盖浪费」风险：跨阈值在即但尚未用券。
/// 用于复盘与策略解释：返回 `true` 表示若本回合不用券，下回合跨线时旧券会浪费。
pub fn at_risk_of_waste(game: &IslandGame, near_pt: i32) -> IslandResult<bool> {
    if game.tickets == 0 || game.turn >= 64 {
        return Ok(false);
    }
    Ok(pt_to_next_threshold(game)?.is_some_and(|r| r <= near_pt))
}

/// 本期是否已跨满额阈值（再发券无意义）。
pub fn at_full_threshold(game: &IslandGame) -> IslandResult<bool> {
    Ok(pt_to_next_threshold(game)?.is_none())
}

/// 设施平均等级（0.0–5.0），作为岛训收益成熟度的代理。
pub fn facility_maturity(game: &IslandGame) -> f64 {
    let sum: u32 = game.facilities.iter().map(|f| u32::from(f.level)).sum();
    sum as f64 / game.facilities.len() as f64
}

/// 是否应攒券等待设施成熟（岛训收益随设施等级提升）。
///
/// 仅在非清零倒计时、无阈值覆盖风险、且设施平均等级低于 `min_maturity` 时攒券。
/// 攒券可能被新券覆盖浪费 1 张，但若后期高等级岛训的单张收益增量 > 1 张券的价值，则净收益为正。
pub fn should_hold_for_maturity(game: &IslandGame, min_maturity: f64) -> IslandResult<bool> {
    if game.tickets == 0 || in_clear_countdown(game) {
        return Ok(false);
    }
    if at_risk_of_waste(game, 80)? {
        return Ok(false);
    }
    Ok(facility_maturity(game) < min_maturity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::IslandConfig;

    #[test]
    fn no_ticket_never_uses() {
        let g = IslandGame::new(IslandConfig::default()).unwrap();
        assert!(!should_use_ticket(&g, 80).unwrap());
    }

    #[test]
    fn clear_countdown_forces_use() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 70;
        g.tickets = 2;
        assert!(in_clear_countdown(&g));
        assert!(should_use_ticket(&g, 80).unwrap());
    }

    #[test]
    fn near_threshold_forces_use() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 20;
        g.tickets = 1;
        // 档2 第1期前半线 200；当前 150 → 差 50 ≤ 80。
        g.dev_pt[0] = 150;
        assert!(at_risk_of_waste(&g, 80).unwrap());
        assert!(should_use_ticket(&g, 80).unwrap());
    }

    #[test]
    fn full_threshold_has_no_waste_risk() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 30;
        g.tickets = 1;
        g.threshold_crossed = 2;
        assert!(at_full_threshold(&g).unwrap());
        assert!(!at_risk_of_waste(&g, 80).unwrap());
    }

    #[test]
    fn pt_to_next_threshold_tracks_crossing() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        // 档2 第1期：前半 200 / 满额 400。
        assert_eq!(pt_to_next_threshold(&g).unwrap(), Some(200));
        g.threshold_crossed = 1;
        assert_eq!(pt_to_next_threshold(&g).unwrap(), Some(400));
        g.threshold_crossed = 2;
        assert_eq!(pt_to_next_threshold(&g).unwrap(), None);
    }
}
