//! 离线模拟器：驱动 `IslandGame` 走完 78 回合，应用动作结算并汇总终局结果。

use island_core::config::IslandConfig;
use island_core::data;
use island_core::game::action::legal_actions;
use island_core::game::camp;
use island_core::game::evaluation;
use island_core::game::hint;
use island_core::game::plan;
use island_core::game::race;
use island_core::game::scoring;
use island_core::game::tucker;
use island_core::game::{evaluation_turn, IslandGame};
use island_core::rng::seed_at;
use island_core::search::DecisionPolicy;
use island_core::types::{Action, FacilityKind, GamePhase, RunResult, Stage, TuckerAffinitySource};
use island_core::{IslandError, IslandResult, MAX_TURN};

/// 跑一局的统计。
#[derive(Clone, Debug, Default)]
pub struct SimStats {
    /// 执行的动作数。
    pub actions: u32,
    /// 普通训练次数。
    pub trains: u32,
    /// 岛训次数。
    pub island_trains: u32,
    /// 合宿训练次数。
    pub camp_trains: u32,
}

/// 训练 / 合宿失败判定的回合随机流盐值。
///
/// 失败判定按 `(seed, turn, salt)` 无状态派生：同一场景种子在任意回合开始时
/// 重放都得到相同的失败结果，保证跨回合 CRN 场景路径嵌套一致。
const TRAIN_FAIL_RNG_SALT: u64 = 0x5452_4149_4E46_4149;
const CAMP_FAIL_RNG_SALT: u64 = 0x4341_4D50_4641_494C;

fn add_devpt(game: &mut IslandGame, pt: i32) {
    // 审计 D5/偏差3：机制说明 cat=63「所有建设计划结束后不再获得发展 Pt」。
    // 第 5 期评价会在 turn=59 结算；turn>59 后不得继续累加发展 Pt。
    game.add_dev_pt(pt);
}

/// 把一次原始属性增益按 1200 分段换算 + 属性上限截断后写入局面。
fn apply_gain(game: &mut IslandGame, gain: &island_core::types::Stats) {
    for (i, &raw) in gain.values.iter().enumerate() {
        let cap = game.stat_limits[i];
        let cur = game.stats.values[i];
        game.stats.values[i] = cur + data::apply_stat_gain(cur, raw, cap);
    }
    game.stats.skill_pt = game.stats.skill_pt.saturating_add(gain.skill_pt);
}

/// 应用一个动作到局面（含物理结算）。
pub fn apply_action(game: &mut IslandGame, action: Action) -> IslandResult<()> {
    let legal = legal_actions(game)?;
    if !legal.contains(&action) {
        return Err(IslandError::NoLegalAction(game.turn));
    }
    let buff_bps = game.buff.devpt_bps;
    game.ensure_panel();
    match action {
        Action::Train(stat) => {
            // 权威 ApplyFirstFriendTraining：塔克首次同训即触发（不依赖训练成败）。
            let first_meet = game.apply_tucker_first_meet();
            let level = game.train_levels[stat];
            let mask = game.panel.cards[stat];
            let mods =
                island_core::game::train::card_training_mods_for_mask(&game.cards, stat, mask);
            let guests = game.panel.guest_count(stat);
            let (mut gain, vital_delta) =
                island_core::game::train::normal_train_gain_for_mask_with_mods(
                    level,
                    stat,
                    game.buff.train_upper_bps,
                    game.motivation,
                    &game.trainee_growth,
                    &mods,
                    guests,
                )?;
            let k = data::failure_rate_k(stat, level).unwrap_or(0);
            let fail_pct =
                data::failure_rate_percent_with_reductions(k, game.vital, mods.reductions());
            let failed =
                island_core::rng::turn_rng(game.config.seed, game.turn, TRAIN_FAIL_RNG_SALT)
                    .chance_bps((fail_pct.max(0) as u32) * 100);
            if failed {
                // 失败：属性收益减半、不计升级次数与羁绊。
                for v in gain.values.iter_mut() {
                    *v /= 2;
                }
                gain.skill_pt /= 2;
            } else {
                game.train_successes[stat] += 1;
                if game.train_successes[stat] >= 4 {
                    game.train_successes[stat] = 0;
                    game.train_levels[stat] = (game.train_levels[stat] + 1).min(5);
                }
                island_core::game::train::normal_train_bond_gain_for_mask(&mut game.cards, mask);
                // 审计 D2/偏差2：塔克须实际出现在本槽（面板掩码）才给同槽 +60。
                if mods.tucker_present {
                    game.tucker_affinity_bps = island_core::game::train::combine_tucker_affinity(
                        game.tucker_affinity_bps,
                        TuckerAffinitySource::SameSlot,
                    );
                }
                // 理事长登场（简化模型：每次普通训练成功视为登场）+7。
                game.chairman_bond = (game.chairman_bond + 7).min(100);
                // UmaAiSharp 顺序：先塔克重复事件，再 Hint 结算。
                if !first_meet {
                    let _ = tucker::apply_tucker_repeat(game);
                }
                hint::settle_normal_training_hint(game, stat)?;
            }
            apply_gain(game, &gain);
            game.vital = (game.vital + vital_delta).clamp(0, game.max_vital);
            let people = mods.supporters + guests;
            let pt = data::devpt_training(people, buff_bps, mods.friendship_eligible);
            add_devpt(game, pt);
        }
        Action::IslandTrain => {
            if game.tickets == 0 {
                return Err(IslandError::NoTicket);
            }
            game.tickets -= 1;
            let house_level = game.facilities[FacilityKind::SeaHouse.index()].level;
            let house_bps = data::sea_house_effect(house_level)?.island_all_bps;
            // 站位直接由本回合普通训练面板映射（不重新抽卡）。
            let mut rng = island_core::game::stationing::house_rng(game.config.seed, game.turn);
            let (gain, plan) = island_core::game::stationing::island_train_gain_from_panel(
                &game.cards,
                &game.facilities,
                &game.panel,
                house_bps,
                &game.trainee_growth,
                game.motivation,
                game.pj_members,
                &mut rng,
            )?;
            apply_gain(game, &gain);
            island_core::game::train::island_train_bond_gain(&mut game.cards);
            // 岛训：塔克参与即重复事件，再结算全站位 Hint（Lv5 槽位先全领）。
            let _ = tucker::apply_tucker_repeat(game);
            hint::settle_island_training_hint(game, &plan)?;
            // 审计 M7：发展 Pt 用实际参与人数与屋外友情，而非硬编码 6/false。
            let people = i32::from(
                plan.ctx
                    .outdoor_cards_per_station
                    .iter()
                    .copied()
                    .sum::<u8>(),
            ) + i32::from(plan.ctx.house_cards)
                + i32::from(plan.ctx.outdoor_pj)
                + i32::from(plan.ctx.house_pj);
            let pt = data::devpt_island_train(people, buff_bps, plan.ctx.outdoor_friendship);
            add_devpt(game, pt);
            game.island_train_count += 1;
            if island_core::game::stationing::tucker_present_in_stationing(&game.cards, &plan) {
                game.tucker_affinity_bps = island_core::game::train::combine_tucker_affinity(
                    game.tucker_affinity_bps,
                    TuckerAffinitySource::IslandTrainPresent,
                );
            }
        }
        Action::CampTrain(stat) => {
            let kind = FacilityKind::from_index(stat)?;
            camp::validate_camp_target(kind)?;
            let mask = game.panel.cards[stat];
            let camp_mods =
                island_core::game::train::card_training_mods_for_mask(&game.cards, stat, mask);
            let camp_guests = game.panel.guest_count(stat);
            let (mut gain, vital_delta) = camp::camp_train_gain_for_mask_with_mods(
                &game.facilities,
                kind,
                game.motivation,
                &game.trainee_growth,
                &camp_mods,
                camp_guests,
            )?;
            // 合宿失败率使用对应训练 Lv5 的 master 系数（3601..3605 与 Lv5 相同）。
            let k5 = data::failure_rate_k(stat, 5).unwrap_or(0);
            let fail_pct =
                data::failure_rate_percent_with_reductions(k5, game.vital, camp_mods.reductions());
            let failed =
                island_core::rng::turn_rng(game.config.seed, game.turn, CAMP_FAIL_RNG_SALT)
                    .chance_bps((fail_pct.max(0) as u32) * 100);
            if failed {
                for v in gain.values.iter_mut() {
                    *v /= 2;
                }
                gain.skill_pt /= 2;
            } else {
                island_core::game::train::normal_train_bond_gain_for_mask(&mut game.cards, mask);
                if camp_mods.tucker_present {
                    // 审计 D2/偏差2：合宿成功时塔克须在本槽（面板掩码）才触发同槽 +60。
                    game.tucker_affinity_bps = island_core::game::train::combine_tucker_affinity(
                        game.tucker_affinity_bps,
                        TuckerAffinitySource::SameSlot,
                    );
                }
                game.chairman_bond = (game.chairman_bond + 7).min(100);
                let _ = tucker::apply_tucker_repeat(game);
                hint::settle_camp_training_hint(game, stat)?;
            }
            apply_gain(game, &gain);
            game.vital = (game.vital + vital_delta).clamp(0, game.max_vital);
            // 审计 D4/偏差4：普通训练与岛合宿共用
            // (60+6×participants)×(100+bonus+友情20)/100，participants 计本槽支援卡与 PJ。
            let people = camp_mods.supporters + camp_guests;
            let pt = data::devpt_training(people, buff_bps, camp_mods.friendship_eligible);
            add_devpt(game, pt);
        }
        Action::Rest => {
            let (vital, mot) = if game.phase.is_camp() {
                (camp::CAMP_REST_VITAL, camp::CAMP_REST_MOTIVATION)
            } else {
                (20, 1)
            };
            game.vital = (game.vital + vital).min(game.max_vital);
            game.motivation = (game.motivation + mot).min(5);
        }
        Action::TargetRace => {
            race::settle_target_race(game)?;
        }
        Action::OptionalRace => {
            race::settle_optional_race(game)?;
        }
        Action::TuckerOuting(n) => {
            game.tucker_outings = n.max(game.tucker_outings);
            // 权威实包 `FriendOuting`（step=n-1）：分段回体 / 第1段体力上限+4 /
            // 分段属性 / 羁绊+5 / 干劲+1。第8–60回合另给发展Pt+80、技能Pt+3。
            let reward = data::tucker_outing_reward(n);
            game.max_vital += reward.max_vital;
            game.vital = (game.vital + reward.recovery).min(game.max_vital);
            game.motivation = (game.motivation + 1).min(5);
            for (stat, &v) in reward.stats.iter().enumerate() {
                if v > 0 {
                    let cur = game.stats.values[stat];
                    game.stats.values[stat] =
                        cur + data::apply_stat_gain(cur, v, game.stat_limits[stat]);
                }
            }
            if let Some(card) = game.cards.get_mut(5) {
                let bonus = if card.aikyo { 2 } else { 0 };
                card.friendship = (card.friendship + data::TUCKER_OUTING_BOND + bonus).min(100);
            }
            if (8..=60).contains(&game.turn) {
                add_devpt(game, data::TUCKER_OUTING_DEVPT);
                game.stats.skill_pt = game
                    .stats
                    .skill_pt
                    .saturating_add(data::TUCKER_OUTING_SKILL_PT);
            }
            game.tucker_affinity_bps = island_core::game::train::combine_tucker_affinity(
                game.tucker_affinity_bps,
                TuckerAffinitySource::Outing(n),
            );
        }
        // 事件层已改为回合开始/结束自动结算（`game::event`），事件动作不再是
        // 合法动作；此处保留空实现以维持枚举穷尽。
        Action::EventUp | Action::EventDown => {
            island_core::game::event::resolve_event_action(game, action)?;
        }
    }
    Ok(())
}

/// 回合末结算：阈值发券 + 评价会 + 制定下一期计划。
fn end_turn_settlement(game: &mut IslandGame) -> IslandResult<()> {
    if game.phase == GamePhase::Regular && game.turn <= 59 {
        plan::settle_thresholds(game)?;
    }
    // 机制 §7.2 / CDN：第 65 回合资深 9 月固定事件赠送链接角色技能 Hint。
    // 当前仅塔克由 config 明确编入可确定授予；其余 PJ 角色身份未追踪，不凭空假设。
    let _ = game.grant_turn65_link_skill_hint();
    if let Some(phase) = evaluation_turn(game.turn) {
        evaluation::settle_evaluation(game, phase)?;
        // 第 2–5 期计划紧接评价会后制定，不占行动回合。
        if phase + 1 < island_core::NUM_PLANS {
            plan::set_plan(game, phase + 1)?;
        }
    }
    Ok(())
}

/// 跑完一局。`policy` 决定每回合动作。
pub fn run_game(
    config: IslandConfig,
    policy: &dyn DecisionPolicy,
) -> IslandResult<(RunResult, SimStats)> {
    run_game_impl(config, policy, None)
}

/// 从 `game` 的当前局面继续模拟到终局（1-ply 搜索的 rollout 原语）。
///
/// 假定传入的是已被克隆的中间局面（含当前阶段、RNG 状态、已制定的计划）：
/// 只负责推进 `stage`、在 `Stage::Train` 用 `policy` 决策，并在回合末结算。
/// 不再触发开局/续期的建设计划制定（这些已由主循环完成）。
pub fn rollout_from_state(
    mut game: IslandGame,
    policy: &dyn DecisionPolicy,
) -> IslandResult<RunResult> {
    loop {
        while game.stage != Stage::End {
            if game.stage == Stage::Train {
                // 面板由 seed+turn 确定性派生：决策前预抽一次并缓存，后续结算复用。
                game.ensure_panel();
                let action = policy.decide(&game)?;
                apply_action(&mut game, action)?;
            }
            game.advance_stage()?;
        }
        end_turn_settlement(&mut game)?;
        if game.turn >= MAX_TURN {
            break;
        }
        game.advance_stage()?;
    }
    scoring::summarize(&game)
}

/// 在 `game` 上应用 `action` 后 rollout 到终局，返回终局结果（1-ply 搜索原语）。
///
/// 调用方保证 `action` 在当前局面合法。若当前处于 `Stage::Train`，应用动作后
/// 立即推进到下一阶段，再从该状态继续跑完剩余回合；因此同一局面的不同候选
/// 动作共享完全相同的 RNG 起点，天然构成 CRN 配对。
pub fn rollout_after_action(
    game: &IslandGame,
    action: Action,
    policy: &dyn DecisionPolicy,
) -> IslandResult<RunResult> {
    let mut g = game.clone();
    apply_action(&mut g, action)?;
    if g.stage == Stage::Train {
        g.advance_stage()?;
    }
    rollout_from_state(g, policy)
}

/// 在 `game` 上应用 `action` 后，用替换后的随机源种子 rollout 到终局。
///
/// 用于 1-ply 搜索的跨种子蒙特卡洛评估：克隆局面后覆盖 `config.seed` 与主
/// 随机流（当前回合已缓存的面板保持不变，后续回合按新种子重抽），再应用动作
/// 并推进到终局。相同 `(局面, 动作, seed)` 仍是确定性纯函数；同一决策点对
/// 不同候选使用同一组 `seed` 即构成 CRN 配对。
pub fn rollout_after_action_with_seed(
    game: &IslandGame,
    action: Action,
    policy: &dyn DecisionPolicy,
    seed: u64,
) -> IslandResult<RunResult> {
    let mut g = game.clone();
    g.config.seed = seed;
    g.rng = island_core::rng::Rng::new(seed);
    apply_action(&mut g, action)?;
    if g.stage == Stage::Train {
        g.advance_stage()?;
    }
    rollout_from_state(g, policy)
}

/// 跑一局并同时记录决策轨迹（供复盘）。
pub fn run_game_with_trace(
    config: IslandConfig,
    policy: &dyn DecisionPolicy,
) -> IslandResult<(RunResult, SimStats, island_core::trace::DecisionTrace)> {
    let mut trace = island_core::trace::DecisionTrace::new(config.seed, policy.name());
    let (result, stats) = run_game_impl(config, policy, Some(&mut trace))?;
    trace.final_score = result.final_score;
    trace.grades = result.grades;
    Ok((result, stats, trace))
}

fn run_game_impl(
    config: IslandConfig,
    policy: &dyn DecisionPolicy,
    mut trace: Option<&mut island_core::trace::DecisionTrace>,
) -> IslandResult<(RunResult, SimStats)> {
    let mut game = IslandGame::new(config)?;
    let mut stats = SimStats::default();

    loop {
        // 第 3 回合（索引 2）行动前制定第 1 期建设计划。
        if let Some(phase) = plan::planning_turn(game.turn) {
            plan::set_plan(&mut game, phase)?;
        }
        // 走完当前回合的五个阶段；Train 阶段执行决策。
        while game.stage != Stage::End {
            if game.stage == Stage::Train {
                // 面板由 seed+turn 确定性派生：决策前预抽一次并缓存，后续结算复用。
                game.ensure_panel();
                let action = policy.decide(&game)?;
                // 决策时快照状态并生成理由（在动作应用之前）。
                if let Some(t) = trace.as_mut() {
                    let reason = policy.explain(&game, action);
                    t.push(island_core::trace::TraceEntry::from_game(
                        &game, action, reason,
                    ));
                }
                apply_action(&mut game, action)?;
                stats.actions += 1;
                match action {
                    Action::IslandTrain => stats.island_trains += 1,
                    Action::CampTrain(_) => stats.camp_trains += 1,
                    Action::Train(_) => stats.trains += 1,
                    _ => {}
                }
            }
            game.advance_stage()?;
        }
        // End 阶段：结算。
        end_turn_settlement(&mut game)?;
        // 末回合直接结束，避免再推进回合陷入死循环。
        if game.turn >= MAX_TURN {
            break;
        }
        // End -> 下一回合 Begin。
        game.advance_stage()?;
    }

    let result = scoring::summarize(&game)?;
    Ok((result, stats))
}

/// 可用工作线程数：`ISLAND_THREADS` 环境变量优先，否则取逻辑核数；
/// 结果不超过任务数（单任务不走线程池）。
pub fn worker_threads(task_count: usize) -> usize {
    if task_count <= 1 {
        return 1;
    }
    let env = std::env::var("ISLAND_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0);
    env.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    })
    .clamp(1, task_count)
}

/// 用不同种子跑多局，返回终局分列表（用于分布统计）。
///
/// 各局互相独立、结果只由种子与策略决定；按种子顺序分块并行（`std::thread`
/// 标准库实现，保持零外部依赖），按原顺序汇总，与串行结果逐位一致。
pub fn run_many(
    base: IslandConfig,
    policy: &dyn DecisionPolicy,
    seeds: &[u64],
) -> IslandResult<Vec<RunResult>> {
    let threads = worker_threads(seeds.len());
    if threads <= 1 {
        let mut out = Vec::with_capacity(seeds.len());
        for &seed in seeds {
            let mut cfg = base;
            cfg.seed = seed;
            let (r, _) = run_game(cfg, policy)?;
            out.push(r);
        }
        return Ok(out);
    }
    let chunk_size = seeds.len().div_ceil(threads);
    let parts: Vec<IslandResult<Vec<RunResult>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = seeds
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || -> IslandResult<Vec<RunResult>> {
                    let mut out = Vec::with_capacity(chunk.len());
                    for &seed in chunk {
                        let mut cfg = base;
                        cfg.seed = seed;
                        let (r, _) = run_game(cfg, policy)?;
                        out.push(r);
                    }
                    Ok(out)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(Err(IslandError::Overflow)))
            .collect()
    });
    let mut out = Vec::with_capacity(seeds.len());
    for part in parts {
        out.extend(part?);
    }
    Ok(out)
}

/// 派生一组 CRN 配对种子（所有动作共享同一主种子派生的槽位）。
pub fn crn_seeds(master: u64, count: usize) -> Vec<u64> {
    (0..count).map(|i| seed_at(master, i as u64)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_one_game_completes() {
        let cfg = IslandConfig {
            seed: 1,
            search_n: 0,
            ..Default::default()
        };
        let (result, stats) = run_game(cfg, &island_core::search::GreedyPolicy).unwrap();
        assert!(result.final_score > 0);
        assert!(stats.actions > 0);
        assert_eq!(result.grades.len(), 5);
    }

    #[test]
    fn run_is_deterministic() {
        let cfg = IslandConfig {
            seed: 42,
            ..Default::default()
        };
        let (a, _) = run_game(cfg, &island_core::search::GreedyPolicy).unwrap();
        let (b, _) = run_game(cfg, &island_core::search::GreedyPolicy).unwrap();
        assert_eq!(a.final_score, b.final_score);
    }

    #[test]
    fn crn_seeds_deterministic() {
        assert_eq!(crn_seeds(7, 5), crn_seeds(7, 5));
        assert_ne!(crn_seeds(7, 5), crn_seeds(8, 5));
    }

    #[test]
    fn random_policy_also_completes() {
        let cfg = IslandConfig {
            seed: 3,
            ..Default::default()
        };
        let (r, _) = run_game(cfg, &island_core::search::RandomPolicy).unwrap();
        assert!(r.final_score > 0);
    }

    #[test]
    fn rollout_after_action_is_deterministic() {
        let cfg = IslandConfig {
            seed: 5,
            ..Default::default()
        };
        let mut g = IslandGame::new(cfg).unwrap();
        g.turn = 10;
        g.stage = Stage::Train;
        g.tickets = 1;
        plan::set_plan(&mut g, 0).unwrap();
        let a = rollout_after_action(&g, Action::IslandTrain, &island_core::search::GreedyPolicy)
            .unwrap();
        let b = rollout_after_action(&g, Action::IslandTrain, &island_core::search::GreedyPolicy)
            .unwrap();
        assert_eq!(a.final_score, b.final_score);
        assert!(a.final_score > 0);
    }

    #[test]
    fn tucker_outing_uses_segmented_rewards() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 20; // 第8–60回合窗口内
        g.vital = 50;
        let vital0_max = g.max_vital;
        let sp0 = g.stats.skill_pt;
        let stamina0 = g.stats.values[island_core::types::STAMINA];
        // 第1段：回体20 + 体力上限+4 + 耐+35 + 技能Pt+3 + 发展Pt+80。
        apply_action(&mut g, Action::TuckerOuting(1)).unwrap();
        assert_eq!(g.max_vital, vital0_max + 4);
        assert_eq!(g.vital, 70);
        assert_eq!(g.stats.values[island_core::types::STAMINA], stamina0 + 35);
        assert_eq!(g.stats.skill_pt, sp0 + 3);
        assert_eq!(g.dev_pt[0], data::TUCKER_OUTING_DEVPT);
        assert_eq!(g.tucker_outings, 1);
    }

    #[test]
    fn tucker_outing_segment5_full_rewards() {
        let mut g = IslandGame::new(IslandConfig::default()).unwrap();
        g.turn = 59; // 索引59=第60回合（常规期，外出窗口内最后一年）；索引60起为资深合宿。
        g.vital = 50;
        g.tucker_outings = 4; // 前 4 段已完成，第 5 段才合法。
        let sp0 = g.stats.skill_pt;
        let power0 = g.stats.values[island_core::types::POWER];
        // 第5段：回体30、力+30、技能Pt+3、发展Pt+80、得意率×2.2（+120）。
        apply_action(&mut g, Action::TuckerOuting(5)).unwrap();
        assert_eq!(g.vital, 80);
        assert_eq!(g.stats.values[island_core::types::POWER], power0 + 30);
        assert_eq!(g.stats.skill_pt, sp0 + 3);
        assert_eq!(g.dev_pt[0], data::TUCKER_OUTING_DEVPT);
        assert_eq!(g.tucker_outings, 5);
        // 第5段临时得意率 +120 → 系数 2.2。
        assert_eq!(g.tucker_affinity_bps, 22_000);
    }

    #[test]
    fn greedy_completes_one_game() {
        let cfg = IslandConfig {
            seed: 1,
            search_n: 0,
            ..Default::default()
        };
        let (r, _) = run_game(cfg, &island_core::search::GreedyPolicy).unwrap();
        assert!(r.final_score > 0);
    }

    #[test]
    fn run_many_parallel_matches_sequential() {
        let base = IslandConfig {
            seed: 0,
            ..Default::default()
        };
        let seeds = crn_seeds(777, 12);
        let parallel = run_many(base, &island_core::search::GreedyPolicy, &seeds).unwrap();
        assert_eq!(parallel.len(), seeds.len());
        for (i, &seed) in seeds.iter().enumerate() {
            let mut cfg = base;
            cfg.seed = seed;
            let (r, _) = run_game(cfg, &island_core::search::GreedyPolicy).unwrap();
            assert_eq!(parallel[i], r);
        }
    }

    #[test]
    fn train_outcome_depends_only_on_seed_and_turn_not_rng_history() {
        // 同一公开局面 / 主种子 / 回合，仅主随机流历史不同（模拟在不同回合起点重放）：
        // 训练失败与 Hint 抽签按 (seed, turn, salt) 无状态派生，结果必须逐位一致。
        let mk = |rng_seed: u64| {
            let mut g = IslandGame::new(IslandConfig {
                seed: 12345,
                search_n: 0,
                ..Default::default()
            })
            .unwrap();
            g.turn = 30;
            g.stage = Stage::Train;
            g.phase = island_core::game::phase_for_turn(30);
            g.tickets = 0;
            g.vital = 40;
            g.ensure_panel();
            g.rng = island_core::rng::Rng::new(rng_seed);
            g
        };
        let mut a = mk(1);
        let mut b = mk(9_999_999);
        apply_action(&mut a, Action::Train(0)).unwrap();
        apply_action(&mut b, Action::Train(0)).unwrap();
        assert_eq!(a.stats.values, b.stats.values);
        assert_eq!(a.stats.skill_pt, b.stats.skill_pt);
        assert_eq!(a.vital, b.vital);
        assert_eq!(a.dev_pt[0], b.dev_pt[0]);
        assert_eq!(a.hint_levels, b.hint_levels);
        assert_eq!(a.card_hint_totals, b.card_hint_totals);
    }
}
