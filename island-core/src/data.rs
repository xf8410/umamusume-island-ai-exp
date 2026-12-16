//! 无人岛机制数据表与纯查询函数。
//!
//! 所有数值以日服官方数据与实包核对结果为准（见 `docs/mechanism.md`）。
//! 百分比统一用「万分比 bps」表示：`10000 = 100%`、`500 = 5%`。
//! 本模块只含数据映射，不含任何局面状态，可被离线/在线两侧无副作用复用。

use crate::types::{
    CardKind, EvaluationGrade, FacilityKind, LinkCharacter, PhaseBuff, Route, Stats,
    TuckerAffinitySource, GUTS, POWER, SPEED, STAMINA, WISDOM,
};
use crate::{IslandError, IslandResult, NUM_PLANS};

pub mod card;
pub mod hint;
pub mod inherent;
pub mod race;
pub mod rank;
pub mod skill;
pub mod uma;

/// 万分比单位（100%）。
pub const BPS_ONE: u32 = 10_000;

// ---- 五维上限 ----

/// 五维基础属性上限（不含蓝因子突破）。下标同 `SPEED..WISDOM`。
pub const STAT_CAPS: [i32; 5] = [1850, 1700, 1700, 1600, 1300];

/// 取某维属性上限。
pub fn stat_cap(stat: usize) -> IslandResult<i32> {
    STAT_CAPS.get(stat).copied().ok_or(IslandError::Overflow)
}

/// 蓝因子星级 → 初始五维加成（`succession_initial_factor` factor_type=1,value_2=0）。
pub fn blue_factor_attribute_points(stars: u8) -> i32 {
    match stars {
        1 => 5,
        2 => 12,
        3 => 21,
        _ => 0,
    }
}

/// 蓝因子星级 → 五维上限突破（`succession_initial_factor` factor_type=1,value_2=1）。
pub fn blue_factor_limit_points(stars: u8) -> i32 {
    match stars {
        1 => 4,
        2 => 9,
        3 => 16,
        _ => 0,
    }
}

// ---- 建设计划格数与阈值 ----

/// 塔克编成档位：`0`=无塔克，`1`=Lv40 及以下，`2`=Lv41 及以上。
pub type TuckerTier = u8;

/// 每期预算格数（行=期 0..4，列=塔克档 0/1/2）。
const BUDGET_SLOTS: [[usize; 3]; NUM_PLANS] = [
    [3, 3, 4], // 第1期：3/3/3(无/低) 实为 3/3/4
    [3, 4, 5], // 第2期
    [4, 5, 6], // 第3期
    [4, 5, 6], // 第4期
    [6, 7, 8], // 第5期
];

/// 取某期预算格数。
pub fn budget_slots(phase: usize, tier: TuckerTier) -> IslandResult<usize> {
    let row = BUDGET_SLOTS.get(phase).ok_or(IslandError::Overflow)?;
    let col = usize::from(tier);
    row.get(col).copied().ok_or(IslandError::Overflow)
}

/// 每期两级阈值（前半/满额），单位 Pt。行=期，列=塔克档，值=(前半, 满额)。
const THRESHOLDS: [[(u32, u32); 3]; NUM_PLANS] = [
    [(100, 300), (100, 300), (200, 400)],
    [(100, 300), (200, 400), (200, 500)],
    [(200, 400), (200, 500), (300, 600)],
    [(200, 400), (200, 500), (300, 600)],
    [(300, 600), (300, 700), (400, 800)],
];

/// 取某期的前半/满额发展 Pt 阈值。
pub fn thresholds(phase: usize, tier: TuckerTier) -> IslandResult<(u32, u32)> {
    let row = THRESHOLDS.get(phase).ok_or(IslandError::InvalidThreshold)?;
    let col = usize::from(tier);
    row.get(col).copied().ok_or(IslandError::InvalidThreshold)
}

/// 评价会「大好评」判定目标（= 本期满额阈值）。
pub fn great_threshold(phase: usize, tier: TuckerTier) -> IslandResult<u32> {
    thresholds(phase, tier).map(|(_, full)| full)
}

// ---- 设施升级格数与效果 ----

/// 升到目标等级所需格数：`level` 为 `1..=5`。
fn upgrade_slots(level: u8, route: Option<Route>) -> usize {
    match route {
        None => match level {
            1 | 2 => 1,
            _ => 1,
        },
        Some(Route::Instinct) => match level {
            1 => 1,
            2 => 1,
            3 => 2,
            4 => 2,
            5 => 3,
            _ => 0,
        },
        Some(Route::Proficiency) => match level {
            1 => 1,
            2 => 1,
            3 => 1,
            4 => 1,
            5 => 2,
            _ => 0,
        },
    }
}

/// 设施从 `0` 升到 `level` 的累计格数。
pub fn facility_total_slots(kind: FacilityKind, level: u8, route: Option<Route>) -> usize {
    if kind == FacilityKind::SeaHouse {
        // 海之家：Lv1=2, Lv2=3, Lv3=3（累计）。
        return match level {
            0 => 0,
            1 => 2,
            2 => 5,
            _ => 8,
        };
    }
    let r = if level >= 3 { route } else { None };
    (1..=level).map(|lv| upgrade_slots(lv, r)).sum()
}

/// 单个设施在某等级/路线下的效果快照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FacilityEffect {
    /// 主属性静态加成。
    pub main_attr: i32,
    /// 副属性静态加成。
    pub sub_attr: i32,
    /// 技能 Pt 静态加成。
    pub sp: i32,
    /// 岛训训练效果（万分比）。
    pub island_train_bps: u32,
    /// 岛合宿·速度训练效果（万分比）。
    pub camp_speed_bps: u32,
    /// 岛合宿·其余四项训练效果（万分比）。
    pub camp_other_bps: u32,
    /// 平时对应卡得意率。
    pub normal_affinity: i32,
    /// 岛合宿对应卡得意率。
    pub camp_affinity: i32,
}

/// 五项训练设施的效果查询。
pub fn facility_effect(level: u8, route: Option<Route>) -> IslandResult<FacilityEffect> {
    if level > 5 {
        return Err(IslandError::InvalidFacilityLevel(level));
    }
    let r = if level >= 3 { route } else { None };
    let e = match (level, r) {
        (0, _) => FacilityEffect::default(),
        (1, _) => FacilityEffect {
            main_attr: 1,
            island_train_bps: 0,
            camp_speed_bps: 500,
            camp_other_bps: 1000,
            ..Default::default()
        },
        (2, _) => FacilityEffect {
            main_attr: 2,
            island_train_bps: 500,
            camp_speed_bps: 1000,
            camp_other_bps: 2000,
            ..Default::default()
        },
        (3, Some(Route::Instinct)) | (3, None) => FacilityEffect {
            main_attr: 3,
            sp: 1,
            island_train_bps: 1000,
            camp_speed_bps: 2000,
            camp_other_bps: 3000,
            normal_affinity: 20,
            camp_affinity: 60,
            ..Default::default()
        },
        (4, Some(Route::Instinct)) | (4, None) => FacilityEffect {
            main_attr: 5,
            sp: 1,
            island_train_bps: 1500,
            camp_speed_bps: 3000,
            camp_other_bps: 4000,
            normal_affinity: 50,
            camp_affinity: 80,
            ..Default::default()
        },
        (5, Some(Route::Instinct)) | (5, None) => FacilityEffect {
            main_attr: 7,
            sub_attr: 1,
            sp: 2,
            island_train_bps: 2500,
            camp_speed_bps: 5000,
            camp_other_bps: 6000,
            normal_affinity: 80,
            camp_affinity: 100,
        },
        (3, Some(Route::Proficiency)) => FacilityEffect {
            main_attr: 2,
            island_train_bps: 500,
            camp_speed_bps: 1000,
            camp_other_bps: 2000,
            camp_affinity: 20,
            ..Default::default()
        },
        (4, Some(Route::Proficiency)) => FacilityEffect {
            main_attr: 2,
            sp: 1,
            island_train_bps: 1000,
            camp_speed_bps: 1500,
            camp_other_bps: 2500,
            camp_affinity: 30,
            ..Default::default()
        },
        (5, Some(Route::Proficiency)) => FacilityEffect {
            main_attr: 3,
            sub_attr: 1,
            sp: 1,
            island_train_bps: 1500,
            camp_speed_bps: 2500,
            camp_other_bps: 3000,
            camp_affinity: 50,
            ..Default::default()
        },
        _ => FacilityEffect::default(),
    };
    Ok(e)
}

/// 海之家效果查询。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeaHouseEffect {
    /// 全员技能 Pt 加成。
    pub sp: i32,
    /// 岛训全属性训练效果（万分比）。
    pub island_all_bps: u32,
    /// 支援卡出现率提升（百分比绝对值，如 10=+10）。
    pub card_rate: i32,
    /// 平时全员 Hint 发生率加成（万分比）。
    pub hint_bps: u32,
    /// 非目标赛的发展 Pt 额外倍率（百分比，Lv3 = 200 表示 ×3）。
    pub non_target_race_percent: i32,
}

/// 查询海之家某等级效果。
pub fn sea_house_effect(level: u8) -> IslandResult<SeaHouseEffect> {
    if level > 3 {
        return Err(IslandError::InvalidFacilityLevel(level));
    }
    let e = match level {
        0 => SeaHouseEffect::default(),
        1 => SeaHouseEffect {
            sp: 1,
            island_all_bps: 500,
            card_rate: 10,
            ..Default::default()
        },
        2 => SeaHouseEffect {
            sp: 1,
            island_all_bps: 1000,
            card_rate: 10,
            hint_bps: 10_000,
            ..Default::default()
        },
        3 => SeaHouseEffect {
            sp: 1,
            island_all_bps: 1500,
            card_rate: 20,
            hint_bps: 20_000,
            non_target_race_percent: 200,
        },
        _ => SeaHouseEffect::default(),
    };
    Ok(e)
}

/// 海之家 type104 岛训全属性加成（万分比）——多设施同时闪彩的唯一口径。
///
/// master `single_mode_11_facility_effect`：海之家（facility 106）Lv1..3 均有
/// `type=104, condition=0, target=友情设施数`，值为 25/65/70/75/80%
/// （2/3/4/5/6 个友情设施）。未建海之家（Lv0）时该加成为 0。
///
/// 注意：这是单一机制，不得再与旧的「多设施闪彩」表重复叠加；旧实现
/// `multi_flash_bonus_bps` 是同一数值表的重复建模，已删除。
pub fn sea_house_type104_bps(level: u8, friend_facilities: u8) -> u32 {
    if level == 0 {
        return 0;
    }
    match friend_facilities {
        2 => 2_500,
        3 => 6_500,
        4 => 7_000,
        5 => 7_500,
        6 => 8_000,
        _ => 0,
    }
}

/// 某设施格对某属性的折算系数（万分比）。
/// 行=设施（0..4 训练设施，5=海之家），列=属性（0..4 五维，5=技能Pt）。
const STATION_COEFF: [[u32; 6]; 6] = [
    [6000, 0, 4000, 0, 0, 5000],          // 速度设施
    [0, 5000, 0, 3000, 0, 7000],          // 耐力设施
    [0, 3000, 6000, 0, 0, 7000],          // 力量设施
    [3000, 0, 3000, 5000, 0, 7000],       // 根性设施
    [4500, 0, 0, 0, 10_000, 7000],        // 智力设施
    [2000, 1500, 2000, 1500, 1500, 7000], // 海之家
];

/// 查询某设施位对某属性（技能 Pt 用下标 5）的折算系数（万分比）。
pub fn station_coeff_bps(station: FacilityKind, stat: usize) -> IslandResult<u32> {
    let row = STATION_COEFF
        .get(station.index())
        .ok_or(IslandError::Overflow)?;
    row.get(stat).copied().ok_or(IslandError::Overflow)
}

/// 设施的副属性下标（速→力、耐→根、力→耐、根→力、智→速；海之家无）。
pub fn sub_stat_index(kind: FacilityKind) -> Option<usize> {
    match kind {
        FacilityKind::Speed => Some(POWER),
        FacilityKind::Stamina => Some(GUTS),
        FacilityKind::Power => Some(STAMINA),
        FacilityKind::Guts => Some(POWER),
        FacilityKind::Wisdom => Some(SPEED),
        FacilityKind::SeaHouse => None,
    }
}

// ---- 发展 Pt 公式 ----

/// 人数倍率（万分比）：`1 + 0.05×屋外支援卡 + 0.01×海之家支援卡 + 0.02×屋外PJ`。
pub fn headcount_multiplier_bps(outdoor_cards: i32, house_cards: i32, outdoor_pj: i32) -> u32 {
    let bps = BPS_ONE as i64
        + 500_i64 * i64::from(outdoor_cards)
        + 100_i64 * i64::from(house_cards)
        + 200_i64 * i64::from(outdoor_pj);
    u32::try_from(bps.max(0)).unwrap_or(u32::MAX)
}

/// 普通训练 / 岛合宿训练的发展 Pt：
/// `(60 + 6×参与人数) × (100 + 加成% + 友情20) / 100`，向下取整。
pub fn devpt_training(participants: i32, buff_bps: u32, friendship: bool) -> i32 {
    let bonus = 20_i32;
    let factor = 100_i32 + (buff_bps / 100) as i32 + if friendship { bonus } else { 0 };
    let numerator = (60 + 6 * participants) * factor;
    numerator / 100
}

/// 岛训练的发展 Pt：
/// `(60 + 3×参与总人数) × (100 + 加成% + 屋外友情20) / 100`。
pub fn devpt_island_train(total_people: i32, buff_bps: u32, outdoor_friendship: bool) -> i32 {
    let bonus = if outdoor_friendship { 20_i32 } else { 0 };
    let factor = 100_i32 + (buff_bps / 100) as i32 + bonus;
    (60 + 3 * total_people) * factor / 100
}

/// 比赛的发展 Pt（实包证据：`20×(100+评审加成%)/100`，目标赛另 +40；
/// 海之家 Lv3 时非目标赛改为再乘 `(100+200)/100`）。
pub fn devpt_race(target: bool, non_target_percent: i32, buff_bps: u32) -> i32 {
    let base = 20 * (100 + buff_bps as i32 / 100) / 100;
    if target {
        base + 40
    } else {
        base * (100 + non_target_percent) / 100
    }
}

// ---- 1200 分段换算与属性上限 ----

/// 单层属性增量的 1200 分段换算（实包口径）：
/// 到 1200 为止的部分 1:1；超过 1200 的正剩余量除以 2 向下取整，至少保留 1 点。
pub fn convert_gain_1200(current: i32, raw: i32) -> i32 {
    if raw <= 0 {
        return 0;
    }
    let room = (1200 - current).max(0);
    let part1 = raw.min(room);
    let rest = raw - part1;
    if rest > 0 {
        part1 + (rest / 2).max(1)
    } else {
        part1
    }
}

/// 把一次原始属性增量应用到当前值：先 1200 换算，再按属性上限截断，返回实际增量。
pub fn apply_stat_gain(current: i32, raw: i32, cap: i32) -> i32 {
    let gained = convert_gain_1200(current, raw);
    ((current + gained).min(cap) - current).max(0)
}

// ---- 普通训练基础值与失败率（master 实包口径） ----

/// 普通训练基础值 `[速度, 耐力, 力量, 根性, 智力]`，下标 = 训练项目(0..4)、等级(1..5)。
///
/// 来源：master `single_mode_training_effect`(scenario 11, Lv1) + UmaAiSharp 实包反推的
/// 高等级候选（`jp-ordinary-training-base-inference-v1`；含对移交包表格的显式反例修正）。
pub const ORDINARY_TRAIN_BASE: [[[i32; 5]; 5]; 5] = [
    // 速度训练（command 101）
    [
        [12, 0, 1, 0, 0],
        [13, 0, 1, 0, 0],
        [14, 0, 1, 0, 0],
        [15, 0, 2, 0, 0],
        [16, 0, 3, 0, 0],
    ],
    // 耐力训练（command 105）
    [
        [0, 9, 0, 5, 0],
        [0, 10, 0, 5, 0],
        [0, 11, 0, 5, 0],
        [0, 12, 0, 6, 0],
        [0, 13, 0, 7, 0],
    ],
    // 力量训练（command 102）
    [
        [0, 3, 11, 0, 0],
        [0, 3, 12, 0, 0],
        [0, 4, 13, 0, 0],
        [0, 4, 14, 0, 0],
        [0, 5, 15, 0, 0],
    ],
    // 根性训练（command 103）
    [
        [2, 0, 2, 10, 0],
        [2, 0, 2, 11, 0],
        [2, 0, 2, 12, 0],
        [3, 0, 2, 13, 0],
        [3, 0, 3, 14, 0],
    ],
    // 智力训练（command 106）
    [
        [5, 0, 0, 0, 8],
        [5, 0, 0, 0, 9],
        [5, 0, 0, 0, 10],
        [6, 0, 0, 0, 11],
        [7, 0, 0, 0, 12],
    ],
];

/// 普通训练基础体力变化（回正为回复）。
pub const ORDINARY_TRAIN_VITAL: [[i32; 5]; 5] = [
    [-20, -21, -22, -24, -25], // 速度
    [-20, -21, -22, -24, -26], // 耐力
    [-20, -21, -22, -24, -26], // 力量
    [-20, -21, -22, -24, -26], // 根性
    [5, 5, 5, 5, 5],           // 智力
];

/// 普通训练固定技能 Pt 基础值。
pub const ORDINARY_TRAIN_SKILL_PT: i32 = 6;

/// 取普通训练基础值：返回（五维基础增益、体力变化、技能 Pt）。
pub fn ordinary_train_base(stat: usize, level: u8) -> IslandResult<([i32; 5], i32, i32)> {
    let s = ORDINARY_TRAIN_BASE.get(stat).ok_or(IslandError::Overflow)?;
    let idx = usize::from(level.clamp(1, 5) - 1);
    let vals = *s.get(idx).ok_or(IslandError::Overflow)?;
    let vital = *ORDINARY_TRAIN_VITAL
        .get(stat)
        .and_then(|r| r.get(idx))
        .ok_or(IslandError::Overflow)?;
    Ok((vals, vital, ORDINARY_TRAIN_SKILL_PT))
}

/// 训练失败率系数 k（master `single_mode_training.failure_rate`）。
/// 行 = 训练项目（速/耐/力/根/智），列 = 等级 1..5。
/// 合宿训练使用同级 5 的系数（master 3601..3605 的 `failure_rate` 与 Lv5 相同）。
pub const FAILURE_RATE_K: [[u32; 5]; 5] = [
    [520, 524, 528, 532, 536], // 速度 101
    [507, 511, 515, 519, 523], // 耐力 105
    [516, 520, 524, 528, 532], // 力量 102
    [532, 536, 540, 544, 548], // 根性 103
    [320, 321, 322, 323, 324], // 智力 106
];

/// 计算训练失败率显示值（百分比 0..100，`jp-failure-preview-v2`）。
///
/// `k` 为 master 系数，`vital` 为当前体力：
/// `v*10 < k` 时 `base = (100-v)*(k-10v)/40`（上限 99），否则 0；
/// 再乘各支援卡的失败率减免（本函数不接收减免，按无减免处理），向上取整后限幅。
pub fn failure_rate_percent(k: u32, vital: i32) -> i32 {
    let v = vital.max(0);
    let numerator = if (v as i64) * 10 < i64::from(k) {
        let num = (100 - v) as i64 * (i64::from(k) - 10 * v as i64);
        num.clamp(0, 99 * 400)
    } else {
        0
    };
    let rate = (numerator + 400 - 1) / 400;
    (rate as i32).clamp(0, 100)
}

/// 按训练项目与等级查失败率显示值（合宿用 Lv5 系数；岛训恒 0）。
pub fn failure_rate_percent_for(stat: usize, level: u8, vital: i32) -> IslandResult<i32> {
    let k = failure_rate_k(stat, level)?;
    Ok(failure_rate_percent(k, vital))
}

/// 取 master `single_mode_training.failure_rate` 系数 k。
pub fn failure_rate_k(stat: usize, level: u8) -> IslandResult<u32> {
    let row = FAILURE_RATE_K.get(stat).ok_or(IslandError::Overflow)?;
    let idx = usize::from(level.clamp(1, 5) - 1);
    row.get(idx).copied().ok_or(IslandError::Overflow)
}

/// 失败率显示值（含支援卡失败率降低减免，`jp-failure-preview-v2` 完整公式）。
///
/// `reductions` 为每张参与卡各自的降低百分点（type27），逐项相乘后向上取整。
pub fn failure_rate_percent_with_reductions(k: u32, vital: i32, reductions: &[i32]) -> i32 {
    let v = vital.max(0);
    let mut num: i64 = if (v as i64) * 10 < i64::from(k) {
        ((100 - v) as i64 * (i64::from(k) - 10 * v as i64)).clamp(0, 99 * 400)
    } else {
        0
    };
    let mut den: i64 = 400;
    for &r in reductions {
        if r > 0 {
            num *= (100 - r.clamp(0, 100)) as i64;
            den *= 100;
        }
    }
    let rate = (num + den - 1) / den;
    (rate as i32).clamp(0, 100)
}

// ---- 支援卡模板（CDN 全量，默认代表卡组） ----

pub use card::SupportCardTemplate as CardTemplate;

/// 按 `card_id` 查 CDN 支援卡模板（572 张全量）。
pub fn card_template_by_id(card_id: u32) -> Option<&'static CardTemplate> {
    card::card(card_id)
}

/// 取某类支援卡的默认代表卡模板。
pub fn card_template(kind: CardKind) -> &'static CardTemplate {
    card::default_card(kind)
}

/// 取指定支援卡状态的模板：优先按 `card.card_id` 查 CDN 全量表，
/// `card_id == 0` 时回退到 `kind` 对应的默认代表卡（测试兼容）。
pub fn card_template_for(card: &crate::types::SupportCard) -> &'static CardTemplate {
    if card.card_id != 0 {
        if let Some(tpl) = card::card(card.card_id) {
            return tpl;
        }
    }
    card::default_card(card.kind)
}

/// 支援卡模板的得意训练槽（`None` 表示友人/团队等非普通训练卡）。
pub fn card_template_stat_index(tpl: &CardTemplate) -> Option<usize> {
    match tpl.card_type {
        0 => Some(SPEED),
        1 => Some(STAMINA),
        2 => Some(POWER),
        3 => Some(GUTS),
        4 => Some(WISDOM),
        _ => None,
    }
}

/// 支援卡模板对应的种类标签（友人/团队归入 `CardKind::Tucker` 占位，
/// 实际是否塔克由 `SupportCard::is_tucker` 按 `card_id` 判定）。
pub fn card_kind_for_template(tpl: &CardTemplate) -> CardKind {
    match tpl.card_type {
        0 => CardKind::Speed,
        1 => CardKind::Stamina,
        2 => CardKind::Power,
        3 => CardKind::Guts,
        4 => CardKind::Wisdom,
        _ => CardKind::Tucker,
    }
}

/// 指定支援卡状态的得意训练槽。
pub fn card_stat_index_for(card: &crate::types::SupportCard) -> Option<usize> {
    if card.card_id != 0 {
        if let Some(tpl) = card::card(card.card_id) {
            return card_template_stat_index(tpl);
        }
    }
    card_stat_index(card.kind)
}

// ---- 岛训练固定基础值 ----

/// 岛训练固定基础值：速 8 / 耐 6 / 力 4 / 根 4 / 智 10 / 技能Pt 7。
pub const ISLAND_TRAIN_BASE: [i32; 6] = [8, 6, 4, 4, 10, 7];

/// 岛训练某维固定基础值。
pub fn island_train_base(stat: usize) -> IslandResult<i32> {
    ISLAND_TRAIN_BASE
        .get(stat)
        .copied()
        .ok_or(IslandError::Overflow)
}

// ---- 岛合宿基础值与体力 ----

/// 岛合宿训练基础值。返回（未建设施 `[速,耐,力,根,智,SP]`、已建设施、体力变化）。
pub fn camp_base(kind: FacilityKind) -> IslandResult<([i32; 6], [i32; 6], i32)> {
    let v = match kind {
        FacilityKind::Speed => ([14, 0, 1, 0, 0, 8], [14, 1, 1, 1, 1, 8], -15),
        FacilityKind::Stamina => ([0, 14, 0, 5, 0, 16], [2, 14, 2, 5, 2, 16], -15),
        FacilityKind::Power => ([0, 5, 14, 0, 0, 16], [2, 5, 14, 2, 2, 16], -15),
        FacilityKind::Guts => ([5, 0, 4, 14, 0, 16], [5, 2, 4, 14, 2, 16], -15),
        FacilityKind::Wisdom => ([7, 0, 0, 0, 12, 16], [7, 2, 2, 2, 12, 16], 5),
        FacilityKind::SeaHouse => return Err(IslandError::Overflow),
    };
    Ok(v)
}

// ---- 塔克临时得意率与外出 ----

/// 塔克临时得意率增益绝对值（非万分比）。
pub fn tucker_affinity_bonus(source: TuckerAffinitySource) -> i32 {
    match source {
        TuckerAffinitySource::SameSlot | TuckerAffinitySource::IslandTrainPresent => 60,
        TuckerAffinitySource::RepeatEvent => 20,
        TuckerAffinitySource::Outing(1) | TuckerAffinitySource::Outing(2) => 20,
        TuckerAffinitySource::Outing(3) => 30,
        TuckerAffinitySource::Outing(4) => 20,
        TuckerAffinitySource::Outing(5) => 120,
        TuckerAffinitySource::Outing(_) => 0,
    }
}

/// 塔克外出（第 8–60 回合）选上项的发展 Pt 加值（Lv50 满破）。
pub const TUCKER_OUTING_DEVPT: i32 = 80;

/// 塔克外出（第 8–60 回合）选上项的技能 Pt 加值（Lv50 满破）。
pub const TUCKER_OUTING_SKILL_PT: i32 = 3;

/// 塔克 5 段外出的资源奖励分量（`n` 为 1..=5 段）。
///
/// 权威来源：UmaAiSharp `PioneerScenario.HomeActions.cs::FriendOuting` +
/// `TuckerEventSettlement.cs`（支援 30257 / 突破4 / 经验118185 实包核验）。
/// `scaling`（type25 recovery / type26 resource 加成）在本仓代表卡组为 0，
/// 故取未缩放基础值。字段：回体、体力上限增量、五维增益 `[速,耐,力,根,智]`。
pub struct TuckerOutingReward {
    pub recovery: i32,
    pub max_vital: i32,
    pub stats: [i32; 5],
}

/// 取塔克第 `n` 段外出的奖励分量（1..=5；越界返回第 1 段）。
///
/// 分段对应权威 `step = n-1`：回体 20/20/50/25/30；第 1 段体力上限 +4；
/// 属性 step0=耐+35、step1=速+30、step3=耐+15/根+15、step4=力+30。
pub fn tucker_outing_reward(n: u8) -> TuckerOutingReward {
    let step = if n == 0 { 0 } else { (n - 1).min(4) };
    let (recovery, max_vital, stats) = match step {
        0 => (20, 4, [0, 35, 0, 0, 0]),
        1 => (20, 0, [30, 0, 0, 0, 0]),
        2 => (50, 0, [0, 0, 0, 0, 0]),
        3 => (25, 0, [0, 15, 0, 15, 0]),
        _ => (30, 0, [0, 0, 30, 0, 0]),
    };
    TuckerOutingReward {
        recovery,
        max_vital,
        stats,
    }
}

/// 塔克外出羁绊增量（每次 +5，持有「爱娇」再 +2）。
pub const TUCKER_OUTING_BOND: i32 = 5;

/// 塔克首次同训奖励（`ApplyFirstFriendTraining`，实包核验）。
/// 体力上限 +4、羁绊 +10、速/耐/力各 +5、干劲 +1。
pub const TUCKER_FIRST_MEET_MAX_VITAL: i32 = 4;
pub const TUCKER_FIRST_MEET_BOND: i32 = 10;
pub const TUCKER_FIRST_MEET_STAT: i32 = 5;

// ---- 剧本链接角色技能 Hint（资深 9 月固定事件）----

/// 资深 9 月固定事件的回合索引（人类回合号第 65 回合 = 索引 64，本仓约定索引=回合号-1，
/// 与 +2 岛训券事件 `advance_stage` 中 `turn==64` 一致；机制说明 §7.2/§9）。
///
/// 数据来源：CDN `single_mode_special_chara`(scenario_id=11) 六名角色、
/// `text_data` cat=6 角色名、cat=47 技能名索引、`skill_data` 技能 id/rarity 逐项验证
/// （见 `docs/evidence-cdn-20261215/README.md` §4.3）。
pub const LINK_SKILL_GRANT_TURN: usize = 64;

/// 一名链接角色的赠送技能记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkCharacterSkill {
    /// 角色 chara_id（CDN `single_mode_special_chara` scenario_id=11）。
    pub chara_id: u32,
    /// 对应 `LinkCharacter` 枚举下标（0..5，顺序同枚举声明）。
    pub link_index: usize,
    /// 赠送技能的 `skill_data.id`。
    pub skill_id: u32,
    /// 技能 rarity（CDN `skill_data.rarity`）。
    pub rarity: u8,
    /// 技能名（CDN `text_data` cat=47）。
    pub skill_name: &'static str,
}

/// 六名链接角色的赠送技能表（顺序同 `LinkCharacter` 枚举）。
///
/// chara_id：1021 玉藻十字 / 1027 目白莱恩 / 1031 艾尼斯风神 /
/// 1040 黄金城市 / 1069 樱花千代王 / 9049 塔克·布莱恩。
pub const LINK_CHARACTER_SKILLS: [LinkCharacterSkill; 6] = [
    LinkCharacterSkill {
        chara_id: 1021,
        link_index: 0,
        skill_id: 201611,
        rarity: 1,
        skill_name: "尻尾上がり",
    },
    LinkCharacterSkill {
        chara_id: 1027,
        link_index: 1,
        skill_id: 202452,
        rarity: 1,
        skill_name: "キレる脚",
    },
    LinkCharacterSkill {
        chara_id: 1031,
        link_index: 2,
        skill_id: 203112,
        rarity: 1,
        skill_name: "正面突破",
    },
    LinkCharacterSkill {
        chara_id: 1040,
        link_index: 3,
        skill_id: 202662,
        rarity: 1,
        skill_name: "込み上げる熱",
    },
    LinkCharacterSkill {
        chara_id: 1069,
        link_index: 4,
        skill_id: 203222,
        rarity: 1,
        skill_name: "アグレッシブ",
    },
    LinkCharacterSkill {
        chara_id: 9049,
        link_index: 5,
        skill_id: 200461,
        rarity: 2,
        skill_name: "アガッてきた！",
    },
];

/// 按 `LinkCharacter` 枚举下标取赠送技能记录。
pub fn link_character_skill(link_index: usize) -> Option<LinkCharacterSkill> {
    LINK_CHARACTER_SKILLS.get(link_index).copied()
}

/// 按 chara_id 反查赠送技能记录。
pub fn link_character_skill_by_chara(chara_id: u32) -> Option<LinkCharacterSkill> {
    LINK_CHARACTER_SKILLS
        .iter()
        .copied()
        .find(|s| s.chara_id == chara_id)
}

// ---- 评价会奖励与持续增益 ----

/// 单次评价会奖励。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvaluationReward {
    /// 全属性加成。
    pub all_stats: i32,
    /// 技能 Pt 加成。
    pub skill_pt: i32,
    /// 理事长羁绊加成。
    pub chairman_bond: i32,
    /// 全普通训练等级提升。
    pub train_level_up: i32,
    /// PJ 成员增加。
    pub pj_add: i32,
    /// 一次性专属技能说明。
    pub skill: &'static str,
}

/// 查询某期/档位的评价会奖励。
pub fn evaluation_reward(phase: usize, grade: EvaluationGrade) -> IslandResult<EvaluationReward> {
    let great = grade.is_great();
    let r = match (phase, great) {
        (0, true) => EvaluationReward {
            all_stats: 10,
            skill_pt: 60,
            chairman_bond: 5,
            ..Default::default()
        },
        (0, false) => EvaluationReward {
            all_stats: 5,
            skill_pt: 30,
            ..Default::default()
        },
        (1, true) => EvaluationReward {
            all_stats: 15,
            skill_pt: 120,
            chairman_bond: 5,
            train_level_up: 1,
            pj_add: 3,
            ..Default::default()
        },
        (1, false) => EvaluationReward {
            all_stats: 10,
            skill_pt: 60,
            ..Default::default()
        },
        (2, true) => EvaluationReward {
            all_stats: 20,
            skill_pt: 150,
            chairman_bond: 5,
            ..Default::default()
        },
        (2, false) => EvaluationReward {
            all_stats: 15,
            skill_pt: 75,
            ..Default::default()
        },
        (3, true) => EvaluationReward {
            all_stats: 25,
            skill_pt: 200,
            chairman_bond: 5,
            train_level_up: 1,
            pj_add: 3,
            ..Default::default()
        },
        (3, false) => EvaluationReward {
            all_stats: 20,
            skill_pt: 100,
            ..Default::default()
        },
        (4, true) => EvaluationReward {
            all_stats: 35,
            skill_pt: 300,
            chairman_bond: 5,
            skill: "全身全灵Lv1",
            ..Default::default()
        },
        (4, false) => EvaluationReward {
            all_stats: 25,
            skill_pt: 150,
            skill: "末脚Lv2",
            ..Default::default()
        },
        _ => return Err(IslandError::Overflow),
    };
    Ok(r)
}

/// 大好评溢出回体：每 `per_pt` Pt 回 1 体，上限 `cap`。
pub fn overflow_recovery(phase: usize, excess_pt: i32) -> (i32, i32, i32) {
    let (per_pt, cap) = match phase {
        0 | 1 => (10, 20),
        2 | 3 => (10, 25),
        _ => (8, 30),
    };
    let gain = (excess_pt / per_pt).min(cap).max(0);
    (per_pt, cap, gain)
}

/// 评价会后的持续增益。
pub fn phase_buff(phase: usize, grade: EvaluationGrade) -> IslandResult<PhaseBuff> {
    let great = grade.is_great();
    let (u, h, d) = match (phase, great) {
        (0, true) => (1000, 2000, 500),
        (0, false) => (500, 1500, 300),
        (1, true) => (2000, 4000, 1000),
        (1, false) => (1000, 2500, 500),
        (2, true) => (3000, 6000, 1000),
        (2, false) => (2000, 4500, 500),
        (3, true) => (4500, 8000, 1500),
        (3, false) => (3000, 6000, 1000),
        (4, true) => (6000, 12_000, 0),
        (4, false) => (4500, 8000, 0),
        _ => return Err(IslandError::Overflow),
    };
    Ok(PhaseBuff {
        train_upper_bps: u,
        hint_rate_bps: h,
        devpt_bps: d,
    })
}

// ---- 链接角色技能与结局 ----

/// 链接角色在资深 9 月赠送的技能名。
pub fn link_skill(character: LinkCharacter) -> &'static str {
    match character {
        LinkCharacter::TamamoCross => "尻尾上がり",
        LinkCharacter::MejiroRyan => "キレる脚",
        LinkCharacter::AgnesTachyon => "正面突破",
        LinkCharacter::GoldCity => "込み上げる熱",
        LinkCharacter::SakuraChiyonoO => "アグレッシブ",
        LinkCharacter::Tucker => "アガッてきた！",
    }
}

/// 剧本结局奖励：`(全属性, 技能Pt, 技能说明)`。
pub fn ending_bonus(all_great: bool) -> (i32, i32, &'static str) {
    if all_great {
        (55, 540, "金技能·本能の懸け橋 Lv1")
    } else {
        (45, 420, "白技能·あるがままに Lv3")
    }
}

/// 支援卡得意位属性下标（`None` 表示友人卡/塔克）。
pub fn card_stat_index(kind: CardKind) -> Option<usize> {
    match kind {
        CardKind::Speed => Some(SPEED),
        CardKind::Stamina => Some(STAMINA),
        CardKind::Power => Some(POWER),
        CardKind::Guts => Some(GUTS),
        CardKind::Wisdom => Some(WISDOM),
        CardKind::Tucker => None,
    }
}

/// 构造一份以全 0 起始的五维属性。
pub fn zero_stats() -> Stats {
    Stats::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_character_skills_match_cdn() {
        // CDN scenario_id=11 六名链接角色 → skill_data.id，逐项验证。
        assert_eq!(LINK_CHARACTER_SKILLS.len(), 6);
        assert_eq!(LINK_CHARACTER_SKILLS[0].skill_id, 201611); // 玉藻十字 尻尾上がり
        assert_eq!(LINK_CHARACTER_SKILLS[1].skill_id, 202452); // 目白莱恩 キレる脚
        assert_eq!(LINK_CHARACTER_SKILLS[2].skill_id, 203112); // 艾尼斯风神 正面突破
        assert_eq!(LINK_CHARACTER_SKILLS[3].skill_id, 202662); // 黄金城市 込み上げる熱
        assert_eq!(LINK_CHARACTER_SKILLS[4].skill_id, 203222); // 樱花千代王 アグレッシブ
        assert_eq!(LINK_CHARACTER_SKILLS[5].skill_id, 200461); // 塔克 アガッてきた！
                                                               // 反查与下标一致。
        for (i, s) in LINK_CHARACTER_SKILLS.iter().enumerate() {
            assert_eq!(link_character_skill(i), Some(*s));
            assert_eq!(link_character_skill_by_chara(s.chara_id), Some(*s));
            assert_eq!(s.link_index, i);
        }
        assert!(link_character_skill(6).is_none());
        assert_eq!(LINK_SKILL_GRANT_TURN, 64); // 第 65 回合 = 索引 64
    }

    #[test]
    fn tucker_outing_rewards_match_package() {
        // 权威 FriendOuting + TuckerEventSettlement（step = n-1）。
        let r1 = tucker_outing_reward(1);
        assert_eq!(r1.recovery, 20);
        assert_eq!(r1.max_vital, 4); // 第1段体力上限 +4
        assert_eq!(r1.stats, [0, 35, 0, 0, 0]); // 耐 +35
        let r3 = tucker_outing_reward(3);
        assert_eq!(r3.recovery, 50); // step2 回体 50
        let r4 = tucker_outing_reward(4);
        assert_eq!(r4.stats, [0, 15, 0, 15, 0]); // 耐+15/根+15
        let r5 = tucker_outing_reward(5);
        assert_eq!(r5.recovery, 30);
        assert_eq!(r5.stats, [0, 0, 30, 0, 0]); // 力 +30
    }

    #[test]
    fn budget_slots_match_spec() {
        assert_eq!(budget_slots(0, 0).unwrap(), 3);
        assert_eq!(budget_slots(0, 2).unwrap(), 4);
        assert_eq!(budget_slots(4, 2).unwrap(), 8);
        let total: usize = (0..5).map(|p| budget_slots(p, 0).unwrap()).sum();
        assert_eq!(total, 20);
        let total2: usize = (0..5).map(|p| budget_slots(p, 2).unwrap()).sum();
        assert_eq!(total2, 29);
    }

    #[test]
    fn facility_total_slots_spec() {
        assert_eq!(
            facility_total_slots(FacilityKind::Speed, 5, Some(Route::Instinct)),
            9
        );
        assert_eq!(
            facility_total_slots(FacilityKind::Speed, 5, Some(Route::Proficiency)),
            6
        );
        assert_eq!(facility_total_slots(FacilityKind::SeaHouse, 3, None), 8);
    }

    #[test]
    fn facility_effect_lv5_instinct() {
        let e = facility_effect(5, Some(Route::Instinct)).unwrap();
        assert_eq!(e.main_attr, 7);
        assert_eq!(e.sub_attr, 1);
        assert_eq!(e.sp, 2);
        assert_eq!(e.island_train_bps, 2500);
        assert_eq!(e.camp_speed_bps, 5000);
    }

    #[test]
    fn facility_effect_lv5_proficiency_hint() {
        let e = facility_effect(5, Some(Route::Proficiency)).unwrap();
        assert_eq!(e.camp_affinity, 50);
        assert_eq!(e.island_train_bps, 1500);
    }

    #[test]
    fn thresholds_spec() {
        assert_eq!(thresholds(0, 0).unwrap(), (100, 300));
        assert_eq!(thresholds(4, 2).unwrap(), (400, 800));
        assert_eq!(great_threshold(1, 1).unwrap(), 400);
    }

    #[test]
    fn sea_house_type104_spec() {
        assert_eq!(sea_house_type104_bps(0, 5), 0);
        assert_eq!(sea_house_type104_bps(2, 1), 0);
        assert_eq!(sea_house_type104_bps(2, 2), 2_500);
        assert_eq!(sea_house_type104_bps(2, 3), 6_500);
        assert_eq!(sea_house_type104_bps(3, 4), 7_000);
        assert_eq!(sea_house_type104_bps(3, 5), 7_500);
        assert_eq!(sea_house_type104_bps(3, 6), 8_000);
    }

    #[test]
    fn headcount_multiplier_spec() {
        // 1 + 0.05*2 + 0.01*1 + 0.02*3 = 1.17
        assert_eq!(headcount_multiplier_bps(2, 1, 3), 11_700);
    }

    #[test]
    fn devpt_training_spec() {
        // (60 + 6*4) * (100 + 0 + 20) / 100 = 84 * 120 / 100 = 100
        assert_eq!(devpt_training(4, 0, true), 100);
    }

    #[test]
    fn devpt_race_spec() {
        assert_eq!(devpt_race(true, 0, 0), 60);
        assert_eq!(devpt_race(false, 0, 0), 20);
        // 海之家 Lv3：非目标赛 ×3。
        assert_eq!(devpt_race(false, 200, 0), 60);
    }

    #[test]
    fn ordinary_train_base_matches_master_lv1() {
        // master single_mode_training_effect(scenario 11) Lv1 逐项核对。
        let (v, vital, sp) = ordinary_train_base(0, 1).unwrap();
        assert_eq!(v, [12, 0, 1, 0, 0]);
        assert_eq!(vital, -20);
        assert_eq!(sp, 6);
        let (v, vital, _) = ordinary_train_base(4, 5).unwrap();
        assert_eq!(v, [7, 0, 0, 0, 12]);
        assert_eq!(vital, 5);
    }

    #[test]
    fn failure_rate_matches_evidence_formula() {
        // 速度 Lv1 k=520：v=20 → (100-20)*(52-20)/40 = 64。
        assert_eq!(failure_rate_percent(520, 20), 64);
        // v=60 ≥ 52 → 0。
        assert_eq!(failure_rate_percent(520, 60), 0);
        assert_eq!(failure_rate_percent_for(0, 1, 20).unwrap(), 64);
        // 上限 99。
        assert_eq!(failure_rate_percent(520, 0), 99);
    }

    #[test]
    fn convert_gain_1200_branches() {
        // 未过 1200：1:1。
        assert_eq!(convert_gain_1200(1100, 50), 50);
        // 跨 1200：先补到 1200，剩余减半（至少 1）。
        assert_eq!(convert_gain_1200(1190, 20), 10 + 5);
        // 已过 1200：原始 3 → floor(3/2)=1（不为 0 的情况按至少 1）。
        assert_eq!(convert_gain_1200(1500, 1), 1);
        assert_eq!(convert_gain_1200(1500, 5), 2);
    }

    #[test]
    fn sea_house_bonus_is_not_double_counted() {
        // type104 已在 sea_house_type104_bps 中覆盖 2..6 个友情设施的档位；
        // 旧的 multi_flash_bonus_bps 已删除，避免同一加成叠加两次。
        assert_eq!(sea_house_type104_bps(1, 2), 2_500);
        assert_eq!(sea_house_type104_bps(1, 3), 6_500);
        assert_eq!(sea_house_type104_bps(1, 6), 8_000);
    }

    #[test]
    fn camp_base_wisdom_recovers() {
        let (_, _, vital) = camp_base(FacilityKind::Wisdom).unwrap();
        assert_eq!(vital, 5);
        let (_, _, speed_vital) = camp_base(FacilityKind::Speed).unwrap();
        assert_eq!(speed_vital, -15);
    }

    #[test]
    fn tucker_affinity_spec() {
        assert_eq!(tucker_affinity_bonus(TuckerAffinitySource::SameSlot), 60);
        assert_eq!(tucker_affinity_bonus(TuckerAffinitySource::Outing(5)), 120);
        assert_eq!(tucker_affinity_bonus(TuckerAffinitySource::Outing(9)), 0);
    }

    #[test]
    fn evaluation_and_ending() {
        let r = evaluation_reward(4, EvaluationGrade::Great).unwrap();
        assert_eq!(r.all_stats, 35);
        assert_eq!(r.skill_pt, 300);
        assert_eq!(overflow_recovery(4, 80), (8, 30, 10));
        assert_eq!(
            phase_buff(4, EvaluationGrade::Great)
                .unwrap()
                .train_upper_bps,
            6000
        );
        assert_eq!(ending_bonus(true).0, 55);
        assert_eq!(ending_bonus(false).0, 45);
    }

    #[test]
    fn station_coeff_spec() {
        assert_eq!(station_coeff_bps(FacilityKind::Speed, SPEED).unwrap(), 6000);
        assert_eq!(
            station_coeff_bps(FacilityKind::Wisdom, WISDOM).unwrap(),
            10_000
        );
        assert_eq!(station_coeff_bps(FacilityKind::Speed, STAMINA).unwrap(), 0);
    }
}
