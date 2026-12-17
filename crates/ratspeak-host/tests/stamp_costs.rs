//! Decimal Offline Inbox and inbound stamp costs through the host's commands,
//! for apps that send the exact fields and for API 1.x apps that send integers.

use std::sync::Arc;

use ratspeak_host::{
    Reply, config::DashboardConfig, db, dispatch, lxmf::LxmfManager, state::AppState,
};
use serde_json::{Value, json};

struct Fixture {
    state: Arc<AppState>,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with_settings(&[])
    }

    /// A host whose profile was saved with `settings` before its first start.
    fn with_settings(settings: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        ratspeak_runtime::lxmf::initialize_storage_namespace(dir.path()).unwrap();
        let pool = db::init_pool(dir.path()).unwrap();
        db::init_schema(&pool).unwrap();
        for (key, value) in settings {
            db::set_setting(&pool, key, value);
        }
        let state = Self::state(&dir, pool);
        Self { state, dir }
    }

    fn state(dir: &tempfile::TempDir, pool: db::DbPool) -> Arc<AppState> {
        let state = Arc::new(AppState::new(
            DashboardConfig::new(dir.path().to_owned()),
            pool,
            Arc::new(ratspeak_common::NoopEmitter),
        ));
        *state.lxmf.lock().unwrap() =
            Some(LxmfManager::load_or_create(dir.path(), None, None).unwrap());
        state
    }

    fn restart(&self) -> Arc<AppState> {
        Self::state(&self.dir, self.state.db.clone())
    }

    async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        match dispatch(self.state.clone(), name, json!({ "args": args })).await {
            Ok(Reply::Json(value) | Reply::Held(value, _)) => Ok(value),
            Ok(Reply::Binary(_)) => panic!("{name} answered in bytes"),
            Err(error) => Err(error.message),
        }
    }

    fn setting(&self, key: &str) -> Option<String> {
        db::get_setting(&self.state.db, key)
    }

    /// The router's propagation cost and flex, and those its announce carries.
    fn router_costs(&self) -> ((f64, f64), (f64, f64)) {
        let lxmf = self.state.lxmf.lock().unwrap();
        let router = &lxmf.as_ref().unwrap().router;
        let announced =
            lxmf_core::handlers::parse_pn_announce_data(&router.get_propagation_node_app_data())
                .unwrap();
        (
            (
                router.config.propagation_stamp_cost,
                router.config.propagation_stamp_flex,
            ),
            (announced.stamp_cost, announced.stamp_flex),
        )
    }

    fn inbound_router_cost(&self) -> Option<f64> {
        let lxmf = self.state.lxmf.lock().unwrap();
        lxmf.as_ref().unwrap().router.config.stamp_cost
    }
}

#[tokio::test]
async fn a_fresh_host_reports_lxmf_defaults_in_both_fields() {
    let f = Fixture::new();
    let status = f.call("api_propagation", json!(null)).await.unwrap();
    assert_eq!(status["local_node_stamp_cost"], 23);
    assert_eq!(status["local_node_stamp_cost_exact"], 22.5);
    assert_eq!(status["local_node_stamp_flex"], 3.0);
    assert_eq!(status["required_stamp_cost"], 0);
    assert_eq!(status["required_stamp_cost_exact"], 0.0);
}

#[tokio::test]
async fn an_old_apps_integer_cost_is_clamped_to_the_lxmf_minimum() {
    let f = Fixture::new();
    for (sent, exact) in [(8, 13.0_f64), (12, 13.0), (20, 20.0), (200, 26.0)] {
        let status = f
            .call(
                "set_propagation_hosting",
                json!({ "enabled": false, "stamp_cost": sent }),
            )
            .await
            .unwrap();
        assert_eq!(status["local_node_stamp_cost_exact"], exact, "{sent}");
        assert_eq!(
            status["local_node_stamp_cost"],
            exact.ceil() as u8,
            "{sent}"
        );
        assert_eq!(f.router_costs().0.0, exact, "{sent}");
    }
    assert_eq!(
        f.setting("propagation_node_stamp_cost").as_deref(),
        Some("26")
    );
}

#[tokio::test]
async fn the_exact_cost_wins_and_persists_as_a_decimal() {
    let f = Fixture::new();
    let status = f
        .call(
            "set_propagation_hosting",
            json!({ "enabled": false, "stamp_cost": 16, "stamp_cost_exact": 22.75 }),
        )
        .await
        .unwrap();
    assert_eq!(status["local_node_stamp_cost"], 23);
    assert_eq!(status["local_node_stamp_cost_exact"], 22.75);
    assert_eq!(
        f.setting("propagation_node_stamp_cost").as_deref(),
        Some("22.75")
    );

    // Off the 1/256 grid, it lands on it.
    let status = f
        .call(
            "set_propagation_hosting",
            json!({ "enabled": false, "stamp_cost_exact": 20.003 }),
        )
        .await
        .unwrap();
    assert_eq!(status["local_node_stamp_cost_exact"], 20.0 + 1.0 / 256.0);

    // An old app's toggle without a cost keeps it.
    f.call("set_propagation_hosting", json!({ "enabled": false }))
        .await
        .unwrap();
    let restarted = f.restart();
    let cost = restarted
        .propagation_node_stamp_cost
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(cost, 20.0 + 1.0 / 256.0);
}

#[tokio::test]
async fn flex_reaches_the_router_and_its_announce() {
    let f = Fixture::new();
    assert_eq!(f.router_costs(), ((22.5, 3.0), (22.5, 3.0)));
    let status = f
        .call(
            "set_propagation_hosting",
            json!({ "enabled": false, "stamp_cost_exact": 24.5, "stamp_flex": 4.6 }),
        )
        .await
        .unwrap();
    assert_eq!(status["local_node_stamp_flex"], 5.0);
    assert_eq!(f.router_costs(), ((24.5, 5.0), (24.5, 5.0)));
    assert_eq!(f.state.propagation_min_accepted_stamp_cost(), 19.5);
    assert_eq!(
        f.setting("propagation_stamp_cost_flexibility").as_deref(),
        Some("5")
    );

    let status = f
        .call(
            "set_propagation_hosting",
            json!({ "enabled": false, "stamp_flex": 9 }),
        )
        .await
        .unwrap();
    assert_eq!(status["local_node_stamp_flex"], 6.0);
    assert_eq!(status["local_node_stamp_cost_exact"], 24.5);

    // An old app's call leaves flex as it is.
    f.call(
        "set_propagation_hosting",
        json!({ "enabled": false, "stamp_cost": 20 }),
    )
    .await
    .unwrap();
    assert_eq!(f.router_costs(), ((20.0, 6.0), (20.0, 6.0)));
    let restarted = f.restart();
    assert_eq!(
        restarted
            .propagation_stamp_flex
            .load(std::sync::atomic::Ordering::Relaxed),
        6.0
    );
}

#[tokio::test]
async fn inbound_costs_take_the_exact_field_first() {
    let f = Fixture::new();
    let status = f
        .call(
            "set_stamp_settings",
            json!({ "enforce": true, "required_cost": 8 }),
        )
        .await
        .unwrap();
    assert_eq!(status["required_stamp_cost"], 8);
    assert_eq!(status["required_stamp_cost_exact"], 8.0);
    assert_eq!(f.inbound_router_cost(), Some(8.0));

    let status = f
        .call(
            "set_stamp_settings",
            json!({ "enforce": true, "required_cost": 12, "required_cost_exact": 8.5 }),
        )
        .await
        .unwrap();
    assert_eq!(status["required_stamp_cost"], 9);
    assert_eq!(status["required_stamp_cost_exact"], 8.5);
    assert_eq!(f.inbound_router_cost(), Some(8.5));
    assert_eq!(f.setting("required_stamp_cost").as_deref(), Some("8.5"));

    assert!(
        f.call(
            "set_stamp_settings",
            json!({ "enforce": true, "required_cost_exact": 100.5 }),
        )
        .await
        .is_err()
    );
    assert!(
        f.call(
            "set_stamp_settings",
            json!({ "enforce": true, "required_cost_exact": -1 }),
        )
        .await
        .is_err()
    );
    assert_eq!(f.inbound_router_cost(), Some(8.5));

    // Off by default (D6), and off again without a cost.
    f.call("set_stamp_settings", json!({ "enforce": false }))
        .await
        .unwrap();
    assert_eq!(f.inbound_router_cost(), None);
}

#[test]
fn the_old_default_moves_to_lxmfs_once() {
    let f = Fixture::with_settings(&[("propagation_node_stamp_cost", "16")]);
    let cost = |state: &AppState| {
        state
            .propagation_node_stamp_cost
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    assert_eq!(cost(&f.state), 22.5);
    assert_eq!(
        f.setting("propagation_node_stamp_cost").as_deref(),
        Some("22.5")
    );

    // A 16 chosen later is the user's.
    db::set_setting(&f.state.db, "propagation_node_stamp_cost", "16");
    assert_eq!(cost(&f.restart()), 16.0);
    assert_eq!(
        f.setting("propagation_node_stamp_cost").as_deref(),
        Some("16")
    );

    for (saved, effective) in [("12", 13.0), ("20", 20.0)] {
        let f = Fixture::with_settings(&[("propagation_node_stamp_cost", saved)]);
        assert_eq!(cost(&f.state), effective, "{saved}");
        assert_eq!(
            f.setting("propagation_node_stamp_cost").as_deref(),
            Some(saved)
        );
    }
}
