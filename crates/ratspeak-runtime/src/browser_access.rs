//! Browser authority, independent of HTTP and the native presentation shells.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ratspeak_api::Secret;
use ratspeak_api::browser::{
    BrowserAccessSettings, BrowserAccessStatus, BrowserCertificate, BrowserTransport,
    PairedBrowser, PendingBrowser,
};
use ratspeak_common::session::Session;
use rns_link::clock::ContinuousInstant;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

pub mod policy;

/// Web access is unfinished, so it is hidden for now: the apps show no way in, the host
/// refuses to turn it on and starts no gateway, whatever an earlier build stored. True brings it back.
pub const OFFERED: bool = false;
pub const SETTINGS_KEY: &str = "browser_access";
pub const PAIRING_WINDOW: Duration = Duration::from_secs(300);
pub const SESSION_IDLE: Duration = Duration::from_secs(1800);
pub const SESSION_MAX_AGE: Duration = Duration::from_secs(8 * 3600);
const MAX_PENDING: usize = 8;
const MAX_SESSIONS: usize = 16;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_RATE_SOURCES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserScope {
    pub identity: String,
    pub session: Session,
    pub lock_epoch: u64,
}

#[derive(Clone, Debug)]
pub struct BrowserConfiguration {
    revision: u64,
    pub settings: BrowserAccessSettings,
}

/// Created only after validating the browser's cookie. Never serializable.
#[derive(Clone)]
pub struct BrowserPermit {
    session_id: String,
    verifier: [u8; 32],
}

pub struct PendingTicket {
    pub cookie: Secret,
    pub csrf: Secret,
    pub request: PendingBrowser,
}

pub struct SessionTicket {
    pub cookie: Secret,
    pub csrf: Secret,
    pub permit: BrowserPermit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error("Browser access is disabled")]
    Disabled,
    #[error("Browser access is not ready")]
    NotReady,
    #[error("Open pairing in Ratspeak Core on the host computer")]
    PairingClosed,
    #[error("Too many pairing requests; try again later")]
    Busy,
    #[error("This browser session has ended; pair again on the host computer")]
    Unauthorized,
    #[error("This operation is unavailable to browser clients")]
    Forbidden,
    #[error("{0}")]
    Invalid(&'static str),
}

#[derive(Serialize, Deserialize)]
struct StoredSettings {
    instance_id: String,
    settings: BrowserAccessSettings,
}

struct Pending {
    verifier: [u8; 32],
    csrf: Secret,
    scope: BrowserScope,
    request: PendingBrowser,
    created: ContinuousInstant,
    approved: bool,
}

struct Granted {
    verifier: [u8; 32],
    csrf: Secret,
    scope: BrowserScope,
    label: String,
    transport: BrowserTransport,
    created: ContinuousInstant,
    last_activity: ContinuousInstant,
}

struct Rate {
    start: ContinuousInstant,
    count: u8,
}

impl Rate {
    fn new(now: ContinuousInstant) -> Self {
        Self {
            start: now,
            count: 0,
        }
    }

    fn take(&mut self, now: ContinuousInstant, limit: u8) -> bool {
        if now.duration_since(self.start) >= RATE_WINDOW {
            *self = Self::new(now);
        }
        if self.count >= limit {
            return false;
        }
        self.count += 1;
        true
    }
}

struct Inner {
    instance_id: String,
    revision: u64,
    settings: BrowserAccessSettings,
    scope: Option<BrowserScope>,
    pairing_until: Option<ContinuousInstant>,
    pending: BTreeMap<String, Pending>,
    granted: BTreeMap<String, Granted>,
    sources: BTreeMap<IpAddr, Rate>,
    global_rate: Rate,
    listener: String,
    address: Option<String>,
    error: Option<String>,
    certificate_sha256: Option<String>,
    certificate_pem: Option<String>,
}

impl Inner {
    fn clear_authority(&mut self) {
        self.pairing_until = None;
        self.pending.clear();
        self.granted.clear();
    }

    fn reconcile(&mut self, scope: Option<&BrowserScope>, now: ContinuousInstant) {
        if self.scope.as_ref() != scope {
            self.clear_authority();
            self.scope = scope.cloned();
        }
        if self.pairing_until.is_some_and(|until| now >= until) {
            self.pairing_until = None;
            self.pending.clear();
        }
        self.pending
            .retain(|_, p| now.duration_since(p.created) < PAIRING_WINDOW);
        self.granted.retain(|_, s| {
            now.duration_since(s.created) < SESSION_MAX_AGE
                && now.duration_since(s.last_activity) < SESSION_IDLE
        });
        self.sources
            .retain(|_, r| now.duration_since(r.start) < RATE_WINDOW);
    }

    fn require_ready(&self) -> Result<(), AccessError> {
        if !self.settings.enabled {
            return Err(AccessError::Disabled);
        }
        if self.listener != "ready" {
            return Err(AccessError::NotReady);
        }
        Ok(())
    }
}

pub struct BrowserAccess {
    inner: Mutex<Inner>,
    /// Serializes durable setting changes without holding the authority mutex over I/O.
    pub configuration_lock: tokio::sync::Mutex<()>,
    settings_changed: watch::Sender<BrowserConfiguration>,
    authority_changed: watch::Sender<u64>,
}

impl BrowserAccess {
    pub fn from_stored(stored: Option<&str>) -> Self {
        let loaded = stored.and_then(|s| serde_json::from_str::<StoredSettings>(s).ok());
        let valid =
            loaded.filter(|s| is_hex(&s.instance_id, 32) && validate_settings(&s.settings).is_ok());
        let error = (stored.is_some() && valid.is_none())
            .then(|| "Browser access settings could not be loaded; access is disabled".into());
        let (instance_id, mut settings) = valid
            .map(|s| (s.instance_id, s.settings))
            .unwrap_or_else(|| (opaque_id(), BrowserAccessSettings::default()));
        // A stored "on" stays off while Web access is hidden; the stored choice is kept.
        settings.enabled &= OFFERED;
        let (settings_changed, _) = watch::channel(BrowserConfiguration {
            revision: 1,
            settings: settings.clone(),
        });
        Self {
            inner: Mutex::new(Inner {
                instance_id,
                revision: 1,
                listener: if settings.enabled {
                    "starting"
                } else {
                    "disabled"
                }
                .into(),
                settings,
                scope: None,
                pairing_until: None,
                pending: BTreeMap::new(),
                granted: BTreeMap::new(),
                sources: BTreeMap::new(),
                global_rate: Rate::new(ContinuousInstant::now()),
                address: None,
                error,
                certificate_sha256: None,
                certificate_pem: None,
            }),
            configuration_lock: tokio::sync::Mutex::new(()),
            settings_changed,
            authority_changed: watch::channel(0).0,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poison| {
            let mut inner = poison.into_inner();
            inner.clear_authority();
            self.inner.clear_poison();
            inner
        })
    }

    fn notify(&self) {
        self.authority_changed
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    pub fn subscribe_settings(&self) -> watch::Receiver<BrowserConfiguration> {
        self.settings_changed.subscribe()
    }

    pub fn subscribe_authority(&self) -> watch::Receiver<u64> {
        self.authority_changed.subscribe()
    }

    pub fn settings(&self) -> BrowserAccessSettings {
        self.lock().settings.clone()
    }

    pub fn is_current_configuration(&self, configuration: &BrowserConfiguration) -> bool {
        let inner = self.lock();
        inner.revision == configuration.revision && inner.settings == configuration.settings
    }

    pub fn serialize_settings(
        &self,
        settings: BrowserAccessSettings,
    ) -> Result<String, AccessError> {
        validate_settings(&settings)?;
        serde_json::to_string(&StoredSettings {
            instance_id: self.lock().instance_id.clone(),
            settings,
        })
        .map_err(|_| AccessError::Invalid("Browser access settings could not be encoded"))
    }

    /// Called only after the setting has durably committed.
    pub fn apply_settings(&self, settings: BrowserAccessSettings) -> Result<(), AccessError> {
        validate_settings(&settings)?;
        let revision = {
            let mut inner = self.lock();
            if inner.settings == settings {
                return Ok(());
            }
            inner.clear_authority();
            inner.settings = settings.clone();
            inner.revision = inner.revision.wrapping_add(1);
            inner.listener = if settings.enabled {
                "starting"
            } else {
                "disabled"
            }
            .into();
            inner.address = None;
            inner.error = None;
            inner.certificate_sha256 = None;
            inner.certificate_pem = None;
            inner.revision
        };
        self.settings_changed
            .send_replace(BrowserConfiguration { revision, settings });
        self.notify();
        Ok(())
    }

    /// A listener reports its actual bind result; an obsolete bind cannot publish readiness.
    pub fn listener_state(
        &self,
        configuration: &BrowserConfiguration,
        address: Option<String>,
        error: Option<&'static str>,
        certificate_sha256: Option<String>,
        certificate_pem: Option<String>,
    ) {
        let mut inner = self.lock();
        let settings = &configuration.settings;
        if inner.revision != configuration.revision || &inner.settings != settings {
            return;
        }
        inner.listener = if !settings.enabled {
            "disabled"
        } else if error.is_some() {
            "failed"
        } else if address.is_some() {
            "ready"
        } else {
            "starting"
        }
        .into();
        inner.address = address;
        inner.error = error.map(str::to_owned);
        inner.certificate_sha256 = certificate_sha256;
        inner.certificate_pem = certificate_pem;
        if inner.listener != "ready" {
            inner.clear_authority();
        }
        drop(inner);
        self.notify();
    }

    pub fn invalidate(&self) {
        self.lock().clear_authority();
        self.notify();
    }

    pub fn cookie_name(&self, transport: BrowserTransport, pending: bool) -> String {
        let inner = self.lock();
        let prefix = if transport == BrowserTransport::Http {
            "rs_http_"
        } else {
            "__Host-rs_"
        };
        format!(
            "{prefix}{}_{}",
            inner.instance_id,
            if pending { "pending" } else { "session" }
        )
    }

    pub fn status(&self, scope: Option<&BrowserScope>) -> BrowserAccessStatus {
        let now = ContinuousInstant::now();
        let mut inner = self.lock();
        inner.reconcile(scope, now);
        BrowserAccessStatus {
            available: false,
            settings: inner.settings.clone(),
            listener: inner.listener.clone(),
            address: inner.address.clone(),
            address_qr_svg: None,
            error: inner.error.clone(),
            certificate_sha256: inner.certificate_sha256.clone(),
            certificate_pem: inner.certificate_pem.clone(),
            pairing_remaining_seconds: inner
                .pairing_until
                .map_or(0, |until| until.duration_since(now).as_secs()),
            pending: inner
                .pending
                .values()
                .filter(|p| !p.approved)
                .map(|p| {
                    let mut view = p.request.clone();
                    view.expires_in_seconds = PAIRING_WINDOW
                        .saturating_sub(now.duration_since(p.created))
                        .min(
                            inner
                                .pairing_until
                                .map_or(Duration::ZERO, |until| until.duration_since(now)),
                        )
                        .as_secs();
                    view
                })
                .collect(),
            browsers: inner
                .granted
                .iter()
                .map(|(id, s)| PairedBrowser {
                    session_id: id.clone(),
                    label: s.label.clone(),
                    transport: s.transport,
                    idle_seconds: now.duration_since(s.last_activity).as_secs(),
                    expires_in_seconds: SESSION_MAX_AGE
                        .saturating_sub(now.duration_since(s.created))
                        .as_secs(),
                })
                .collect(),
        }
    }

    pub fn open_pairing(&self, scope: &BrowserScope) -> Result<(), AccessError> {
        let now = ContinuousInstant::now();
        let mut inner = self.lock();
        inner.reconcile(Some(scope), now);
        inner.require_ready()?;
        inner.pending.clear();
        inner.pairing_until = Some(now + PAIRING_WINDOW);
        drop(inner);
        self.notify();
        Ok(())
    }

    pub fn close_pairing(&self) {
        let mut inner = self.lock();
        inner.pairing_until = None;
        inner.pending.clear();
        drop(inner);
        self.notify();
    }

    pub fn request_pairing(
        &self,
        scope: &BrowserScope,
        source: IpAddr,
        label: &str,
        transport: BrowserTransport,
    ) -> Result<PendingTicket, AccessError> {
        if label.chars().count() > 64 || label.chars().any(char::is_control) {
            return Err(AccessError::Invalid(
                "Use a browser name of at most 64 characters",
            ));
        }
        let now = ContinuousInstant::now();
        let mut inner = self.lock();
        inner.reconcile(Some(scope), now);
        inner.require_ready()?;
        if transport != inner.settings.transport {
            return Err(AccessError::Unauthorized);
        }
        if inner.pairing_until.is_none() {
            return Err(AccessError::PairingClosed);
        }
        if inner.pending.len() >= MAX_PENDING || inner.granted.len() >= MAX_SESSIONS {
            return Err(AccessError::Busy);
        }
        if !inner.sources.contains_key(&source) && inner.sources.len() >= MAX_RATE_SOURCES {
            return Err(AccessError::Busy);
        }
        if !inner.global_rate.take(now, 20) {
            return Err(AccessError::Busy);
        }
        if !inner
            .sources
            .entry(source)
            .or_insert_with(|| Rate::new(now))
            .take(now, 5)
        {
            return Err(AccessError::Busy);
        }
        let cookie = secret();
        let csrf = secret();
        let code = u32::from_be_bytes(rns_crypto::random::random_32()[..4].try_into().unwrap())
            % 1_000_000;
        let request = PendingBrowser {
            request_id: opaque_id(),
            comparison_code: format!("{code:06}"),
            label: if label.trim().is_empty() {
                "Browser".into()
            } else {
                label.trim().into()
            },
            transport,
            expires_in_seconds: inner.pairing_until.unwrap().duration_since(now).as_secs(),
        };
        inner.pending.insert(
            request.request_id.clone(),
            Pending {
                verifier: verifier(cookie.expose())?,
                csrf: csrf.clone(),
                scope: scope.clone(),
                request: request.clone(),
                created: now,
                approved: false,
            },
        );
        drop(inner);
        self.notify();
        Ok(PendingTicket {
            cookie,
            csrf,
            request,
        })
    }

    pub fn approve(&self, scope: &BrowserScope, request_id: &str) -> Result<(), AccessError> {
        let mut inner = self.lock();
        let now = ContinuousInstant::now();
        inner.reconcile(Some(scope), now);
        inner.require_ready()?;
        let pending = inner
            .pending
            .get_mut(request_id)
            .ok_or(AccessError::Unauthorized)?;
        if &pending.scope != scope {
            return Err(AccessError::Unauthorized);
        }
        pending.approved = true;
        drop(inner);
        self.notify();
        Ok(())
    }

    pub fn deny(&self, request_id: &str) {
        self.lock().pending.remove(request_id);
        self.notify();
    }

    /// Polling reveals only this request's state, never a session credential.
    pub fn pending_status(
        &self,
        scope: &BrowserScope,
        cookie: &str,
        transport: BrowserTransport,
    ) -> Result<(PendingBrowser, bool, Secret), AccessError> {
        let digest = verifier(cookie)?;
        let mut inner = self.lock();
        let now = ContinuousInstant::now();
        inner.reconcile(Some(scope), now);
        inner.require_ready()?;
        let pending = inner
            .pending
            .values()
            .find(|p| p.verifier == digest && p.request.transport == transport)
            .ok_or(AccessError::Unauthorized)?;
        let mut request = pending.request.clone();
        request.expires_in_seconds = PAIRING_WINDOW
            .saturating_sub(now.duration_since(pending.created))
            .min(
                inner
                    .pairing_until
                    .map_or(Duration::ZERO, |until| until.duration_since(now)),
            )
            .as_secs();
        Ok((request, pending.approved, pending.csrf.clone()))
    }

    pub fn exchange(
        &self,
        scope: &BrowserScope,
        cookie: &str,
        csrf: &str,
        transport: BrowserTransport,
    ) -> Result<SessionTicket, AccessError> {
        let digest = verifier(cookie)?;
        let now = ContinuousInstant::now();
        let mut inner = self.lock();
        inner.reconcile(Some(scope), now);
        inner.require_ready()?;
        if inner.granted.len() >= MAX_SESSIONS {
            return Err(AccessError::Busy);
        }
        let id = inner
            .pending
            .iter()
            .find(|(_, p)| p.verifier == digest && p.request.transport == transport)
            .map(|(id, _)| id.clone())
            .ok_or(AccessError::Unauthorized)?;
        let pending = inner.pending.get(&id).unwrap();
        if !pending.approved || !secret_matches(&pending.csrf, csrf) {
            return Err(AccessError::Unauthorized);
        }
        let pending = inner.pending.remove(&id).unwrap();
        let cookie = secret();
        let csrf = secret();
        let id = opaque_id();
        let verifier = verifier(cookie.expose())?;
        inner.granted.insert(
            id.clone(),
            Granted {
                verifier,
                csrf: csrf.clone(),
                scope: scope.clone(),
                label: pending.request.label,
                transport,
                created: now,
                last_activity: now,
            },
        );
        drop(inner);
        self.notify();
        Ok(SessionTicket {
            cookie,
            csrf,
            permit: BrowserPermit {
                session_id: id,
                verifier,
            },
        })
    }

    pub fn authenticate(
        &self,
        scope: &BrowserScope,
        cookie: &str,
        transport: BrowserTransport,
    ) -> Result<(BrowserPermit, Secret), AccessError> {
        let digest = verifier(cookie)?;
        let mut inner = self.lock();
        inner.reconcile(Some(scope), ContinuousInstant::now());
        inner.require_ready()?;
        let (id, session) = inner
            .granted
            .iter()
            .find(|(_, s)| s.verifier == digest && s.transport == transport)
            .ok_or(AccessError::Unauthorized)?;
        Ok((
            BrowserPermit {
                session_id: id.clone(),
                verifier: digest,
            },
            session.csrf.clone(),
        ))
    }

    pub fn check(&self, scope: &BrowserScope, permit: &BrowserPermit) -> Result<(), AccessError> {
        let mut inner = self.lock();
        inner.reconcile(Some(scope), ContinuousInstant::now());
        inner.require_ready()?;
        Self::session(&inner, scope, permit).map(|_| ())
    }

    fn session<'a>(
        inner: &'a Inner,
        scope: &BrowserScope,
        permit: &BrowserPermit,
    ) -> Result<&'a Granted, AccessError> {
        inner
            .granted
            .get(&permit.session_id)
            .filter(|s| s.verifier == permit.verifier && &s.scope == scope)
            .ok_or(AccessError::Unauthorized)
    }

    pub fn check_csrf(
        &self,
        scope: &BrowserScope,
        permit: &BrowserPermit,
        csrf: &str,
    ) -> Result<(), AccessError> {
        let mut inner = self.lock();
        inner.reconcile(Some(scope), ContinuousInstant::now());
        inner.require_ready()?;
        if !secret_matches(&Self::session(&inner, scope, permit)?.csrf, csrf) {
            return Err(AccessError::Unauthorized);
        }
        Ok(())
    }

    /// Remaining idle and absolute time, for clearing the browser even when
    /// it loses the connection that normally reports ended authority.
    pub fn remaining_seconds(
        &self,
        scope: &BrowserScope,
        permit: &BrowserPermit,
    ) -> Result<(u64, u64), AccessError> {
        let now = ContinuousInstant::now();
        let mut inner = self.lock();
        inner.reconcile(Some(scope), now);
        inner.require_ready()?;
        let session = Self::session(&inner, scope, permit)?;
        Ok((
            SESSION_IDLE
                .saturating_sub(now.duration_since(session.last_activity))
                .as_secs(),
            SESSION_MAX_AGE
                .saturating_sub(now.duration_since(session.created))
                .as_secs(),
        ))
    }

    /// Call only for actual user activity, not polling, heartbeats or incoming messages.
    pub fn activity(
        &self,
        scope: &BrowserScope,
        permit: &BrowserPermit,
    ) -> Result<(), AccessError> {
        let mut inner = self.lock();
        let now = ContinuousInstant::now();
        inner.reconcile(Some(scope), now);
        inner.require_ready()?;
        Self::session(&inner, scope, permit)?;
        inner
            .granted
            .get_mut(&permit.session_id)
            .unwrap()
            .last_activity = now;
        Ok(())
    }

    pub fn revoke(&self, session_id: &str) {
        self.lock().granted.remove(session_id);
        self.notify();
    }

    pub fn rename(&self, session_id: &str, label: &str) -> Result<(), AccessError> {
        if label.trim().is_empty()
            || label.chars().count() > 64
            || label.chars().any(char::is_control)
        {
            return Err(AccessError::Invalid(
                "Use a browser name of 1 to 64 characters",
            ));
        }
        let mut inner = self.lock();
        let grant = inner
            .granted
            .get_mut(session_id)
            .ok_or(AccessError::Invalid("This browser session has ended"))?;
        grant.label = label.trim().to_owned();
        drop(inner);
        self.notify();
        Ok(())
    }

    pub fn logout(&self, permit: &BrowserPermit) {
        self.revoke(&permit.session_id);
    }
}

fn secret() -> Secret {
    Secret::new(hex::encode(rns_crypto::random::random_32()))
}
fn opaque_id() -> String {
    hex::encode(rns_crypto::random::random_16())
}
fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn verifier(value: &str) -> Result<[u8; 32], AccessError> {
    if !is_hex(value, 64) {
        return Err(AccessError::Unauthorized);
    }
    Ok(rns_crypto::sha::sha256(value.as_bytes()))
}
fn secret_matches(expected: &Secret, given: &str) -> bool {
    // Fixed-length digests avoid retaining a second copy of the presented token.
    match (verifier(expected.expose()), verifier(given)) {
        (Ok(a), Ok(b)) => a.iter().zip(b).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0,
        _ => false,
    }
}

pub fn validate_settings(settings: &BrowserAccessSettings) -> Result<(), AccessError> {
    let ip = settings
        .listen_ip
        .parse::<IpAddr>()
        .map_err(|_| AccessError::Invalid("Choose a valid local IP address"))?;
    if settings.port == 0 {
        return Err(AccessError::Invalid("Choose a port from 1 to 65535"));
    }
    if settings.transport == BrowserTransport::Http
        && settings.enabled
        && !settings.insecure_http_acknowledged
    {
        return Err(AccessError::Invalid(
            "Acknowledge that HTTP exposes messages, files and session credentials",
        ));
    }
    if settings.transport == BrowserTransport::HttpsProxy && !ip.is_loopback() {
        return Err(AccessError::Invalid(
            "The HTTPS proxy backend must listen on loopback",
        ));
    }
    for path in settings
        .assets_directory
        .iter()
        .chain(match &settings.certificate {
            BrowserCertificate::Provided {
                certificate_path,
                private_key_path,
            } => vec![certificate_path, private_key_path],
            BrowserCertificate::Local => Vec::new(),
        })
    {
        if path.len() > 4096 || !std::path::Path::new(path).is_absolute() || path.contains('\0') {
            return Err(AccessError::Invalid(
                "Choose an absolute local file or directory path",
            ));
        }
    }
    if settings.enabled {
        public_origin(settings)?;
    }
    Ok(())
}

pub fn listen_address(settings: &BrowserAccessSettings) -> Result<SocketAddr, AccessError> {
    Ok(SocketAddr::new(
        settings
            .listen_ip
            .parse()
            .map_err(|_| AccessError::Invalid("Choose a valid local IP address"))?,
        settings.port,
    ))
}

pub fn public_origin(settings: &BrowserAccessSettings) -> Result<String, AccessError> {
    if settings.transport == BrowserTransport::HttpsProxy {
        let url = url::Url::parse(&settings.public_address)
            .map_err(|_| AccessError::Invalid("Enter the exact HTTPS proxy address"))?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(url.path(), "" | "/")
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(AccessError::Invalid(
                "Enter an HTTPS origin without a path, credentials or query",
            ));
        }
        return Ok(url.origin().ascii_serialization());
    }
    let host = if settings.public_address.is_empty() {
        &settings.listen_ip
    } else {
        &settings.public_address
    };
    if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_unspecified()) {
        return Err(AccessError::Invalid(
            "Choose the host's reachable LAN address",
        ));
    }
    let host = match host.parse::<IpAddr>() {
        Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
        Ok(ip) => ip.to_string(),
        Err(_)
            if host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }) =>
        {
            host.to_ascii_lowercase()
        }
        Err(_) => {
            return Err(AccessError::Invalid(
                "Enter a hostname or IP address without a port or path",
            ));
        }
    };
    let scheme = if settings.transport == BrowserTransport::Http {
        "http"
    } else {
        "https"
    };
    let url = url::Url::parse(&format!("{scheme}://{host}:{}", settings.port))
        .map_err(|_| AccessError::Invalid("The browser address is invalid"))?;
    Ok(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests;
