# 性能记录：单局耗时与批量吞吐优化

> 方法沿用 [`umaai-matsuri`](../../user-repos/umaai-matsuri/docs/perf_profiling.md) 的性能优化历史
> （专用微基准 / 分段绝对耗时 > 剖面，先测量后单点改造，行为逐位一致验收，临时探针不进仓）。
> 所有数字为同一台 5 核机器、同一 Release 构建（`opt-level = 3`）下的配对测量。
> 目标：不改变任何决策与结算语义，提升单局速度与单位时间可跑单局次数。

## 1. 基线热点（优化前）

临时微基准（固定种子 42，seed 42 终局状态）测得的单次耗时：

| 测量项 | 耗时 | 说明 |
| :--- | ---: | :--- |
| `scoring::summarize`（终局） | 402 μs | 其中 `plan_skills` 0/1 背包占绝大部分 |
| `ScorePolicy::decide` | 2.6 μs | 每回合 5 个训练候选 + 岛训估值 |
| `draw_panel` | 0.35 μs | 每回合发牌 |
| `GreedyPolicy::decide` | 0.10 μs | 含两次临时 `Vec` |
| `apply_action(Train)` | 0.66 μs | 重复计算卡词条汇总与失败率 |
| `run_game`（score） | 751 μs/局 | 约 1,330 局/秒（单线程） |
| `run_game`（greedy） | 262 μs/局 | |
| `run_game`（race，默认 8 rollout × 5 候选） | 690 ms/局 | 逐候选逐 rollout 重复执行同一确定性 rollout |
| `rollout_after_action`（T10 → 终局） | 188 μs | 终局评分约 200 μs 被每个 rollout 重复触发 |

## 2. 已落地优化（均通过逐位一致验收）

1. **技能购买背包快路径**（`island-core/src/game/scoring.rs::plan_skills`）
   - 候选集合并去重不再使用 `BTreeMap`，改为短 `Vec` 排序去重；
   - 预算 `B ≥ 总价 T` 时直接全买（所有候选分值 > 0）；
   - 预算接近总价时启用「补集背包」：在丢弃集合上最小化丢弃技能分，
     维度为缺口 `D = T − B`，复杂度 `O(n·min(B, D))`，并保持
     「同技能分取花费最少」的 tie-break；
   - 正向背包 `take` 矩阵平铺为单个 `Vec<u8>`，消除 `n` 次小分配。
   - 收益：`summarize` 402 μs → 7 μs（约 56×），单次 `run_game(score)` 751 μs → 333 μs。
2. **属性分查表与十进制量化幂表**（`scoring.rs` / `game/train.rs`）
   - `StatusToPoint` 0..=2000 由编译期表 `STATUS_TABLE` 给出，`status_point` O(1)
     （仍保留 >2000 的二次递进公式）；
   - `trunc_sig` / `round_sig_half_up` 用 `10^0..10^15` 查表求十进制指数，替代每维每层
     `log10 + powi`。
   - 收益：`ScorePolicy::decide` 2.6 μs → 1.3 μs，`run_game(score)` 333 μs → 174 μs。
3. **减少重复计算与临时分配**
   - 决策前 `ensure_panel()` 预抽并缓存面板，`ScorePolicy` 直接复用（每回合少发牌一次）；
   - 新增 `normal_train_gain_for_mask_with_mods` / `camp_train_gain_for_mask_with_mods`，
     `ScorePolicy` 与 `island-sim::apply_action` 复用同一份 `CardTrainingMods`，不再对同槽
     重复解析卡模板与失败率减免；
   - `StationingPlan.assignment` 改为栈上 `[usize; 6]`，海之家超额抽卡改为栈数组
     `swap_remove` 语义（保持原 RNG 调序）；
   - `draw_panel` 每回合预解析一次 6 张卡模板与得意槽位；
   - `GreedyPolicy` 最弱属性排序改为 5 元素栈数组稳定插入排序。
   - 收益：`apply_action(Train)` 0.66 μs → 0.23 μs，`GreedyPolicy::decide` 0.10 μs → 0.07 μs，
     `run_game(greedy)` 262 μs → 73 μs。
4. **Race 重复确定性 rollout 去重**（`island-ai/src/race.rs`）
   - CRN 配对下同一候选的每次 rollout 都以同一克隆局面、同一 RNG、同一策略执行，
     是 `(局面, 动作, 种子)` 的纯函数，`rollouts` 次样本完全相同；改为单次 rollout 后
     复制样本送入 `risk_objective`，输入与原实现逐位一致；
   - 不在每个决策点 spawn 线程（单次 rollout 仅数十微秒，spawn 开销高于并行收益），
     批量并行由外层 `run_many` 承担。
   - 收益：`run_game(race)` 690 ms → 15.5 ms（约 45×）。
5. **批量跑局标准库并行**（`island-sim::run_many`）
   - `DecisionPolicy` 增加 `Sync` 约束；按种子连续分块用 `std::thread::scope` 并行，
     结果按原种子顺序汇总，与串行逐位一致（零新增外部依赖）；
   - 线程数默认取 `available_parallelism()`，可用环境变量 `ISLAND_THREADS` 覆盖；
   - 收益：5 线程 CLI `batch --policy score --games 5000` 0.28 s（≈ 17.8k 局/秒），
     串行基线约 1.3k 局/秒（≈ 13× 吞吐）；`batch --policy race --games 20` 5 线程 0.07 s
     （相对串行 0.30 s 约 4.3×）。

### 已尝试但按测量撤回

- `[profile.release] lto = "thin" / codegen-units = 1`：交替配对 3 轮对单局耗时无收益
  （score 171–174 μs vs 177–198 μs），增加编译时间，已撤回。
- `decimal_exponent` 的位运算近似写法：未比 10 的幂表二分更快（噪声内偏慢），已撤回。

## 3. 验收

| 测量项 | 优化前 | 优化后 | 变化 |
| :--- | ---: | ---: | ---: |
| `summarize`（终局评分） | 402 μs | 7 μs | ~56× |
| `ScorePolicy::decide`（面板已缓存） | 2.6 μs | 1.3 μs | ~2× |
| `run_game` score（单线程） | 751 μs | ~174 μs | ~4.3× |
| `run_game` greedy（单线程） | 262 μs | ~73 μs | ~3.6× |
| `run_game` race（单线程） | 690 ms | ~15.5 ms | ~45× |
| CLI `batch --policy score --games 5000`（5T） | ~4.0 s（按单局外推） | 0.28 s | ~14× |

- **逐位一致性**：60 个种子 ×（score / greedy）与 2 个种子 × race（rollouts=4, candidates=4）
  的 `final_score / raw_score / attribute_score / skill_score / pt_score / total_pt /
  stats / grades / 动作计数` 在优化前后逐项一致。
- **测试**：全量 `cargo test --offline --workspace` 通过（含新增
  `decimal_exponent_matches_log10_floor`、`plan_skills_budget_paths_keep_invariants`、
  `run_many_parallel_matches_sequential`）。
- 临时微基准 / 等价对比程序（`island-cli/examples/{prof,equiv,dpbench,state}.rs`）
  已按「测量探针不进仓」清理。

## 4. 复现命令

```bash
# 单线程整局计时（内部微基准已清理，此处用批量入口固定线程数）
ISLAND_THREADS=1 /usr/bin/time -f "%e s" ./target/release/island batch --policy score --seed 777 --games 1000
ISLAND_THREADS=5 /usr/bin/time -f "%e s" ./target/release/island batch --policy score --seed 777 --games 5000
ISLAND_THREADS=5 /usr/bin/time -f "%e s" ./target/release/island batch --policy race --seed 777 --games 20
```

## 5. 后续候选（按当前热点排序）

- `ScorePolicy::decide` 仍占 score 单局约 60%：训练估值链（`normal_train_gain_for_mask_with_mods`
  每维 3 次 D6 + 1 次 R5）与岛训站位估值；可在保持量化顺序前提下评估向量化/查表。
- `rollout_after_action`（约 63 μs，T10 起）：`GreedyPolicy` + `apply_action` 每回合仍有
  事件/阶段推进与发牌开销，可继续收口面板预抽与 `legal_actions` 分配。
- 若后续需要单局 race 更快的串行搜索，可引入标准库持久工作线程池（避免逐决策 spawn），
  复用批量并行思路而不引入外部依赖。

## 6. 行为修正：Race 跨种子重掷（2026-12-16）

此前 Race 的 `rollouts` 次采样使用同一局面 + 同一 RNG，是确定性纯函数的重复；
实现上只算一次并复制成 `vec![score; rollouts]`，导致样本方差恒为 0、UCVaR 退化为均值、
λ/α 空转。现改为每个 slot 派生不同种子（`rollout_after_action_with_seed`），同一 slot
下各候选仍共享同一派生种子以保持 CRN 配对；当前回合已发面板保持固定，后续随机流按
slot 种子重掷。

- **分布检验**：8 个 slot 的终局分标准差 > 0，`UCVaR_0.25 != mean`（单测
  `cross_seed_rollouts_have_variance_and_activate_risk`）。
- **λ 敏感度**：30 个构造局面扫描中，`λ=0`（纯均值）与 `λ=1`（纯 UCVaR，α=0.25）
  有 19 个局面动作翻转；α=0.25 与 0.05 有 10 个翻转；`risk_lambda_changes_decision`
  固定 seed=0 / turn=30 的翻转用例。
- **批量对比**（`batch --policy race --games 300 --seed 777`，5 线程）：
  旧均值 35,832.7 / P50 35,813 / P90 38,299 / P99 40,241 / MAX 40,749；
  仅跨种子修复后均值 37,698.9（+5.2%）/ P50 37,529 / P90 40,625（+6.1%）/
  P99 43,572（+8.3%）/ MAX 46,179；把 rollout 基策略由 `GreedyPolicy` 换成
  `ScorePolicy` 后均值 39,366.3 / P50 39,339 / P90 42,643 / P99 45,752 / MAX 47,938，
  300 局耗时约 26.8 s（仅跨种子版本约 11.5 s，旧复制路径约 1.4 s 外推）。
- 权衡：Race 单局耗时约为原来的 8 倍（默认 8 次独立 rollout），换来风险裁决真正生效与
  右尾提升；更优的确定性 1-ply 策略见 `--policy rollout`（以 `score` 为基策略，100 局
  配对 100/100 胜、均值 +4,668.9），若追求吞吐/高分优先用 `rollout` 或 `score`。

## 2026-12-17 更新

- 时间一致 CRN 改造后，模拟随机流全部按 `(seed, turn, salt)` 无状态派生：
  `turn_rng` 替代训练/合宿失败与比赛结算对 `game.rng` 的消费，跨回合场景可嵌套重放；
  `panel` / `event` / `hint` / `tucker` 原本已是 `seed+turn` 派生，现全链路无状态。
- Race 重做后默认 `init_rollouts=64, max_rollouts=256`（逐轮翻倍 + 配对显著性淘汰），
  2 核环境约数秒/局；可用 `--race-init` / `--race-max` 调整预算（上限可开到 8192）。
  旧文档中「16 rollout × 8 候选 / 36ms 一局」已过时。
