# 无人岛机制核对报告（2026-12-15）

对 `island-core` 数据表与 `docs/mechanism.md` 做核对，发现并修正了一批偏差。

> **口径更正**：本文此前标为「三重验证」并不成立。A（用户机制说明）与 B（UmaAiSharp）同属社区/移交材料，并非彼此独立的证据链；当时也没有任何游戏 CDN 资源。**严格说那只是一致性核对，不是三重独立验证**。2026-12-15 补做了与 CI 拉取的 Android 官方 master、APK 反编译签名（dump.cs）的核对（见 §5），但仍未拉取 CDN 的剧本资源内容（story/data/11），故本文只称「核对」，不称「验证」。

## 1. 核对来源

| 代号 | 来源 | 性质 |
| :--- | :--- | :--- |
| **A. 机制说明** | 用户提供的《无人岛剧本专属机制说明》→ 本仓 `docs/mechanism.md` / `data.rs` 初版 | 二手整理，部分数值为估算（如「预算格数」） |
| **B. UmaAiSharp 证据** | 资料库 `UmaAiSharp.zip`（C#/.NET 模拟器，2026-11 更新）；`docs/*-evidence.md` 基于原始抓包（SQLite/MessagePack）与本地 master 的逐帧核验 | 社区实包证据 + 可复跑审计；核心组件声称 0 反例（与 A 同属社区来源，非独立） |
| **C1. master.mdb（公开镜像）** | `SimpleSandman/UmaMusumeMetaMasterMDB` 的 `master/master.mdb`（35.9 MB，2025-10） | 官方数据表；与 C2 逐行一致 |
| **C2. Android master（CI 从 CDN 拉取）** | `uma-offline` release `android-master-v1`（CI 下载的 `master.mdb.lz4`，46.3 MB，644 表） | **来自游戏 Android CDN 的官方数据**；11 张 `single_mode_11_*` 表与 C1 逐行相等，`single_mode_training` 25 个失败率系数一致 |
| **D. 游戏逻辑签名（CI 反编译）** | `uma-offline` release `cpp2il-input-v1` 的 `dump.cs`（APK libil2cpp 的 Cpp2IL 转储，58 MB） | 确认 `SingleModeTrainingFailureRateService`、`SingleModeScenarioPioneer*Service`、`MasterSingleMode11*` 等类与字段真实存在 |

> 说明：B 的实包核验规模（摘录）：普通训练 221,336 项、合宿 24,890 项、岛训 26,676 项预览 0 反例；建设 710/710 匹配；评审 391/391；失败率显示值 26,058/26,058；终局 215 窗口；RNG 黄金向量。

## 2. 逐项对照结论

### 2.1 确认一致（三方/两方吻合）

| 机制项 | 核验结果 |
| :--- | :--- |
| 78 回合、5 期规划回合（3/12/24/36/48）、评价会回合（12/24/36/48/60） | C 表 `single_mode_11_planning` 逐行一致 |
| 每期两级阈值 | C 的 `single_mode_11_gain_training_pt`（40 行）与本仓 `THRESHOLDS` 三档**完全一致**（deck 0/1/3 对应无塔克/低/高三档；deck 2 与 deck 1 相同） |
| 本期预算 = 满额阈值 | C 的 `planning.target_pt` 等于满额阈值（即「格数×100」的来源）；预算并非独立表 |
| 设施升级成本（43 条边） | 本能 100/100/200/200/300、熟练 100/100/100/100/200、海之家 200/300/300 —— 与本仓 `facility_total_slots`（9/6/8 格）逐条一致 |
| 六设施各等级效果 | C 的 `single_mode_11_facility_effect`（403 行）逐项解码：主/副属性、SP、岛训%、合宿%、平时/合宿得意率，均与本仓 `facility_effect` 一致（例：本能 Lv5 主7/副1/SP2/岛训25%/合宿50%/得意80/100；熟练 Lv5 主3/副1/SP1/15%/25%/50） |
| 海之家效果 | 岛训全属性 5/10/15%、SP+1、卡出现率 10/10/20、Hint +0/100%/200%、多闪彩 25/65/70/75/80%、Lv3 非目标赛 ×3 —— 与 `sea_house_effect` / `sea_house_type104_bps` 一致（多设施闪彩只计一次）（非目标赛倍率本次修正） |
| 岛训基础值 | C 的 `single_mode_11_shima_effect`（3101）→ 速8/耐6/力4/根4/智10/SP7，与 `ISLAND_TRAIN_BASE` 一致 |
| 岛合宿基础值 | C 的 3601..3605（未建/已建设施两组）与 `camp_base` 逐项一致（含体力 -15/+5） |
| 站位折算系数 | 与 B 的 `EffectPercents` 表 6×6 完全一致 |
| 评价会训练% / 评审加成% / Hint% | C 的 `single_mode_11_check_point_eff` 的 effect 200/202/204 与 `phase_buff` 的 `train_upper_bps` / `devpt_bps` / `hint_rate_bps` 逐期一致 |
| 评价会属性/技能Pt奖励 | 与 B 的 `HighCheckpointAttributes=[10,15,20,25,35]`、`HighCheckpointSkillPoints=[60,120,150,200,300]`、low 两表一致 |
| 溢出血量恢复 | C 的 `single_mode_11_pioneer_pt_bonus`（rate 100/100/100/100/125，max 20/20/25/25/30）与 `overflow_recovery` 一致 |
| 结局奖励（5 大好评） | B 的 215 窗口：五属性 +55、技能 Pt +540、Hint Lv1，与 `ending_bonus` 一致 |
| 岛训羁绊 | B：全普通卡 +10、Tucker Lv50 +7、爱娇 +2、上限 100；本仓补上上限截断 |
| 发展 Pt 公式（普通/合宿/岛训/比赛） | B 的公式与 `devpt_*` 一致（普通/合宿 `(60+6N)(100+B+20F)/100`、岛训 `(60+3N)...`、比赛 `20(100+B)/100` 目标+40） |
| RNG | B `SimulationRandom` 为 SplitMix64（`splitmix64-v1`），与本仓 `Rng::next_u64` 算法完全相同 |

### 2.2 发现的偏差与修正（本次提交）

| # | 项目 | 旧实现（A 口径） | 证据口径（B/C） | 修正 |
| :--- | :--- | :--- | :--- | :--- |
| 1 | **普通训练失败率** | 自创 `5% + 干劲/低体力惩罚` | C 的 `single_mode_training.failure_rate` k 表；B 的 `jp-failure-preview-v2`：`v*10<k` 时 `(100-v)(k-10v)/40`，限幅 0..99，再乘减免，向上取整 | `data::FAILURE_RATE_K` + `failure_rate_percent_for`；普通/合宿均接入；例：速度 Lv1 k=520，体力 20 → 64%；合计 25 行 k 全部从 C 抄录 |
| 2 | **普通训练基础值** | `6 + 2×等级`，只给主属性，SP 固定 2，体力 -10 | C 的 Lv1（scenario 11 `single_mode_training_effect`）+ B 的逐级实包反推表（如速度 Lv1：速12/力1/SP6/体力-20；耐力 Lv5：耐13/根7/体力-26；智力 Lv5：速7/智12/体力+5） | 新增 `ORDINARY_TRAIN_BASE` / `ORDINARY_TRAIN_VITAL` 表（5×5×7），`normal_train_gain` 重写 |
| 3 | 普通训练的设施主属性 | `normal_train_gain` 加设施 `main_attr` | B：普通训练 221,336 项预览不含设施 type1（仅合宿/岛训加） | 普通训练不再加设施主属性 |
| 4 | **1200 分段换算 + 属性上限** | 完全未实现（`Stats +=` 直接累加） | B：到 1200 1:1，超出部分 ÷2 向下取整且至少 1 点；再按上限截断；各层分别结算 | `data::convert_gain_1200` / `apply_stat_gain`；训练、合宿、岛训、评价奖励、结局奖励统一接入 |
| 5 | **建设触发前缀** | 前半线取半数条目、满额线全建（按条目近似） | B：里程碑 = 已达到的最高阈值；按计划顺序**累计成本 ≤ 里程碑**的条目建成（710/710） | `built_entries_for_dev` 改为累计成本前缀（`entry_cost` = master 成本增量） |
| 6 | **计划预算约束** | 按条目数 ≤ 预算（Lv3+ 可能超预算） | C：计划成本 ≤ `planning_cost`（=target_pt）；B：剩余预算还能买非熟练升级就必须补 | `build_plan` 按实际成本（格=100Pt）扣减；放不下的高成本设施跳过、继续用便宜设施填满 |
| 7 | 海之家 Lv3 非目标赛 | 当作目标赛（+40） | C 的 effect 206（type 206, cond 9, target 1, value 200）→ 非目标赛 `×(100+200)/100`（B 的 `HomeActions`） | `devpt_race(target, non_target_percent, buff)` |
| 8 | 岛训羁绊上限 | 无上限累加 | B：`min(100, …)` | `island_train_bond_gain` 封顶 100 |

### 2.3 尚未建模（如实记录，非「已正确」）

- **支援卡效果（普通训练已接入代表卡组）**：`data::CARD_TEMPLATES` 收录 6 张代表卡（30326/30300/30301/30325/30320/30257，Lv50 满破），
  普通训练接入 type1/2/3..8/27/28/30/31、固有 101（羁绊≥80）、D6/R5 量化、人数上限 5、成功后羁绊 +7/+4/+2；
  2026-12-15 续八已接入**合宿与岛训**的卡效果（`camp_train_gain_with_cards`、`IslandCardMods`：平值 type3..7/30、训练 type8、干劲 type2、友情 type1、人数 type19 占位规则、体力 type28/31），并接入育成马成长率与初始五维（`data/uma.rs` 278 张 CDN 全量）；固有 104/111/113/120/121 等条件固有仍未建模，卡组写死不可配置。
- 普通训练的参与者采用简化站位假设（得意类型卡 + 塔克 + PJ 客人补足 5 人），非真实随机落位。
- Hint 抽选、Tucker 七类事件、PJ 身份抽样、事件调度、比赛胜负/奖励、继承、开局属性与技能、购技等未建模。
- 五维上限 `[1850,1700,1700,1600,1300]` 已由 CDN `single_mode_scenario` scenario_id=11 的 `max_speed=650,max_stamina=500,max_pow=500,max_guts=400,max_wiz=100` + 基础 1200 直接证实（2026-12-15 续八）。
- **终局评价点已改用户仓库引擎口径**（2026-12-15 续八）：属性分 `StatusToPoint` + PT 折算 `floor(skill_pt + 6.5×total_hints)×1.88` + 技能分 `SkillToPoint`（贪心购技 + 结局技能），`RunResult` 输出 `attribute_score/pt_score/skill_score/total_pt`（详见 `docs/mechanism.md` M7 与 evidence §4.7/§4.8）。
- **育成马/支援卡已接入**：初始五维默认 100101 5★ `[102,108,120,110,110]`、成长率 `[0,20,0,0,10]`；普通/合宿/岛训均乘成长率并使用真实卡面词条。

## 3. 修正后的基线（100 局，seed 777，master 口径）

| 策略 | 均值 | P50 | P95 | P99 |
| :--- | ---: | ---: | ---: | ---: |
| greedy | 44199.4 | 44133 | 47447 | 48593 |
| race（1-ply Race+CRN+D-ARC） | 49455.5 | 49294 | 52333 | 53237 |

- race vs greedy：100/100 胜，配对差 **+333.5 ± 13.66**。
- 与修正前（greedy P50 5271 / race P50 5351）相比绝对值下降，原因是训练基础值、体力消耗、1200 换算与失败率换成了实包口径；
  **修正前的分数建立在不完整模型上，不应再引用**。

## 4. 复现方法

- B：解压资料库 `UmaAiSharp.zip`，读 `docs/training-formula-evidence.md`、`docs/construction-evidence.md`、`docs/island-action-evidence.md`、`docs/pioneer-runtime.md`、`src/UmaAiSharp.Pioneer/Training/*.cs`。
- C：从 `SimpleSandman/UmaMusumeMetaMasterMDB` 下载 `master/master.mdb`，查询：
  ```sql
  SELECT * FROM single_mode_11_planning;          -- 20 行：5 期 × 4 deck
  SELECT * FROM single_mode_11_gain_training_pt;  -- 40 行：每期两条阈值
  SELECT * FROM single_mode_11_facility_lv_up;    -- 43 条升级边（成本）
  SELECT * FROM single_mode_11_facility_effect;   -- 403 行（type 1/2/101/102/104/201/204/205/206）
  SELECT * FROM single_mode_11_check_point_eff;   -- 38 行（200/202/204）
  SELECT * FROM single_mode_training;             -- failure_rate k（101/105/102/103/106 各 5 级，3601..3605 = Lv5）
  ```
- A：`docs/mechanism.md` 与 `island-core/src/data.rs`。

## 5. 与 CI/CDN 官方来源的补核（2026-12-15）

- 从 `xf8410/uma-offline` release `android-master-v1` 解压得到 CI 从 Android CDN 下载的 `master.mdb`（46,325,760 字节，644 表）。与公开镜像 C1 比较：`single_mode_11_*` 全部 11 张表**逐行完全相等**（64/403/6/43/49/20/5/40/38/6/4 行），五训 25 个 `failure_rate` 也完全一致。
- 从 `cpp2il-input-v1` 的 `dump.cs` 确认游戏真实存在：
  - `SingleModeTrainingFailureRateService.GetTrainingFailureRateIgnoreCharaEffect(...)`，`POOR_TRAINING_FAILURE_RATE = 2`，`PoorTrainingCharaEffectIdType.Common = 6` / `Creek = 12`；
  - `SingleModeScenarioPioneerShimaTrainingCommandService`、`SingleModeScenarioPioneerTrainingCommandService`、`SingleModeScenarioPioneerShimaTrainingEntity`（含 `TrainingFailureRate` 属性）；
  - `MasterSingleMode11ShimaEffect / FacilityEffect / FacilityLvUp / Planning / GainTrainingPt / CheckPointEff / PioneerPtBonus` 等 11 张表的 master 类。
- `android-card-v1` 的 CDN 索引（CI 生成，60,670 个 story 文件）中，`story/data/11/` 下共有 **564 个 scenario 11 剧本资源**（`storytimeline_111001001` 等）；**本次未下载其内容**（沙箱直连 CDN 返回 403，2GB 的 story tar 也未全量拉取）。因此「剧本文本/资源级」验证仍缺这一环；如需补，需派发 CI 拉取具体 hash 再解析。
- dump.cs 只有类/方法签名与字段，没有方法体；不能据此验证公式的每一步实现，只能确认入口与命名存在。

## 6. CDN 剧本资源补拉与解析（2026-12-15，CI）

按用户确认，派发 `xf8410/uma-offline` 的 `fetch_batch.yml`（run 49498819427，inputs：`categories=story`、`filter=^story/data/11/`、`tag=android-story11-v1`、`platform=Android`）：

- 产出 release `android-story11-v1`：`index.json` + `story-part0001.tar`（564 文件 / 5.56 MB）。
- 文件构成：`story/data/11/` 下 243 个 `storytimeline_*`、243 个 `resourcelist/storytimeline_*_resources`、73 个 `ast_ruby_*`、5 个 `ast_*`。
- 解密：按 `uma-offline` 的 `ci/AB_DECRYPT_SOLVED.md`（由 libil2cpp 逆向出的 88 字节周期 XOR，密钥来自 `android-manifests/story.jsonl` 的 `key` 字段，从 byte 256 起加密），243 个 timeline 全部解密成功。
- 解析：用仓库 `tools/texture2d.js` + `tools/typedread.js`（需 `uma-asset/common_strings.json`），**243/243 包解析成功**；classID 114 对象 5,391 个，其中 2,090 个含文本字段，`Text` 文本 493 条 / 13,382 字。
- 内容判定：243 个 timeline 的 `Title` 全部是角色短篇（如「スペシャルウィーク_お渡し時コメント（恒常勝負服）」「…（2着目勝負服）」等，来自 243 个不同角色/衣装），**是角色小故事演出，不含无人岛机制文本/数值**。
- 结论：CDN 的 `story/data/11` 剧本资源已真实拉取并可解析，但它属于「角色短篇演出层」；机制逻辑的官方来源仍是 `single_mode_11_*` 表（Android CI master 逐行核对一致）与游戏二进制（dump.cs 定位到 `SingleModeTrainingFailureRateService` / `SingleModeScenarioPioneer*`）。

## 7. 剧本 CDN 资源映射（story_id → asset path，2026-12-15）

从 CI 生成的 Android story manifest（`android-manifests/story.jsonl`，58,951 条）全量核对，`story_id` 与 CDN 资源路径的规则为：

```
story/data/<story_id[0:2]>/<story_id[2:6]>/storytimeline_<story_id>          # 演出时间线
story/data/<story_id[0:2]>/<story_id[2:6]>/resourcelist/storytimeline_<story_id>_resources
story/data/<story_id[0:2]>/<story_id[2:6]>/ast_ruby_<story_id>             # 注音
story/data/<story_id[0:2]>/<story_id[2:6]>/ast_dot_<story_id> / ast_font_* / ast_comment_* / ast_param_change_effect_*
```

**全量验证（0 例外）**：22,334 条 `storytimeline_*`、9,243 条 `ast_ruby_*`、857 条 `ast_dot_*`、101 条 `ast_font_*`、11 条 `ast_comment_*`、3 条 `ast_param_change_effect_*` 的路径全部符合该规则。

示例（无人岛 scenario 11 事件剧情均在 `story/data/40/0011/`）：

| story_id | 路径 | size | hash |
|---|---|---|---:|
| 400011107（建設107） | `story/data/40/0011/storytimeline_400011107` | 23,232 | 6DZIH2O2EW43WJ35JICCSDMIS6KEIYH3 |
| 400011108（合宿後建設） | `story/data/40/0011/storytimeline_400011108` | 23,569 | X55BYWN4VM6B6RM6OFJOOIB3S7PUALJL |
| 400011004（第1回評価会） | `story/data/40/0011/storytimeline_400011004` | 38,237 | BOSCAUGWKQKC6Z446LLTCQ2PEQOBLHLX |
| 400011021（最終評価会） | `story/data/40/0011/storytimeline_400011021` | 55,463 | LSEI7HQSCDRNSW254UDGTXLDVUKVCMHK |
| 400011105（比赛Pt） | `story/data/40/0011/storytimeline_400011105` | 22,972 | Q7SGLJLK4HIQGNP7US3FZAPPX7XZIBE5 |
| 400011111（Tucker Pt） | `story/data/40/0011/storytimeline_400011111` | 34,421 | KJ4GC6N6YOJS22S4H7ROCMHQ43BLANYX |
| 400011027（结局） | `story/data/40/0011/storytimeline_400011027` | 64,891 | 5LOYBVQVLZASCSWA6SU4UV2FTVGIOT3K |

补充：CI 再拉取 `^story/data/40/0011/`（181 条 / 3.75MB，release `android-story40-0011-v1`），解密解析 64 个 timeline，标题核对到
「第1回トレセン島評価会、結果発表！」（400011004）、「第2回トレセン島評価会、結果発表！」（400011008）、「最終評価会、結果発表！」（400011021）等 —— 与机制表的事件映射一致。
