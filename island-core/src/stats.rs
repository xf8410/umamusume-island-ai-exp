//! 分布统计纯函数：分位数、均值、UCVaR（上侧 CVaR）与 CRN 配对检验口径。
//!
//! 为 Phase 2 的 D-ARC 风险裁决与 Race 配对淘汰准备，全部为无状态纯函数，
//! 输入为终局分样本切片，不依赖任何局面或随机性。

use crate::IslandResult;

/// 算术均值；空切片返回 0。
pub fn mean(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.iter().sum::<f64>() / xs.len() as f64
}

/// 分位数（线性插值，`q ∈ [0,1]`）；空切片返回 0，`q` 自动裁剪到 `[0,1]`。
pub fn quantile(xs: &[f64], q: f64) -> IslandResult<f64> {
    if xs.is_empty() {
        return Ok(0.0);
    }
    let mut sorted = xs.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        return Ok(sorted[lo]);
    }
    let frac = pos - lo as f64;
    Ok(sorted[lo] * (1.0 - frac) + sorted[hi] * frac)
}

/// 上侧 CVaR（UCVaR_α）：右尾 `α` 质量的条件期望（对齐 umaai-matsuri D-ARC 口径）。
///
/// 将样本降序排列，按单样本质量 `1/n` 累加至带宽 `α`；落在边界上的样本按剩余
/// 质量 `α − m/n` 线性加权（不再向上取整导致小样本尾部被整块放大）。
/// `α ∈ (0,1]`；空切片返回 0；`α ≥ 1` 严格退化为算术均值。
pub fn ucvar_alpha(xs: &[f64], alpha: f64) -> IslandResult<f64> {
    if xs.is_empty() {
        return Ok(0.0);
    }
    let n = xs.len() as f64;
    let a = if alpha.is_finite() {
        alpha.clamp(1.0 / n, 1.0)
    } else {
        1.0
    };
    if a >= 1.0 {
        return Ok(mean(xs));
    }
    let mut sorted = xs.to_vec();
    sorted.sort_by(|x, y| y.partial_cmp(x).unwrap_or(core::cmp::Ordering::Equal));
    let mass = 1.0 / n;
    let mut remaining = a;
    let mut acc = 0.0;
    let mut used = 0.0;
    for x in sorted {
        if remaining <= 0.0 {
            break;
        }
        let w = mass.min(remaining);
        acc += x * w;
        used += w;
        remaining -= w;
    }
    if used <= 0.0 {
        return Ok(0.0);
    }
    Ok(acc / used)
}

/// 样本标准差（无偏，n−1）；n<2 返回 0。
pub fn stddev(xs: &[f64]) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let m = mean(xs);
    let var = xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (xs.len() - 1) as f64;
    var.sqrt()
}

/// CRN 配对差：同一随机槽下两臂样本逐项相减。长度不等时取较短者。
pub fn paired_diff(a: &[f64], b: &[f64]) -> Vec<f64> {
    a.iter().zip(b.iter()).map(|(x, y)| x - y).collect()
}

/// 配对差的均值与标准误（`se = stddev / sqrt(n)`）。
pub fn paired_diff_stats(a: &[f64], b: &[f64]) -> (f64, f64) {
    let d = paired_diff(a, b);
    let m = mean(&d);
    let se = if d.is_empty() {
        0.0
    } else {
        stddev(&d) / (d.len() as f64).sqrt()
    };
    (m, se)
}

/// 风险目标 J_λ = (1−λ)·Mean + λ·UCVaR_α（D-ARC 的复合目标）。
pub fn risk_objective(xs: &[f64], lambda: f64, alpha: f64) -> IslandResult<f64> {
    let l = lambda.clamp(0.0, 1.0);
    Ok((1.0 - l) * mean(xs) + l * ucvar_alpha(xs, alpha)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn mean_and_empty() {
        assert!(approx(mean(&[1.0, 2.0, 3.0]), 2.0));
        assert_eq!(mean(&[]), 0.0);
    }

    #[test]
    fn quantile_interpolates() {
        let xs = [1.0, 2.0, 3.0, 4.0];
        assert!(approx(quantile(&xs, 0.0).unwrap(), 1.0));
        assert!(approx(quantile(&xs, 1.0).unwrap(), 4.0));
        assert!(approx(quantile(&xs, 0.5).unwrap(), 2.5));
    }

    #[test]
    fn quantile_clamps() {
        let xs = [1.0, 2.0, 3.0];
        assert!(approx(quantile(&xs, -1.0).unwrap(), 1.0));
        assert!(approx(quantile(&xs, 2.0).unwrap(), 3.0));
        assert_eq!(quantile(&[], 0.5).unwrap(), 0.0);
    }

    #[test]
    fn ucvar_alpha_selects_top_tail() {
        // [1..10]，α=0.2 → 顶部 2 个样本 (9,10) 均值 = 9.5。
        let xs: Vec<f64> = (1..=10).map(f64::from).collect();
        assert!(approx(ucvar_alpha(&xs, 0.2).unwrap(), 9.5));
        // α=1 → 全样本均值 = 5.5。
        assert!(approx(ucvar_alpha(&xs, 1.0).unwrap(), 5.5));
    }

    #[test]
    fn ucvar_small_alpha_keeps_one_sample() {
        let xs = [1.0, 2.0, 100.0];
        assert!(approx(ucvar_alpha(&xs, 0.01).unwrap(), 100.0));
    }

    #[test]
    fn ucvar_weights_fractional_boundary_sample() {
        // n=10, α=0.15 → 质量 0.15：10 占 0.1，9 占 0.05（线性 0.5 权重）。
        // UCVaR = (10×1 + 9×0.5) / 1.5 = 9.6667，而不是向上取整的 (10+9)/2 = 9.5。
        let xs: Vec<f64> = (1..=10).map(f64::from).collect();
        let u = ucvar_alpha(&xs, 0.15).unwrap();
        assert!((u - (10.0 + 9.0 * 0.5) / 1.5).abs() < 1e-9);
        assert!(u > 9.5);
    }

    #[test]
    fn paired_diff_mean_and_se() {
        let a = [10.0, 12.0, 14.0, 16.0];
        let b = [9.0, 10.0, 11.0, 12.0];
        let (m, se) = {
            let d = paired_diff(&a, &b);
            let m = mean(&d); // [1,2,3,4] → 2.5
            let se = stddev(&d) / (d.len() as f64).sqrt();
            (m, se)
        };
        assert!(approx(m, 2.5));
        assert!(se > 0.0);
    }

    #[test]
    fn risk_objective_blends_mean_and_ucvar() {
        let xs = [10.0, 20.0, 30.0, 100.0];
        let m = mean(&xs);
        let u = ucvar_alpha(&xs, 0.25).unwrap();
        let j = risk_objective(&xs, 0.5, 0.25).unwrap();
        assert!(approx(j, 0.5 * m + 0.5 * u));
        // λ=0 → 纯均值；λ=1 → 纯 UCVaR。
        assert!(approx(risk_objective(&xs, 0.0, 0.25).unwrap(), m));
        assert!(approx(risk_objective(&xs, 1.0, 0.25).unwrap(), u));
    }
}
