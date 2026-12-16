//! `island` 命令行入口：跑局、批量统计、动作面板。

use island_ai::PolicyKind;
use island_core::config::IslandConfig;
use island_core::search::{DecisionPolicy, ScorePolicy, ScoreWeights};
use island_core::types::Route;
use island_sim::{crn_seeds, run_game, run_game_with_trace, run_many};

fn main() {
    if let Err(e) = real_main() {
        eprintln!("错误: {e}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("run");
    let policy_name = args
        .iter()
        .position(|a| a == "--policy")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        .unwrap_or("greedy");
    let seed = args
        .iter()
        .position(|a| a == "--seed")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(20_260_000);
    let games = args
        .iter()
        .position(|a| a == "--games")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1);
    let trace_file = args
        .iter()
        .position(|a| a == "--trace-file")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str);
    let deck = args
        .iter()
        .position(|a| a == "--deck")
        .and_then(|i| args.get(i + 1))
        .map(|s| parse_deck(s))
        .transpose()?;
    let trainee = args
        .iter()
        .position(|a| a == "--trainee")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u32>().ok());
    let plan_priority = args
        .iter()
        .position(|a| a == "--priority")
        .and_then(|i| args.get(i + 1))
        .map(|s| parse_priority(s))
        .transpose()?;
    let sea_house_max = args
        .iter()
        .position(|a| a == "--sea-house-max")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.parse::<u8>())
        .transpose()?
        .map(|v| v.min(3));
    let plan_route = args
        .iter()
        .position(|a| a == "--route")
        .and_then(|i| args.get(i + 1))
        .map(|s| match s.as_str() {
            "instinct" => Ok(Route::Instinct),
            "proficiency" => Ok(Route::Proficiency),
            _ => Err::<Route, Box<dyn std::error::Error>>(
                "--route 仅支持 instinct / proficiency".into(),
            ),
        })
        .transpose()?;

    let policy = PolicyKind::parse(policy_name)?;
    let weights = args
        .iter()
        .position(|a| a == "--weights")
        .and_then(|i| args.get(i + 1))
        .map(|s| ScoreWeights::parse(s))
        .transpose()?;
    let mut cfg = IslandConfig {
        seed,
        ..Default::default()
    };
    if let Some(ids) = deck {
        cfg.deck_ids = ids;
    }
    if let Some(id) = trainee {
        cfg.trainee_card_id = id;
    }
    if let Some(p) = plan_priority {
        cfg.plan_priority = p;
    }
    if let Some(r) = plan_route {
        cfg.plan_route = r;
    }
    if let Some(v) = sea_house_max {
        cfg.sea_house_max_level = v;
    }

    let race_init = args
        .iter()
        .position(|a| a == "--race-init")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.parse::<usize>())
        .transpose()
        .map_err(|_| "--race-init 需要非负整数".to_string())?;
    let race_max = args
        .iter()
        .position(|a| a == "--race-max")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.parse::<usize>())
        .transpose()
        .map_err(|_| "--race-max 需要非负整数".to_string())?;
    let race_alpha = args
        .iter()
        .position(|a| a == "--race-alpha")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.parse::<f64>())
        .transpose()
        .map_err(|_| "--race-alpha 需要 (0,1] 小数".to_string())?;
    let race_lambda_max = args
        .iter()
        .position(|a| a == "--race-lambda-max")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.parse::<f64>())
        .transpose()
        .map_err(|_| "--race-lambda-max 需要 0..1 小数".to_string())?;
    let race_tuned = policy == PolicyKind::Race
        && (race_init.is_some()
            || race_max.is_some()
            || race_alpha.is_some()
            || race_lambda_max.is_some());

    let tuned: Option<Box<dyn DecisionPolicy>> = match (weights, policy) {
        (Some(w), PolicyKind::Score) => Some(Box::new(ScorePolicy::new(w))),
        (Some(w), PolicyKind::Rollout) => {
            Some(Box::new(island_ai::rollout::RolloutPolicy::with_weights(w)))
        }
        (Some(_), _) => return Err("--weights 仅支持 score / rollout".into()),
        (None, _) => None,
    };
    let race_boxed: Option<Box<dyn DecisionPolicy>> = if race_tuned {
        let mut rc = island_ai::race::RaceConfig::default();
        if let Some(v) = race_init {
            rc.init_rollouts = v;
        }
        if let Some(v) = race_max {
            rc.max_rollouts = v;
        }
        if let Some(v) = race_alpha {
            rc.darc.alpha = v;
        }
        if let Some(v) = race_lambda_max {
            rc.darc.lambda_max = v;
        }
        Some(Box::new(island_ai::race::RacePolicy::new(rc)))
    } else {
        None
    };
    let built = policy.build();
    let policy_ref: &dyn DecisionPolicy =
        race_boxed.as_deref().or(tuned.as_deref()).unwrap_or(built);

    match cmd {
        "run" => {
            let (result, stats) = run_game(cfg, policy_ref)?;
            println!("=== 单局结果 ===");
            println!("策略: {} | 种子: {}", policy.name(), seed);
            println!("终局评价点: {}", result.final_score);
            println!(
                "原始评价点（未含结局加成）: {} | 属性分 {} + PT折算分 {} + 技能分 {} | 结局: {} 大好评",
                result.raw_score,
                result.attribute_score,
                result.pt_score,
                result.skill_score,
                result.grades.iter().filter(|g| g.is_great()).count()
            );
            println!("折算总PT（含Hint）: {}", result.total_pt);
            println!(
                "五维: 速{} 耐{} 力{} 根{} 智{} | 技能Pt {}",
                result.stats.values[0],
                result.stats.values[1],
                result.stats.values[2],
                result.stats.values[3],
                result.stats.values[4],
                result.stats.skill_pt
            );
            println!(
                "评价会: {}",
                result
                    .grades
                    .iter()
                    .map(|g| if g.is_great() { "大好评" } else { "好评" })
                    .collect::<Vec<_>>()
                    .join(" / ")
            );
            println!(
                "动作数: {} | 普通训练 {} | 岛训 {} | 合宿训练 {}",
                stats.actions, stats.trains, stats.island_trains, stats.camp_trains
            );
        }
        "batch" => {
            let seeds = crn_seeds(seed, games.max(1));
            let results = run_many(cfg, policy_ref, &seeds)?;
            let mut scores: Vec<i32> = results.iter().map(|r| r.final_score).collect();
            scores.sort_unstable();
            let n = scores.len();
            let pct = |p: usize| -> i32 { scores[p.min(n - 1)] };
            let sum: i64 = scores.iter().map(|&x| i64::from(x)).sum();
            println!("=== 批量统计（{} 局，策略 {}）===", n, policy.name());
            println!("均值: {:.1}", sum as f64 / n as f64);
            println!(
                "P50: {} | P90: {} | P95: {} | P99: {} | MIN: {} | MAX: {}",
                pct(n / 2),
                pct(n * 9 / 10),
                pct(n * 95 / 100),
                pct(n * 99 / 100),
                scores[0],
                scores[n - 1]
            );
        }
        "trace" => {
            let (result, _, trace) = run_game_with_trace(cfg, policy_ref)?;
            eprintln!(
                "轨迹: {} 条决策，终局分 {}",
                trace.entries.len(),
                result.final_score
            );
            let jsonl = trace.to_jsonl();
            match trace_file {
                Some(path) => {
                    std::fs::write(path, &jsonl)?;
                    eprintln!("已写入 {path}");
                }
                None => print!("{jsonl}"),
            }
        }
        "--help" | "help" => {
            println!(
                "用法: island [run|batch|trace] [--policy random|greedy|refined|race|score|rollout] [--seed N] [--games N] [--trace-file PATH] [--deck id,id,id,id,id,id] [--trainee ID] [--weights key=value,...] [--race-init N] [--race-max N] [--race-alpha A] [--race-lambda-max L] [--priority p0,p1,p2,p3,p4,p5] [--route instinct|proficiency] [--sea-house-max 0..=3]"
            );
        }
        other => {
            return Err(format!("未知命令: {other}").into());
        }
    }
    Ok(())
}

/// 解析 `--priority` 的 6 个逗号分隔整数优先级（0..=255）。
fn parse_priority(
    s: &str,
) -> Result<[u8; island_core::NUM_FACILITIES], Box<dyn std::error::Error>> {
    let vals: Vec<u8> = s
        .split(',')
        .map(|part| part.trim().parse::<u8>())
        .collect::<Result<_, _>>()?;
    if vals.len() != island_core::NUM_FACILITIES {
        return Err(format!(
            "--priority 需要 {} 个整数，实际 {}",
            island_core::NUM_FACILITIES,
            vals.len()
        )
        .into());
    }
    let mut out = [0u8; island_core::NUM_FACILITIES];
    out.copy_from_slice(&vals);
    Ok(out)
}

/// 解析 `--deck` 的 6 个逗号分隔卡号。
fn parse_deck(s: &str) -> Result<[u32; island_core::NUM_CARDS], Box<dyn std::error::Error>> {
    let ids: Vec<u32> = s
        .split(',')
        .map(|part| part.trim().parse::<u32>())
        .collect::<Result<_, _>>()?;
    if ids.len() != island_core::NUM_CARDS {
        return Err(format!(
            "--deck 需要 {} 个卡号，实际 {}",
            island_core::NUM_CARDS,
            ids.len()
        )
        .into());
    }
    let mut out = [0u32; island_core::NUM_CARDS];
    for (slot, id) in ids.into_iter().enumerate() {
        out[slot] = id;
    }
    Ok(out)
}
