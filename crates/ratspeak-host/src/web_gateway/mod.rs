//! Opt-in LAN transport for the existing Messenger. No listener, certificate
//! generation or asset load occurs until the owner enables Browser access.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ratspeak_api::browser::BrowserTransport;
use ratspeak_runtime::browser_access::{BrowserConfiguration, listen_address, public_origin};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::browser::RemoteMessenger;
use crate::events::EventBus;
use crate::server::Server;
use crate::state::AppState;

mod assets;
mod listener;
mod routes;
mod tls;
mod websocket;

#[cfg(test)]
mod tests;

pub const WEB_PROTOCOL: u8 = 1;

struct Context {
    state: Arc<AppState>,
    remote: Arc<RemoteMessenger>,
    bus: Arc<EventBus>,
    configuration: BrowserConfiguration,
    origin: String,
    authority: String,
    assets: assets::Assets,
    stopped: watch::Receiver<bool>,
}

impl Context {
    fn transport(&self) -> BrowserTransport {
        self.configuration.settings.transport
    }
}

pub struct GatewayTask(tokio::task::JoinHandle<()>);

impl GatewayTask {
    pub fn spawn(state: Arc<AppState>, bus: Arc<EventBus>, server: Arc<Server>) -> Self {
        Self(tokio::spawn(run(state, bus, server)))
    }

    pub async fn join(self) {
        let _ = self.0.await;
    }
}

async fn run(state: Arc<AppState>, bus: Arc<EventBus>, server: Arc<Server>) {
    let mut settings = state.browser_access.subscribe_settings();
    let remote = Arc::new(RemoteMessenger::new(state.clone(), bus.clone()));
    loop {
        if server.is_shutting_down() {
            return;
        }
        let configuration = settings.borrow_and_update().clone();
        if !configuration.settings.enabled {
            tokio::select! {
                _ = server.shutdown_requested() => return,
                changed = settings.changed() => { if changed.is_err() { return; } }
            }
            continue;
        }
        let Some(origin) = public_origin(&configuration.settings).ok() else {
            state.browser_access.listener_state(
                &configuration,
                None,
                Some("The browser address is invalid"),
                None,
                None,
            );
            if wait_retry(&server, &mut settings).await {
                return;
            }
            continue;
        };
        let root = state.config.data_root.clone();
        let options = configuration.settings.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let assets = assets::Assets::load(&options)?;
            let material = tls::Material::load(&root, &options)?;
            Ok::<_, &'static str>((assets, material))
        })
        .await
        .unwrap_or(Err("Browser access setup failed"));
        if server.is_shutting_down() {
            return;
        }
        if settings.has_changed().unwrap_or(true) {
            continue;
        }
        let (assets, material) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                state
                    .browser_access
                    .listener_state(&configuration, None, Some(error), None, None);
                if wait_retry(&server, &mut settings).await {
                    return;
                }
                continue;
            }
        };
        let address = match listen_address(&configuration.settings) {
            Ok(address) => address,
            Err(_) => {
                state.browser_access.listener_state(
                    &configuration,
                    None,
                    Some("The listening address is invalid"),
                    None,
                    None,
                );
                if wait_retry(&server, &mut settings).await {
                    return;
                }
                continue;
            }
        };
        let tcp = match TcpListener::bind(address).await {
            Ok(tcp) => tcp,
            Err(_) => {
                state.browser_access.listener_state(
                    &configuration,
                    None,
                    Some("The browser port could not be opened; choose another address or port"),
                    None,
                    None,
                );
                if wait_retry(&server, &mut settings).await {
                    return;
                }
                continue;
            }
        };
        let tls_configuration = material
            .as_ref()
            .map(|material| material.configuration.clone());
        let fingerprint = material
            .as_ref()
            .map(|material| material.fingerprint.clone());
        let public_certificate = material
            .as_ref()
            .and_then(|material| material.public_certificate.clone());
        let (stop, stopped) = watch::channel(false);
        let authority = origin
            .split_once("://")
            .map(|(_, authority)| authority.to_owned())
            .unwrap_or_default();
        let context = Arc::new(Context {
            state: state.clone(),
            remote: remote.clone(),
            bus: bus.clone(),
            configuration: configuration.clone(),
            origin: origin.clone(),
            authority,
            assets,
            stopped: stopped.clone(),
        });
        let router = routes::router(context);
        let listener = listener::GatewayListener::new(tcp, tls_configuration);
        let mut serving = tokio::spawn(listener.serve(router, stopped));
        state.browser_access.listener_state(
            &configuration,
            Some(origin.clone()),
            None,
            fingerprint,
            public_certificate,
        );
        let (tls_failed, mut failures) = watch::channel(None::<&'static str>);
        let material = material.map(|material| Arc::new(Mutex::new(material)));
        let renewer = material.map(|material| {
            let (state, configuration, origin) =
                (state.clone(), configuration.clone(), origin.clone());
            let stopped = stop.subscribe();
            tokio::spawn(renew(
                state,
                configuration,
                origin,
                material,
                stopped,
                tls_failed.clone(),
            ))
        });
        let mut joined = false;
        let mut stopping = false;
        let failure = tokio::select! {
            _ = server.shutdown_requested() => { stopping = true; None },
            _ = settings.changed() => None,
            _ = failures.changed() => *failures.borrow_and_update(),
            _ = &mut serving => { joined = true; Some("Browser access stopped unexpectedly") },
        };
        stop.send_replace(true);
        state
            .browser_access
            .listener_state(&configuration, None, failure, None, None);
        if !joined
            && tokio::time::timeout(Duration::from_secs(2), &mut serving)
                .await
                .is_err()
        {
            serving.abort();
            let _ = serving.await;
        }
        if let Some(renewer) = renewer {
            let _ = renewer.await;
        }
        if stopping {
            return;
        }
        if failure.is_some() && wait_retry(&server, &mut settings).await {
            return;
        }
    }
}

async fn wait_retry(server: &Server, settings: &mut watch::Receiver<BrowserConfiguration>) -> bool {
    tokio::select! {
        _ = server.shutdown_requested() => true,
        _ = settings.changed() => false,
        _ = tokio::time::sleep(Duration::from_secs(30)) => false,
    }
}

async fn renew(
    state: Arc<AppState>,
    configuration: BrowserConfiguration,
    origin: String,
    material: Arc<Mutex<tls::Material>>,
    mut stopped: watch::Receiver<bool>,
    failure: watch::Sender<Option<&'static str>>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(60));
    interval.tick().await;
    loop {
        tokio::select! {
            _ = stopped.changed() => return,
            _ = interval.tick() => {
                let material = material.clone();
                let refreshed = tokio::task::spawn_blocking(move || {
                    let mut material = material.lock().map_err(|_| "TLS certificate state is unavailable")?;
                    material.refresh()?;
                    Ok::<_, &'static str>((material.fingerprint.clone(), material.public_certificate.clone()))
                }).await.unwrap_or(Err("The HTTPS certificate could not be renewed"));
                match refreshed {
                    Ok((fingerprint, public)) => state.browser_access.listener_state(&configuration, Some(origin.clone()), None, Some(fingerprint), public),
                    Err(error) => { failure.send_replace(Some(error)); return; }
                }
            }
        }
    }
}
