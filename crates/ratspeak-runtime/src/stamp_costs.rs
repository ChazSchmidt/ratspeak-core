//! Offline Inbox and inbound message stamp costs: decimals on LXMF's 1/256 grid.

use std::sync::atomic::{AtomicU64, Ordering};

use lxmf_core::constants::{PROPAGATION_COST, PROPAGATION_COST_FLEX, PROPAGATION_COST_MIN};
use lxmf_core::stamper::{STAMP_COST_CAP, quantize_cost};

use crate::db::{self, DbPool};

/// The hosted cost's ceiling (C1): about the old scale's 20.
pub const HOSTED_COST_MAX: f64 = 26.0;
pub const HOSTED_FLEX_MAX: f64 = 6.0;

pub const HOSTED_COST_KEY: &str = "propagation_node_stamp_cost";
pub const HOSTED_FLEX_KEY: &str = "propagation_stamp_cost_flexibility";
pub const INBOUND_COST_KEY: &str = "required_stamp_cost";
/// Present once the old hosted default has been checked for.
const LXMF_DEFAULT_MARKER_KEY: &str = "propagation_node_stamp_cost_lxmf_default";
const OLD_HOSTED_DEFAULT: f64 = 16.0;

/// An `f64` held as its bits.
#[derive(Debug)]
pub struct AtomicCost(AtomicU64);

impl AtomicCost {
    pub fn new(cost: f64) -> Self {
        Self(AtomicU64::new(cost.to_bits()))
    }

    pub fn load(&self, order: Ordering) -> f64 {
        f64::from_bits(self.0.load(order))
    }

    pub fn store(&self, cost: f64, order: Ordering) {
        self.0.store(cost.to_bits(), order);
    }
}

/// Clamped to `PROPAGATION_COST_MIN..=HOSTED_COST_MAX`, as lxmd clamps low costs.
pub fn hosted_cost(cost: f64) -> Option<f64> {
    if !cost.is_finite() {
        return None;
    }
    quantize_cost(cost.clamp(PROPAGATION_COST_MIN, HOSTED_COST_MAX)).ok()
}

pub fn hosted_flex(flex: f64) -> Option<f64> {
    flex.is_finite()
        .then(|| flex.round().clamp(0.0, HOSTED_FLEX_MAX))
}

pub fn inbound_cost(cost: f64) -> Option<f64> {
    if !(0.0..=STAMP_COST_CAP).contains(&cost) {
        return None;
    }
    quantize_cost(cost).ok()
}

/// The lowest stamp value the hosted inbox stores, as lxmd: the cost less its tolerance.
pub fn min_accepted(cost: f64, flex: f64) -> f64 {
    (cost - flex).max(0.0)
}

/// Shortest decimal that reads back exactly; whole costs stay integer strings.
pub fn to_setting(cost: f64) -> String {
    cost.to_string()
}

fn parse(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredCosts {
    pub hosted_cost: f64,
    pub hosted_flex: f64,
    pub inbound_cost: f64,
}

/// Reads the saved costs; the first start moves a saved old default of 16 to LXMF's 22.5.
pub fn load(pool: &DbPool) -> StoredCosts {
    let stored = db::get_setting(pool, HOSTED_COST_KEY).and_then(|v| parse(&v));
    let mut hosted = stored.and_then(hosted_cost).unwrap_or(PROPAGATION_COST);
    if db::get_setting(pool, LXMF_DEFAULT_MARKER_KEY).is_none() {
        if stored == Some(OLD_HOSTED_DEFAULT) {
            hosted = PROPAGATION_COST;
            db::set_setting(pool, HOSTED_COST_KEY, &to_setting(hosted));
        }
        db::set_setting(pool, LXMF_DEFAULT_MARKER_KEY, "1");
    }
    StoredCosts {
        hosted_cost: hosted,
        hosted_flex: db::get_setting(pool, HOSTED_FLEX_KEY)
            .and_then(|v| parse(&v))
            .and_then(hosted_flex)
            .unwrap_or(PROPAGATION_COST_FLEX),
        inbound_cost: db::get_setting(pool, INBOUND_COST_KEY)
            .and_then(|v| parse(&v))
            .and_then(|v| quantize_cost(v).ok())
            .unwrap_or(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().unwrap();
        let pool = db::init_pool(dir.path()).unwrap();
        db::init_schema(&pool).unwrap();
        (dir, pool)
    }

    #[test]
    fn hosted_cost_clamps_and_quantizes() {
        assert_eq!(hosted_cost(8.0), Some(13.0));
        assert_eq!(hosted_cost(12.0), Some(13.0));
        assert_eq!(hosted_cost(22.5), Some(22.5));
        assert_eq!(hosted_cost(255.0), Some(HOSTED_COST_MAX));
        assert_eq!(hosted_cost(20.001), Some(20.0));
        assert_eq!(hosted_cost(20.003), Some(20.0 + 1.0 / 256.0));
        assert_eq!(hosted_cost(f64::NAN), None);
        assert_eq!(hosted_cost(f64::INFINITY), None);
    }

    #[test]
    fn flex_is_whole_steps_up_to_six() {
        assert_eq!(hosted_flex(2.6), Some(3.0));
        assert_eq!(hosted_flex(-1.0), Some(0.0));
        assert_eq!(hosted_flex(9.0), Some(6.0));
        assert_eq!(hosted_flex(f64::NAN), None);
    }

    #[test]
    fn inbound_cost_is_finite_within_the_cap() {
        assert_eq!(inbound_cost(0.0), Some(0.0));
        assert_eq!(inbound_cost(8.5), Some(8.5));
        assert_eq!(inbound_cost(STAMP_COST_CAP), Some(STAMP_COST_CAP));
        assert_eq!(inbound_cost(STAMP_COST_CAP + 1.0), None);
        assert_eq!(inbound_cost(-1.0), None);
        assert_eq!(inbound_cost(f64::NAN), None);
    }

    #[test]
    fn nothing_saved_gives_lxmf_defaults() {
        let (_dir, pool) = pool();
        assert_eq!(
            load(&pool),
            StoredCosts {
                hosted_cost: 22.5,
                hosted_flex: 3.0,
                inbound_cost: 0.0
            }
        );
    }

    #[test]
    fn the_old_default_moves_once() {
        let (_dir, pool) = pool();
        db::set_setting(&pool, HOSTED_COST_KEY, "16");
        assert_eq!(load(&pool).hosted_cost, 22.5);
        assert_eq!(
            db::get_setting(&pool, HOSTED_COST_KEY).as_deref(),
            Some("22.5")
        );

        // A 16 chosen after the move stays.
        db::set_setting(&pool, HOSTED_COST_KEY, "16");
        assert_eq!(load(&pool).hosted_cost, 16.0);
        assert_eq!(
            db::get_setting(&pool, HOSTED_COST_KEY).as_deref(),
            Some("16")
        );
    }

    #[test]
    fn other_saved_costs_stay() {
        for (saved, effective) in [("12", 13.0), ("20", 20.0), ("23.25", 23.25)] {
            let (_dir, pool) = pool();
            db::set_setting(&pool, HOSTED_COST_KEY, saved);
            assert_eq!(load(&pool).hosted_cost, effective, "{saved}");
            assert_eq!(
                db::get_setting(&pool, HOSTED_COST_KEY).as_deref(),
                Some(saved)
            );
        }
    }

    #[test]
    fn saved_decimals_and_old_integers_read_back() {
        let (_dir, pool) = pool();
        db::set_setting(&pool, HOSTED_FLEX_KEY, "5");
        db::set_setting(&pool, INBOUND_COST_KEY, "8");
        let costs = load(&pool);
        assert_eq!((costs.hosted_flex, costs.inbound_cost), (5.0, 8.0));
        db::set_setting(&pool, INBOUND_COST_KEY, &to_setting(8.25));
        assert_eq!(load(&pool).inbound_cost, 8.25);
        assert_eq!(to_setting(13.0 + 1.0 / 256.0), "13.00390625");
    }
}
