# ARCHITECTURE.md — 架构设计

本文描述六 crate 的拓扑、核心数据流、关键模块落点与架构硬约束。机制规则请以 [docs/mechanism.md](docs/mechanism.md) 为准，算法演进请以 [docs/roadmap.md](docs/roadmap.md) 为准。

---

## 1. 设计原则

1. **纯 Rust std、零外部依赖**：保证 `cargo build --offline` / `cargo test --offline` 可复现。
2. **机制与决策分层**：`island-core` 只放确定性规则（纯函数 + 数据表），不含搜索策略；`island-ai` 才放决策逻辑。
3. **状态显式、转移可审计**：78 回合状态机的每一步都是显式函数，可被单测与复盘。
4. **离线优先**：先让 `island-sim` 跑完一局，再谈在线决策与搜索。
5. **算法可插拔**：搜索方案以接口（trait）解耦，便于按 Phase 渐进替换（见 roadmap）。

---

## 2. 六 crate 拓扑

```
                  ┌─────────────────────────────────────────────┐
                  │               island-core                    │
                  │   机制规则 · 数据表 · 状态机 · 决策 trait     │
                  │   (纯 std · 零外部依赖 · 可被所有 crate 依赖) │
                  └───────────────┬───────────────┬──────────────┘
                                  │               │
              ┌───────────────────┘               └──────────────────┐
              ▼                                                     ▼
   ┌─────────────────────┐                              ┌─────────────────────┐
   │     island-sim      │                              │     island-ai       │
   │ 离线模拟基线        │◀─────────────────────────────▶│ 在线 / 基线决策     │
   │ 跑完整 78 回合      │    AI 通过决策接口驱动跑局    │ 启发式 + 搜索裁决   │
   └──────────┬──────────┘                              └──────────┬──────────┘
              │                                                   │
              └──────────────────┬────────────────────────────────┘
                                 ▼
                       ┌─────────────────────┐
                       │     island-cli      │
                       │ 命令行入口 bin=island│
                       └──────────┬──────────┘
                                  │
              ┌───────────────────┼───────────────────┐
              ▼                   ▼                   ▼
   ┌─────────────────┐  ┌─────────────────┐  ┌─────────────────────┐
   │  island-tools   │  │ island-launcher │  │   (workspace 根)    │
   │ 测卡/复盘等工具 │  │ 发布启动器      │  │   src/ 占位（暂空） │
   └─────────────────┘  └─────────────────┘  └─────────────────────┘
```

**依赖方向（箭头表示「依赖 →」）**：

```
island-core  ←  island-sim
island-core  ←  island-ai
island-core  ←  island-tools
island-core  ←  island-cli
island-core  ←  island-launcher
island-sim   ←  island-ai      （AI 用模拟器做 rollout / 评估）
island-ai    ←  island-cli     （CLI 调用决策入口）
island-ai    ←  island-launcher
island-sim   ←  island-tools   （工具跑批 / 复盘）
```

> **硬约束**：`island-core` 不得依赖任何其它 crate；`island-tools` / `island-launcher` 为叶子节点，不被业务 crate 依赖。不存在循环依赖。

---

## 3. 各 crate 职责与关键模块落点

### island-core（机制 / 数据 / 决策核心）
- **状态**：`types::IslandGame`（78 回合状态、五维属性、体力 / 干劲、券数、设施等级、发展 Pt、PJ 成员、评价会增益等）；`game::phase_for_turn` 推导大阶段。
- **数据表**：`data.rs`（设施效果表、发展 Pt 公式、评价会奖励表、岛合宿基础值表、折算系数表、塔克得意率表、链接角色技能表）——以 `const` 数组 / 查表函数实现。
- **纯函数模块**（均在 `src/game/`）：
  - `plan.rs`（目标驱动建设计划、预算格、阈值逐步结算、`plan_progress`）
  - `ticket.rs`（用券时机：清零倒计时 / 阈值覆盖 / 攒券成熟度判据）
  - `train.rs` + `stationing.rs`（SS 六站位贪心、双层封顶 100、卡面折算）
  - `camp.rs`（岛合宿训练、有效 Lv5）
  - `evaluation.rs`（大好评 / 好评判定、奖励、持续增益）
  - `scoring.rs`（凸评分 `status_point`、结局加成、终局汇总）
  - `action.rs`（按阶段 / 持券 / 合宿生成合法动作）
- **状态机**：`IslandGame::advance_stage` 显式推进五阶段 + 回合末结算（由 `island-sim` 编排）。
- **接口**：`search::DecisionPolicy` trait（含 `explain`，供 `island-ai` 实现）、`LeafEvaluator` trait（Phase 2 叶估，见 roadmap）；`stats.rs`（`ucvar_alpha` / `paired_diff_stats` / `risk_objective`，Phase 2 D-ARC 复用）；`trace.rs`（决策轨迹 + 零依赖 JSONL）。

### island-sim（离线模拟基线）
- `run_game(policy, seed) -> Result<(RunResult, SimStats)>`：从开局跑到第 78 回合，输出终局评分。
- `run_game_with_trace`：跑局并记录逐回合决策轨迹。
- `rollout_from_state` / `rollout_after_action`：从任意中间局面克隆继续跑完（1-ply 搜索原语，同起点 clone 天然 CRN 配对）。
- `run_many` / `crn_seeds`：批量跑局与 CRN 配对种子派生。
- baseline 策略定义在 `island-core::search`（`RandomPolicy` / `GreedyPolicy`）；本 crate 只编排「选动作 + 推进状态」。

### island-ai（在线 / 基线决策）
- `lib.rs`：`PolicyKind` 注册表（`random` / `greedy` / `refined` / `race`）与 `RefinedPolicy`（Phase 1 用券时机感知）。
- `race.rs` + `darc.rs`：无人岛适配的 1-ply 自适应 RACE + CRN 配对 + D-ARC（Phase 2）。`RaceConfig { init_rollouts, max_rollouts, min_paired, darc, base_policy }`；候选全集入池、逐轮配对 z 检验淘汰、首轮冻结动态 λ(z_luck)/安全门控，按 `J_λ = (1−λ)·mean + λ·UCVaR_α` 终局裁决（无中位数护栏）。
- 实现 `island-core::DecisionPolicy`；Phase 3 的 QVN / DistTree 以 `LeafEvaluator` 插拔（待实现）。

### island-cli（命令行入口，bin = island）
- 子命令：`run`（跑一局）、`batch`（批量分布）、`trace`（JSONL 轨迹）。
- 仅做参数解析与结果打印，不含业务逻辑。

### island-tools（外围工具）
- `compare`：CRN 配对比较两种策略（`--a` / `--b` / `--games` / `--seed`），输出分位数与配对差均值和标准误。

### island-launcher（发布启动器）
- 组装 release 二进制与数据文件（权重 / manifest，Phase 3），提供统一启动入口。
- 依赖 `island-ai` 与 `island-core`，不含规则实现。

---

## 4. 核心数据流

### 4.1 离线跑局（Phase 0 主线）

```
seed ──▶ island-sim::run_one_game
          │
          ├─ 每回合：island-ai (baseline) ──决策──▶ action
          ├─ island-core::advance_turn(state, action, rng)
          │       ├─ 查数据表 / 纯函数结算（训练·建设·发券·评价会…）
          │       └─ 更新 GameState
          └─ 第 78 回合 ──▶ FinalScore（五维 + 技能 Pt + 官方分）
```

关键点：规则全部在 `island-core`，模拟与 AI 只负责「选动作 + 推进状态」，不复制任何规则。

### 4.2 在线决策（Phase 2+）

```
GameState ──▶ island-ai::search
                ├─ Race：根动作 CRN 配对，共享随机流消方差
                ├─ LeafEvaluator：
                │     · RolloutEvaluator（Phase 2，完整 rollout）
                │     · QvnEvaluator（Phase 3，分位数叶估）
                ├─ 回传每个根动作的分位分布 Z
                └─ island-ai::risk (D-ARC)：mean + UCVaR + Gate → 最终 action
```

> 注意：Phase 2 的 Race / D-ARC 与 Phase 3 的 QVN / DistTree 作用于**无人岛状态空间**，不是骏大祭的演目空间。细节见 [docs/roadmap.md](docs/roadmap.md) 的「底层剧本差异」章节。

---

## 5. 架构硬约束

1. **零外部依赖**：所有 crate 的 `[dependencies]` 只允许 workspace 内的 path 依赖，不得引入 crates.io 包；`cargo build --offline` 必须成功。
2. **core 无决策**：`island-core` 不 import `island-ai`；决策策略通过 trait 注入。
3. **规则单一来源**：数值只在 `island-core` 的数据表定义一次，`island-tools::table-check` 负责与机制文档对账；禁止在 AI / CLI 里硬编码数值。
4. **禁止 panic**：业务路径用 `Result` + `?`；禁 `unwrap()` / `expect()`（见 `AGENTS.md`）。
5. **确定性可复现**：跑局由 `seed` 驱动，同 seed + 同策略必须得到同终局分。
6. **接口稳定**：`SearchSummary` / `DarcTrace` / `FinalScore` 等对外输出契约在 Phase 间保持稳定，UI / 复盘协议不因算法替换而崩。
7. **无引擎子模块**：状态转移自行实现，不引入任何外部引擎 crate。
8. **根 `src/` 占位**：不要在 workspace 根写业务代码。

---

## 6. 与 roadmap 的对应

| Phase | 主要落点 crate | 架构动作 |
| :--- | :--- | :--- |
| Phase 0 | core, sim, cli | 完整 78 回合状态机 + 机制数据表 + baseline 跑通 |
| Phase 1 | ai | baseline 决策细化（建设 / 岛训 / 用券时机） |
| Phase 2 | ai, sim | Race + CRN + D-ARC 搜索与风险裁决 |
| Phase 3 | ai, tools, launcher | QVN 叶估 / DistTree / 冲顶算法研究 + 数据管线 |

各阶段 Gate 门槛见 [docs/roadmap.md](docs/roadmap.md)。
