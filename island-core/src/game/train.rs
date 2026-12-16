//! 训练结算：普通训练、岛训练（SS）双层收益、友情闪彩与羁绊/发展 Pt 后置结算。

use crate::data::{self, BPS_ONE};
use crate::types::{CardKind, FacilityKind, Stats, TuckerAffinitySource};
use crate::{IslandError, IslandResult, NUM_CARDS, NUM_STATS};

/// 双倍封顶：单层最多 100（单项单次最高 +200）。
pub const LAYER_CAP: i32 = 100;

/// 岛训练的结算输入（站位信息由普通面板映射而来）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IslandTrainContext {
    /// 每个设施位上的支援卡索引（屋外 5 位 + 海之家 1 位）。
    /// 每格最多若干人，这里以「是否有人站该位」的简化计数表示。
    pub outdoor_cards_per_station: [u8; 5],
    /// 海之家内的支援卡数。
    pub house_cards: u8,
    /// 每个屋外设施位的闪彩标记（羁绊≥80 且站得意位）。
    pub outdoor_flash: [bool; 5],
    /// 屋外友情资格卡张数（得意设施且羁绊≥80；对应 UmaAiSharp `friendCount`）。
    pub outdoor_friend_cards: u8,
    /// 屋外 PJ 成员数。
    pub outdoor_pj: u8,
    /// 海之家内 PJ 成员数（不提供人数倍率，但计入发展 Pt 参与人数）。
    pub house_pj: u8,
    /// 是否存在屋外友情（发展 Pt +20 的条件）。
    pub outdoor_friendship: bool,
    /// 「友情设施」数：至少有一张友情资格卡站位的屋外设施数（type104 岛训全属性加成的档位）。
    pub friend_facilities: u8,
}

/// 岛训练中支援卡按站位折算后的聚合加成。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IslandCardMods {
    /// 卡面五维/SP 基础加成合计（未乘系数，`&CardTemplate` 的 type3..7/30）。
    pub stat_bonus: [i32; 6],
    /// 每维友情倍率分子/分母（逐卡 `100+scaled_bonus` 连乘）。
    pub friendship_num: [i64; 6],
    pub friendship_den: [i64; 6],
    /// 每维训练加成（百分比，type8 按站位系数折算）。
    pub training_pct: [i32; 6],
    /// 每维干劲加成（百分比，type2 按站位系数折算）。
    pub motivation_pct: [i32; 6],
}

impl Default for IslandCardMods {
    fn default() -> Self {
        Self {
            stat_bonus: [0; 6],
            friendship_num: [1; 6],
            friendship_den: [1; 6],
            training_pct: [0; 6],
            motivation_pct: [0; 6],
        }
    }
}

/// 计算岛训练（SS）的五维 + 技能 Pt 收益。
///
/// 分下层（基础计算）与上层（剧本加成），两层各自封顶 100，单项最高 +200。
pub fn island_train_gain(
    facilities: &[crate::types::Facility; 6],
    house_level: u8,
    house_effect_bps: u32,
    ctx: &IslandTrainContext,
) -> IslandResult<Stats> {
    island_train_gain_with_bonus(facilities, house_level, house_effect_bps, ctx, &[0; 6])
}

/// 带卡词条折算的岛训练收益计算。
///
/// `card_bonus` 为各站位上支援卡词条按 `station_coeff` 折算后的属性/SP 贡献
/// （下标 0..4 为五维，5 为技能 Pt），由 `stationing` 模块计算。
pub fn island_train_gain_with_bonus(
    facilities: &[crate::types::Facility; 6],
    house_level: u8,
    house_effect_bps: u32,
    ctx: &IslandTrainContext,
    card_bonus: &[i32; 6],
) -> IslandResult<Stats> {
    let mods = IslandCardMods {
        stat_bonus: *card_bonus,
        ..Default::default()
    };
    island_train_gain_with_mods(
        facilities,
        house_level,
        house_effect_bps,
        ctx,
        &mods,
        &[0; 5],
        3,
    )
}

/// 带真实支援卡词条、育成马成长率与干劲的岛训练收益计算。
///
/// 计算顺序（对齐 UmaAiSharp `TrainingNumericKernel.Island`）：
/// `basis（固定基础+设施静态+卡面平值）× growth × friendship × training`
/// → `× heads（战位人数倍率）` → `× flash（海之家闪彩人数×5%，若有海之家）`
/// → `× motivation` 得下层（封顶 100）；上层为设施岛训效果 + 海之家 type2 +
/// 海之家 type104（多设施同时闪彩，2..6 个友情设施）之和，乘以下层（封顶 100），
/// 总收益 = 下层 + 上层。
pub fn island_train_gain_with_mods(
    facilities: &[crate::types::Facility; 6],
    house_level: u8,
    house_effect_bps: u32,
    ctx: &IslandTrainContext,
    mods: &IslandCardMods,
    growth: &[i32; 5],
    motivation: i32,
) -> IslandResult<Stats> {
    let head_bps = data::headcount_multiplier_bps(
        ctx.outdoor_cards_per_station
            .iter()
            .map(|&n| i32::from(n))
            .sum(),
        i32::from(ctx.house_cards),
        i32::from(ctx.outdoor_pj),
    );
    // 海之家 type103：每名「友情资格卡」= 得意设施且羁绊≥80，+5%（不是按闪彩设施数）。
    let house_factor = if house_level > 0 {
        (i64::from(BPS_ONE) + 500 * i64::from(ctx.outdoor_friend_cards)) as f64 / f64::from(BPS_ONE)
    } else {
        1.0
    };
    let heads = f64::from(head_bps) / f64::from(BPS_ONE);

    let mut basis = [0i32; 6];
    for (stat, slot) in basis.iter_mut().enumerate().take(NUM_STATS) {
        let mut base = data::island_train_base(stat)?;
        for (idx, f) in facilities.iter().enumerate().take(5) {
            if f.level == 0 {
                continue;
            }
            let kind = FacilityKind::from_index(idx)?;
            let eff = data::facility_effect(f.level, f.route)?;
            if kind.stat_index() == Some(stat) {
                base += eff.main_attr;
            }
            if data::sub_stat_index(kind) == Some(stat) {
                base += eff.sub_attr;
            }
        }
        base += mods.stat_bonus[stat];
        *slot = base;
    }
    let mut sp_base =
        data::island_train_base(5)? + data::sea_house_effect(house_level)?.sp + mods.stat_bonus[5];
    for f in facilities.iter().take(5) {
        if f.level == 0 {
            continue;
        }
        sp_base += data::facility_effect(f.level, f.route)?.sp;
    }
    basis[5] = sp_base;

    let mut lower = [0i32; 6];
    for i in 0..6 {
        let growth_factor = if i < 5 {
            f64::from(100 + growth[i].max(0)) / 100.0
        } else {
            1.0
        };
        let friendship = mods.friendship_num[i] as f64 / mods.friendship_den[i] as f64;
        let training = f64::from(100 + mods.training_pct[i]) / 100.0;
        let mot_factor =
            f64::from(1000 + (motivation - 3) * (100 + mods.motivation_pct[i])) / 1000.0;
        let mut v = trunc_sig(basis[i] as f64 * growth_factor * friendship * training, 6);
        v = trunc_sig(v * heads, 6);
        v = trunc_sig(v * house_factor, 6);
        let integer = round_sig_half_up(v * mot_factor, 5).floor() as i64;
        lower[i] = integer.clamp(0, i64::from(LAYER_CAP)) as i32;
    }

    // ---- 上层：逐分量岛训效果% ----
    // UmaAiSharp `TrainingNumericKernel.Island`：
    // percent(component) = 本设施 type2 cond0（仅作用于 HasTarget：自身属性/副属性/SP）
    //   + 海之家 type2 cond0（全属性）+ type104 cond0 target=友情设施数（全属性，
    //     2/3/4/5/6 个设施 → 25/65/70/75/80%）。
    // 注意：type104 就是「多设施同时闪彩加成」的唯一实现；此前旧的
    // `multi_flash_bonus_bps(flash_count)` 与 type104 数值表完全相同且同源，
    // 两者同时相加会让海之家加成双算，故只保留受海之家等级门控的 type104。
    let mut percents = [0u32; 6];
    for (i, pct) in percents.iter_mut().enumerate() {
        let type104 = data::sea_house_type104_bps(house_level, ctx.friend_facilities);
        let mut v = house_effect_bps.saturating_add(type104);
        for (idx, f) in facilities.iter().take(5).enumerate() {
            if f.level == 0 {
                continue;
            }
            let kind = FacilityKind::from_index(idx)?;
            if data::station_coeff_bps(kind, i)? > 0 {
                v = v.saturating_add(data::facility_effect(f.level, f.route)?.island_train_bps);
            }
        }
        *pct = v;
    }

    let mut values = [0i32; 5];
    for stat in 0..NUM_STATS {
        let up = i64::from(lower[stat]) * i64::from(percents[stat]) / i64::from(BPS_ONE);
        values[stat] = (i64::from(lower[stat]) + up.min(i64::from(LAYER_CAP)))
            .min(i64::from(LAYER_CAP * 2)) as i32;
    }
    let sp_up = i64::from(lower[5]) * i64::from(percents[5]) / i64::from(BPS_ONE);
    let sp = (i64::from(lower[5]) + sp_up.min(i64::from(LAYER_CAP))).min(i64::from(LAYER_CAP * 2))
        as i32;

    Ok(Stats {
        values,
        skill_pt: sp,
    })
}

/// 10 的整数次幂表（`10^0 ..= 10^15`，f64 可精确表示）。
const POW10: [f64; 16] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
];

/// 快速求 `floor(log10(|x|))`（`1 <= x <= 1e15` 走查表，其余回退 `log10`）。
///
/// 训练/岛训每维每层要调用 3 次 `trunc_sig` + 1 次 `round_sig_half_up`，
/// `ScorePolicy` 每回合对 5 个候选各算一遍，`log10` + `powi` 的超越函数开销
/// 占去单局大头；10 的幂查表与原实现数学等价。
#[inline]
fn decimal_exponent(x: f64) -> i32 {
    let a = x.abs();
    if (1.0..=1e15).contains(&a) {
        let mut lo = 0usize;
        let mut hi = POW10.len() - 1;
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if POW10[mid] <= a {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo as i32
    } else {
        a.log10().floor() as i32
    }
}

#[inline]
fn pow10(exp: i32) -> f64 {
    if (0..POW10.len() as i32).contains(&exp) {
        POW10[exp as usize]
    } else {
        10f64.powi(exp)
    }
}

/// 十进制有效数字截断（实包 D6：截断到 6 位有效数字）。
pub(crate) fn trunc_sig(x: f64, digits: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let e = decimal_exponent(x);
    let scale = pow10(digits - 1 - e);
    (x * scale).trunc() / scale
}

/// 十进制有效数字四舍五入（实包 R5：半位向上保留 5 位有效数字）。
pub(crate) fn round_sig_half_up(x: f64, digits: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let e = decimal_exponent(x);
    let scale = pow10(digits - 1 - e);
    (x * scale + 0.5).floor() / scale
}

/// 一次普通训练参与卡的汇总（简化站位假设：得意类型卡 + 塔克在场）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardTrainingMods {
    /// 参与的支援卡数（不含 PJ 客人）。
    pub supporters: i32,
    /// 训练加成合计（type8，百分比）。
    pub training_bonus_pct: i32,
    /// 友情倍率分子（逐卡 `100+友情加成` 连乘）。
    pub friendship_num: i64,
    /// 友情倍率分母（逐卡 `100` 连乘）。
    pub friendship_den: i64,
    /// 是否有友情训练资格（得意类型位且羁绊≥80）。
    pub friendship_eligible: bool,
    /// 本槽内友情资格卡张数（海之家/合宿 type103 倍率按张数计）。
    pub friendship_eligible_count: i32,
    /// 固有 113：友情训练时追加的训练加成（type8，百分比）。
    pub friendship_training_training_pct: i32,
    /// 固有 113：友情训练时追加的干劲加成（type2，百分比）。
    pub friendship_training_motivation_pct: i32,
    /// 固有 113：友情训练时追加的体力消耗降低（type28，百分比）。
    pub friendship_training_vital_reduction: i32,
    /// 干劲效果合计（type2，百分比）。
    pub motivation_bonus_pct: i32,
    /// 五维基础加成合计（type3..7）。
    pub stat_bonus: [i32; 5],
    /// 技能 Pt 基础加成（type30）。
    pub skill_pt_bonus: i32,
    /// 各参与卡的失败率降低（type27）。
    pub failure_reductions: [i32; NUM_CARDS],
    /// `failure_reductions` 有效长度。
    pub failure_reduction_len: usize,
    /// 体力消耗降低合计（type28，百分比；代表卡组中仅塔克 20）。
    pub vital_reduction: i32,
    /// 智力回复（type31，仅友情训练生效）。
    pub wisdom_recovery: i32,
    /// 本槽是否包含塔克（友人卡）。
    pub tucker_present: bool,
}

impl Default for CardTrainingMods {
    fn default() -> Self {
        Self {
            supporters: 0,
            training_bonus_pct: 0,
            friendship_num: 1,
            friendship_den: 1,
            friendship_eligible: false,
            friendship_eligible_count: 0,
            friendship_training_training_pct: 0,
            friendship_training_motivation_pct: 0,
            friendship_training_vital_reduction: 0,
            motivation_bonus_pct: 0,
            stat_bonus: [0; 5],
            skill_pt_bonus: 0,
            failure_reductions: [0; NUM_CARDS],
            failure_reduction_len: 0,
            vital_reduction: 0,
            wisdom_recovery: 0,
            tucker_present: false,
        }
    }
}

impl CardTrainingMods {
    /// 有效失败率减免列表。
    pub fn reductions(&self) -> &[i32] {
        &self.failure_reductions[..self.failure_reduction_len]
    }
}

/// 汇总某一训练槽内实际参与卡的效果（`mask` 为 6 张卡的出现位掩码）。
///
/// 与 UmaAiSharp `TrainingSupportEffects` 一致：槽内任意支援卡都会贡献
/// 五维/训练/干劲/技能 Pt/体力与失败率减免；友情倍率与智力回体只在
/// 「得意属性卡 + 羁绊≥80」时生效。
pub fn card_training_mods_for_mask(
    cards: &[crate::types::SupportCard; NUM_CARDS],
    stat: usize,
    mask: u8,
) -> CardTrainingMods {
    let mut m = CardTrainingMods::default();
    for (ci, card) in cards.iter().enumerate() {
        if (mask >> ci) & 1 == 0 {
            continue;
        }
        let t = data::card_template_for(card);
        let bond_ok = card.friendship >= 80;
        let is_tucker = card.is_tucker();
        let matches = data::card_stat_index_for(card) == Some(stat);
        m.supporters += 1;
        if is_tucker {
            m.tucker_present = true;
        }
        m.training_bonus_pct += t.training_bonus + if bond_ok { t.bond_training_bonus } else { 0 };
        m.motivation_bonus_pct += t.motivation_bonus;
        for i in 0..NUM_STATS {
            m.stat_bonus[i] += t.stat_bonus[i] + if bond_ok { t.bond_stat_bonus[i] } else { 0 };
        }
        m.skill_pt_bonus += t.skill_pt_bonus + if bond_ok { t.bond_skill_pt_bonus } else { 0 };
        m.vital_reduction += t.vital_reduction;
        let idx = m.failure_reduction_len.min(NUM_CARDS - 1);
        m.failure_reductions[idx] = t.failure_reduction;
        m.failure_reduction_len = (m.failure_reduction_len + 1).min(NUM_CARDS);
        if matches && bond_ok {
            let fb = t.friendship_bonus + t.bond_friendship_bonus;
            m.friendship_num *= 100 + i64::from(fb);
            m.friendship_den *= 100;
            m.friendship_eligible = true;
            m.friendship_eligible_count += 1;
            m.wisdom_recovery += t.wisdom_recovery;
        }
        // 固有 113：友情训练追加效果（UmaAiSharp `ReadFriendshipTrainingEffects`）。
        if t.unique_type == 113 {
            let kind = t.unique_params[1];
            let amount = t.unique_params[2];
            match kind {
                8 => m.friendship_training_training_pct += amount,
                2 => m.friendship_training_motivation_pct += amount,
                28 => m.friendship_training_vital_reduction += amount.clamp(0, 100),
                _ => {}
            }
        }
    }
    m
}

/// 汇总某训练项目的参与卡效果（简化口径：得意属性卡与塔克恒参与）。
///
/// 供不使用回合面板的底层单测与工具使用；正式模拟走
/// [`card_training_mods_for_mask`]（按本回合发牌面板）。
pub fn card_training_mods(
    cards: &[crate::types::SupportCard; NUM_CARDS],
    stat: usize,
) -> CardTrainingMods {
    let mut mask = 0u8;
    for (ci, card) in cards.iter().enumerate() {
        if data::card_stat_index_for(card) == Some(stat) || card.is_tucker() {
            mask |= 1u8 << ci;
        }
    }
    card_training_mods_for_mask(cards, stat, mask)
}

/// 普通训练收益（实包口径：基础表 + 卡效果 + 人数/干劲倍率 + D6/R5 量化 + 评价会加成）。
///
/// 返回（五维与技能 Pt 增益、体力变化）。`guests` 为参与训练的 PJ 成员数（总人数上限 5）。
/// 不包含设施主属性加成（实包 22 万条预览核验显示普通训练不受设施 type1 影响）。
pub fn normal_train_gain(
    train_level: u8,
    stat: usize,
    upper_bps: u32,
    motivation: i32,
    cards: &[crate::types::SupportCard; NUM_CARDS],
    guests: i32,
) -> IslandResult<(Stats, i32)> {
    normal_train_gain_with_growth(
        train_level,
        stat,
        upper_bps,
        motivation,
        &[0; 5],
        cards,
        guests,
    )
}

/// 带育成马五维成长率的普通训练收益（简化口径：得意卡与塔克恒参与）。
pub fn normal_train_gain_with_growth(
    train_level: u8,
    stat: usize,
    upper_bps: u32,
    motivation: i32,
    growth: &[i32; 5],
    cards: &[crate::types::SupportCard; NUM_CARDS],
    guests: i32,
) -> IslandResult<(Stats, i32)> {
    let mut mask = 0u8;
    for (ci, card) in cards.iter().enumerate() {
        if data::card_stat_index_for(card) == Some(stat) || card.is_tucker() {
            mask |= 1u8 << ci;
        }
    }
    normal_train_gain_for_mask(
        train_level,
        stat,
        upper_bps,
        motivation,
        growth,
        cards,
        mask,
        guests,
    )
}

/// 带育成马五维成长率、按本槽出现卡掩码（`mask`）结算的普通训练收益。
///
/// 返回（五维与技能 Pt 增益、体力变化）。`guests` 为本槽 PJ 成员数
/// （面板已保证 `mask` 卡数 + `guests` ≤ 5）。不包含设施主属性加成。
#[allow(clippy::too_many_arguments)]
pub fn normal_train_gain_for_mask(
    train_level: u8,
    stat: usize,
    upper_bps: u32,
    motivation: i32,
    growth: &[i32; 5],
    cards: &[crate::types::SupportCard; NUM_CARDS],
    mask: u8,
    guests: i32,
) -> IslandResult<(Stats, i32)> {
    let mods = card_training_mods_for_mask(cards, stat, mask);
    normal_train_gain_for_mask_with_mods(
        train_level,
        stat,
        upper_bps,
        motivation,
        growth,
        &mods,
        guests,
    )
}

/// 同 [`normal_train_gain_for_mask`]，但由调用方传入已汇总的参与卡词条
/// （避免评分策略/模拟器对同一槽位重复解析支援卡模板）。
#[allow(clippy::too_many_arguments)]
pub fn normal_train_gain_for_mask_with_mods(
    train_level: u8,
    stat: usize,
    upper_bps: u32,
    motivation: i32,
    growth: &[i32; 5],
    mods: &CardTrainingMods,
    guests: i32,
) -> IslandResult<(Stats, i32)> {
    if stat >= NUM_STATS {
        return Err(IslandError::Overflow);
    }
    let (base, vital_base, sp_base) = data::ordinary_train_base(stat, train_level)?;

    let mut bases = [0.0f64; 6];
    for (i, b) in base.iter().enumerate() {
        bases[i] = if *b > 0 {
            f64::from(b + mods.stat_bonus[i])
        } else {
            0.0
        };
    }
    bases[5] = f64::from(sp_base + mods.skill_pt_bonus);

    let training_pct = mods.training_bonus_pct
        + if mods.friendship_eligible {
            mods.friendship_training_training_pct
        } else {
            0
        };
    let motivation_pct = mods.motivation_bonus_pct
        + if mods.friendship_eligible {
            mods.friendship_training_motivation_pct
        } else {
            0
        };
    let training = f64::from(100 + training_pct) / 100.0;
    let friendship = mods.friendship_num as f64 / mods.friendship_den as f64;
    let heads = f64::from(100 + 5 * (guests + mods.supporters)) / 100.0;
    let motivation_factor = f64::from(1000 + (motivation - 3) * (100 + motivation_pct)) / 1000.0;
    let percent = i64::from(upper_bps / 100);

    let mut values = [0i32; 5];
    let mut skill_pt = 0i32;
    for i in 0..6 {
        // 实包量化顺序：B×G×F×T → D6；×人数 → D6；×海之家(无) → D6；×干劲 → R5 后截断。
        let growth_factor = if i < 5 {
            f64::from(100 + growth[i].max(0)) / 100.0
        } else {
            1.0
        };
        let mut v = trunc_sig(bases[i] * growth_factor * friendship * training, 6);
        v = trunc_sig(v * heads, 6);
        let integer = round_sig_half_up(v * motivation_factor, 5).floor() as i64;
        let lower = integer.clamp(0, 100);
        // 追加层 = floor(L × 评价会训练% / 100)，普通训练追加层不再封 100。
        let extra = lower * percent / 100;
        let total = (lower + extra) as i32;
        if i < 5 {
            values[i] = total;
        } else {
            skill_pt = total;
        }
    }

    let vital_delta = if vital_base > 0 {
        vital_base
            + if mods.friendship_eligible {
                mods.wisdom_recovery
            } else {
                0
            }
    } else {
        let mut factor_num = 100i64;
        let mut factor_den = 100i64;
        if mods.vital_reduction > 0 {
            factor_num *= i64::from(100 - mods.vital_reduction.clamp(0, 100));
            factor_den *= 100;
        }
        if mods.friendship_eligible && mods.friendship_training_vital_reduction > 0 {
            factor_num *= i64::from(100 - mods.friendship_training_vital_reduction.clamp(0, 100));
            factor_den *= 100;
        }
        (i64::from(vital_base) * factor_num / factor_den) as i32
    };

    Ok((Stats { values, skill_pt }, vital_delta))
}

/// 普通训练成功后的羁绊结算：仅本槽参与的支援卡获得羁绊（普通 +7、友人 +4、爱娇 +2）。
pub fn normal_train_bond_gain_for_mask(
    cards: &mut [crate::types::SupportCard; NUM_CARDS],
    mask: u8,
) {
    for (ci, card) in cards.iter_mut().enumerate() {
        if (mask >> ci) & 1 == 0 {
            continue;
        }
        let base = if card.is_tucker() { 4 } else { 7 };
        let bonus = if card.aikyo { 2 } else { 0 };
        card.friendship = (card.friendship + base + bonus).min(100);
    }
}

/// 普通训练成功后的羁绊结算：参与卡普通 +7、友人 +4、爱娇 +2，封顶 100。
pub fn normal_train_bond_gain(cards: &mut [crate::types::SupportCard; NUM_CARDS], stat: usize) {
    let mut mask = 0u8;
    for (ci, card) in cards.iter().enumerate() {
        if data::card_stat_index_for(card) == Some(stat) || card.is_tucker() {
            mask |= 1u8 << ci;
        }
    }
    normal_train_bond_gain_for_mask(cards, mask);
}

/// 岛训后置：全队羁绊（普通卡 +10、塔克 +7，爱娇 +2），封顶 100。
pub fn island_train_bond_gain(cards: &mut [crate::types::SupportCard; 6]) {
    for card in cards.iter_mut() {
        let base = if card.is_tucker() { 7 } else { 10 };
        let bonus = if card.aikyo { 2 } else { 0 };
        card.friendship = (card.friendship + base + bonus).min(100);
    }
}

/// 塔克多条临时得意率逐项连乘（不先相加）：返回合并后的万分比系数。
pub fn combine_tucker_affinity(bps: u32, source: TuckerAffinitySource) -> u32 {
    let bonus = data::tucker_affinity_bonus(source);
    let factor = BPS_ONE + bonus as u32 * 100; // +60 → 1.6 → 16000
    (bps as u64 * factor as u64 / BPS_ONE as u64) as u32
}

/// 检查卡是否为塔克（供外部判定同槽增益）。
pub fn is_tucker(kind: CardKind) -> bool {
    matches!(kind, CardKind::Tucker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Facility;

    #[test]
    fn island_train_caps_at_200() {
        let facilities = [Facility {
            level: 5,
            route: Some(crate::types::Route::Instinct),
        }; 6];
        let ctx = IslandTrainContext {
            outdoor_cards_per_station: [2; 5],
            outdoor_flash: [true; 5],
            outdoor_friend_cards: 5,
            ..Default::default()
        };
        let gain = island_train_gain(&facilities, 3, 1500, &ctx).unwrap();
        for v in gain.values {
            assert!(v <= 200, "单层封顶 100，双层不应超 200，实际 {v}");
        }
        assert!(gain.skill_pt <= 200);
    }

    #[test]
    fn sea_house_type104_is_counted_once() {
        let facilities = [Facility::new(); 6];
        let ctx = IslandTrainContext {
            outdoor_flash: [true, true, false, false, false],
            friend_facilities: 2,
            ..Default::default()
        };
        // 无海之家：不触发 type104（旧的 multi_flash 也不应生效）。
        let base = island_train_gain(&facilities, 0, 0, &ctx).unwrap();
        // 海之家 Lv1 + 2 个友情设施：只加一次 +25%，不是 +50%。
        let house = island_train_gain(&facilities, 1, 0, &ctx).unwrap();
        for i in 0..5 {
            let expected = base.values[i] + base.values[i] * 2500 / 10000;
            assert_eq!(
                house.values[i], expected,
                "第 {i} 维应只计一次 type104(+25%)，base={} house={}",
                base.values[i], house.values[i]
            );
        }
    }

    fn default_deck() -> [crate::types::SupportCard; NUM_CARDS] {
        let kinds = [
            CardKind::Speed,
            CardKind::Stamina,
            CardKind::Power,
            CardKind::Guts,
            CardKind::Wisdom,
            CardKind::Tucker,
        ];
        core::array::from_fn(|i| crate::types::SupportCard {
            kind: kinds[i],
            card_id: 0,
            friendship: 0,
            aikyo: false,
        })
    }

    #[test]
    fn normal_train_uses_verified_base_table() {
        let cards = default_deck();
        let (gain, vital) = normal_train_gain(1, 0, 0, 4, &cards, 0).unwrap();
        // 速度 Lv1 + 速卡/塔克(羁绊<80) + 干劲4：验证主属性与副属性均来自基础表。
        assert_eq!(gain.values[0], 20);
        assert_eq!(gain.skill_pt, 13);
        assert_eq!(vital, -16); // 塔克 type28 体力 -20%
    }

    #[test]
    fn normal_train_bond_gain_only_participants() {
        let mut cards = default_deck();
        normal_train_bond_gain(&mut cards, 0);
        assert_eq!(cards[0].friendship, 7); // 速度卡参加
        assert_eq!(cards[1].friendship, 0); // 耐力卡不参加
        assert_eq!(cards[5].friendship, 4); // 塔克参加（友人 +4）
    }

    #[test]
    fn tucker_affinity_multiplies() {
        // 1.6 × 1.2 = 1.92 → 19200
        let bps = combine_tucker_affinity(BPS_ONE, TuckerAffinitySource::SameSlot);
        let bps = combine_tucker_affinity(bps, TuckerAffinitySource::RepeatEvent);
        assert_eq!(bps, 19_200);
    }

    #[test]
    fn bond_gain_for_all_cards() {
        let mut cards = [crate::types::SupportCard {
            kind: CardKind::Speed,
            card_id: 0,
            friendship: 0,
            aikyo: false,
        }; 6];
        cards[5].kind = CardKind::Tucker;
        island_train_bond_gain(&mut cards);
        assert_eq!(cards[0].friendship, 10);
        assert_eq!(cards[5].friendship, 7);
    }

    #[test]
    fn decimal_exponent_matches_log10_floor() {
        for i in 1..=20_000u32 {
            let a = f64::from(i) * 0.37;
            assert_eq!(decimal_exponent(a), a.log10().floor() as i32, "a={a}");
        }
        assert_eq!(decimal_exponent(0.5), -1);
        assert_eq!(decimal_exponent(1.0), 0);
        assert_eq!(decimal_exponent(1e15), 15);
    }
}
