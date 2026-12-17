//! A staged unlock secret against real runtimes. Reticulum runs with no
//! interfaces and shares no instance; runtimes take process-wide locks, so
//! these tests live in their own binary.

use std::sync::Arc;

use ratspeak_runtime::config::DashboardConfig;
use ratspeak_runtime::db;
use ratspeak_runtime::state::AppState;

const PASSCODE: &str = "correct horse";

struct Fixture {
    state: Arc<AppState>,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let data_root = root.path().to_path_buf();
        ratspeak_runtime::lxmf::initialize_storage_namespace(&data_root).unwrap();
        let rns_dir = data_root.join("rns");
        std::fs::create_dir_all(&rns_dir).unwrap();
        std::fs::write(
            rns_dir.join("config"),
            "[reticulum]\nshare_instance = No\nenable_transport = No\n\n[interfaces]\n",
        )
        .unwrap();
        let config = DashboardConfig {
            data_dir: data_root.join(".ratspeak"),
            data_root,
            rns_config_dir: rns_dir,
            rns_config_dir_overridden: true,
            max_log_entries: 20,
        };
        let pool = db::init_pool(&config.data_root).unwrap();
        db::init_schema(&pool).unwrap();
        let state = Arc::new(AppState::new(
            config,
            pool,
            Arc::new(ratspeak_common::NoopEmitter),
        ));
        Self { state, _root: root }
    }

    /// A passcode identity on disk and in the identity table, not active.
    fn protected(&self, nickname: &str) -> String {
        let key = rns_identity::identity::Identity::new()
            .get_private_key()
            .unwrap()
            .to_vec();
        let hash = ratspeak_runtime::lxmf::LxmfManager::import_identity_to_data_dir(
            &self.state.config.data_dir,
            &key,
            nickname,
            &self.state.db,
        )
        .unwrap()
        .0;
        let profile = self.state.config.data_dir.join("identities").join(&hash);
        ratspeak_runtime::vault::protect_identity(&profile, PASSCODE, None).unwrap();
        hash
    }

    async fn launch(&self, identity: &str) {
        db::set_active_identity(&self.state.db, identity).unwrap();
        ratspeak_runtime::init_rns_lxmf(
            Arc::clone(&self.state),
            self.state.config.data_root.clone(),
        )
        .await;
    }

    fn loaded(&self) -> Option<String> {
        self.state
            .lxmf
            .lock()
            .unwrap()
            .as_ref()
            .map(|mgr| mgr.identity_hash.clone())
    }

    async fn stop(&self) {
        ratspeak_runtime::shutdown_rns_lxmf(&self.state)
            .await
            .unwrap();
    }
}

// A secret staged for one identity never opens another, and serves a single
// load.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_staged_secret_opens_only_the_identity_it_was_staged_for() {
    let f = Fixture::new();
    let a = f.protected("A");
    let b = f.protected("B");
    let secret = || ratspeak_api::Secret::new(PASSCODE);

    f.state.stage_pending_hw_pin(&a, secret());
    f.launch(&b).await;
    assert_eq!(f.state.hw_locked_hash().as_deref(), Some(b.as_str()));
    assert!(f.loaded().is_none(), "B opened with A's secret");
    f.stop().await;

    f.launch(&a).await;
    assert_eq!(f.state.hw_locked_hash().as_deref(), Some(a.as_str()));
    assert!(f.loaded().is_none(), "the secret served a second load");
    f.stop().await;

    f.state.stage_pending_hw_pin(&a, secret());
    f.launch(&a).await;
    assert_eq!(f.loaded().as_deref(), Some(a.as_str()));
    f.stop().await;
}
