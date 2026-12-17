//! Only in-process Router requests, disposable SQLite/files and cryptography.
//! No Host::start, RNS initialization, TCP bind, serve or listener is used.
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ratspeak_api::browser::BrowserAccessSettings;
use ratspeak_runtime::browser_access::SessionTicket;
use serde_json::{Value, json};
use tokio::sync::watch;
use tower::ServiceExt;

use super::*;

struct Fixture {
    host: crate::browser::tests::Fixture,
    context: Arc<Context>,
    session: SessionTicket,
    _stop: watch::Sender<bool>,
}

fn bundle(directory: &std::path::Path) -> assets::Assets {
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(
        directory.join("index.html"),
        "<html>Shared Messenger</html>",
    )
    .unwrap();
    std::fs::write(directory.join("ratspeak-web.json"), json!({
        "format":1, "api":ratspeak_api::API_VERSION.to_string(), "messenger_version":"1.1.0",
        "files":{"index.html":hex::encode(rns_crypto::sha::sha256(b"<html>Shared Messenger</html>"))}
    }).to_string()).unwrap();
    assets::Assets::from_directory(directory).unwrap()
}

impl Fixture {
    async fn new() -> Self {
        let host = crate::browser::tests::Fixture::new();
        let session = host.pair().await;
        let (stop, stopped) = watch::channel(false);
        let context = Arc::new(Context {
            state: host.state.clone(),
            bus: host.bus.clone(),
            remote: Arc::new(RemoteMessenger::new(host.state.clone(), host.bus.clone())),
            configuration: host
                .state
                .browser_access
                .subscribe_settings()
                .borrow()
                .clone(),
            origin: "https://127.0.0.1:5050".into(),
            authority: "127.0.0.1:5050".into(),
            assets: bundle(&host._root.path().join("web-fixture")),
            stopped,
        });
        Self {
            host,
            context,
            session,
            _stop: stop,
        }
    }

    fn request(&self, method: Method, path: &str, csrf: bool) -> axum::http::request::Builder {
        let name = self
            .host
            .state
            .browser_access
            .cookie_name(BrowserTransport::Https, false);
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, &self.context.authority)
            .header(header::ORIGIN, &self.context.origin)
            .header(
                header::COOKIE,
                format!("{name}={}", self.session.cookie.expose()),
            );
        if csrf {
            builder = builder.header("x-ratspeak-csrf", self.session.csrf.expose());
        }
        builder
    }

    async fn call(&self, name: &str, args: Value, csrf: bool) -> axum::response::Response {
        let request = self
            .request(Method::POST, &format!("/_gateway/call/{name}"), csrf)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(args.to_string()))
            .unwrap();
        routes::router(self.context.clone())
            .oneshot(request)
            .await
            .unwrap()
    }
}

async fn json_body(response: axum::response::Response) -> Value {
    serde_json::from_slice(
        &to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn in_process_requests_require_exact_host_origin_cookie_csrf_and_capability() {
    let f = Fixture::new().await;
    let response = f.call("api_contacts", json!({}), true).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
    assert!(
        response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .split(';')
            .any(|directive| directive.trim() == "script-src 'self'")
    );
    assert_eq!(json_body(response).await, json!([]));
    assert_eq!(
        f.call("api_contacts", json!({}), false).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.call("api_factory_reset", json!({}), true).await.status(),
        StatusCode::FORBIDDEN
    );
    let request = f
        .request(Method::GET, "/_gateway/session", false)
        .header(header::ORIGIN, "https://evil.invalid")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        routes::router(f.context.clone())
            .oneshot(request)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let request = Request::builder()
        .uri("/_gateway/session")
        .header(header::HOST, "evil.invalid")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        routes::router(f.context.clone())
            .oneshot(request)
            .await
            .unwrap()
            .status(),
        StatusCode::MISDIRECTED_REQUEST
    );
    let request = Request::builder()
        .uri("/_gateway/session")
        .header(header::HOST, &f.context.authority)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        routes::router(f.context.clone())
            .oneshot(request)
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let cookie_name = f
        .host
        .state
        .browser_access
        .cookie_name(BrowserTransport::Https, false);
    let request = f
        .request(Method::GET, "/_gateway/session", false)
        .header(header::COOKIE, format!("{cookie_name}=duplicate"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        routes::router(f.context.clone())
            .oneshot(request)
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn an_http_pairing_request_cannot_authorize_itself_and_exchanges_only_once() {
    let f = Fixture::new().await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/_gateway/pair")
        .header(header::HOST, &f.context.authority)
        .header(header::ORIGIN, &f.context.origin)
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(listener::Peer(
            "127.0.0.1:3456".parse().unwrap(),
        )))
        .body(Body::from(
            json!({"label":"Browser <untrusted label>"}).to_string(),
        ))
        .unwrap();
    let response = routes::router(f.context.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    for attribute in [
        "__Host-rs_",
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Path=/",
    ] {
        assert!(cookie.contains(attribute));
    }
    let ticket = json_body(response).await;
    let exchange = || {
        Request::builder()
            .method(Method::POST)
            .uri("/_gateway/exchange")
            .header(header::HOST, &f.context.authority)
            .header(header::ORIGIN, &f.context.origin)
            .header(header::COOKIE, cookie.split(';').next().unwrap())
            .header("x-ratspeak-csrf", ticket["csrf"].as_str().unwrap())
            .body(Body::empty())
            .unwrap()
    };
    assert_ne!(
        routes::router(f.context.clone())
            .oneshot(exchange())
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let scope = f.host.state.browser_scope().unwrap();
    f.host
        .state
        .browser_access
        .approve(&scope, ticket["request"]["request_id"].as_str().unwrap())
        .unwrap();
    let response = routes::router(f.context.clone())
        .oneshot(exchange())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookies = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|h| h.to_str().unwrap())
        .collect::<Vec<_>>();
    assert!(
        cookies
            .iter()
            .any(|c| c.contains("_session=") && !c.contains("Max-Age=0"))
    );
    assert!(
        cookies
            .iter()
            .any(|c| c.contains("_pending=") && c.contains("Max-Age=0"))
    );
    assert_eq!(
        routes::router(f.context.clone())
            .oneshot(exchange())
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn session_and_private_body_are_invalid_after_revoke_or_configuration_change() {
    let f = Fixture::new().await;
    let request = f
        .request(Method::GET, "/_gateway/session", false)
        .body(Body::empty())
        .unwrap();
    let response = routes::router(f.context.clone())
        .oneshot(request)
        .await
        .unwrap();
    let session = json_body(response).await;
    assert_eq!(session["protocol"], WEB_PROTOCOL);
    assert_eq!(
        session["identity"]["active"],
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    assert!(
        session["events"]
            .as_array()
            .unwrap()
            .contains(&json!("storage_error"))
    );
    assert!(
        !session["commands"]
            .as_array()
            .unwrap()
            .contains(&json!("approve_browser"))
    );
    let response = f.call("api_contacts", json!({}), true).await;
    f.host.state.browser_access.logout(&f.session.permit);
    assert!(
        to_bytes(response.into_body(), 1024).await.is_err(),
        "a reply queued before revoke cannot leak its buffered body"
    );
    f.host
        .state
        .browser_access
        .apply_settings(BrowserAccessSettings::default())
        .unwrap();
    assert_eq!(
        f.call("api_contacts", json!({}), true).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[test]
fn bundle_manifest_rejects_changed_assets_wrong_api_and_path_escape() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("bundle");
    let _assets = bundle(&directory);
    std::fs::write(directory.join("index.html"), "modified").unwrap();
    assert!(assets::Assets::from_directory(&directory).is_err());
    for manifest in [
        json!({"format":1,"api":"99.0","messenger_version":"1","files":{"index.html":"00"}}),
        json!({"format":1,"api":ratspeak_api::API_VERSION.to_string(),"messenger_version":"1","files":{"index.html":"00","../outside":"00"}}),
    ] {
        std::fs::write(directory.join("ratspeak-web.json"), manifest.to_string()).unwrap();
        assert!(assets::Assets::from_directory(&directory).is_err());
    }
}

#[test]
fn local_tls_trust_is_unique_reused_and_replaced_without_a_listener() {
    use rustls::client::danger::ServerCertVerifier;
    use rustls::pki_types::{ServerName, UnixTime, pem::PemObject};
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let settings = BrowserAccessSettings::default();
    let material = tls::Material::load(first.path(), &settings)
        .unwrap()
        .unwrap();
    let public = material.public_certificate.as_ref().unwrap();
    let root = rustls::pki_types::CertificateDer::from_pem_slice(public.as_bytes()).unwrap();
    let mut store = rustls::RootCertStore::empty();
    store.add(root).unwrap();
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
        Arc::new(store),
        Arc::new(rustls::crypto::ring::default_provider()),
    )
    .build()
    .unwrap();
    // Resolver material is exercised directly; no TLS handshake or socket.
    let local = tls::test_chain(&material);
    verifier
        .verify_server_cert(
            &local[0],
            &local[1..],
            &ServerName::try_from("127.0.0.1").unwrap(),
            &[],
            UnixTime::now(),
        )
        .unwrap();
    assert!(
        verifier
            .verify_server_cert(
                &local[0],
                &local[1..],
                &ServerName::try_from("evil.invalid").unwrap(),
                &[],
                UnixTime::now()
            )
            .is_err()
    );
    assert_eq!(
        material.fingerprint,
        tls::Material::load(first.path(), &settings)
            .unwrap()
            .unwrap()
            .fingerprint
    );
    assert_ne!(
        material.fingerprint,
        tls::Material::load(second.path(), &settings)
            .unwrap()
            .unwrap()
            .fingerprint
    );
    let replacement = BrowserAccessSettings {
        local_certificate_generation: 1,
        ..settings
    };
    assert_ne!(
        material.fingerprint,
        tls::Material::load(first.path(), &replacement)
            .unwrap()
            .unwrap()
            .fingerprint
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let directory = first.path().join("browser-access/tls");
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            assert_eq!(
                std::fs::metadata(entry.path())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(entry.path().join("ca-key.pem"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
}

#[test]
fn supplied_tls_rejects_expiry_future_dates_wrong_names_and_wrong_keys_without_a_listener() {
    use ratspeak_api::browser::BrowserCertificate;
    use time::{Duration, OffsetDateTime};
    let root = tempfile::tempdir().unwrap();
    let certificate_path = root.path().join("server.pem");
    let private_key_path = root.path().join("server-key.pem");
    let settings = BrowserAccessSettings {
        certificate: BrowserCertificate::Provided {
            certificate_path: certificate_path.to_str().unwrap().into(),
            private_key_path: private_key_path.to_str().unwrap().into(),
        },
        ..Default::default()
    };
    for case in ["valid", "expired", "future", "wrong_name", "wrong_key"] {
        let name = if case == "wrong_name" {
            "127.0.0.2"
        } else {
            "127.0.0.1"
        };
        let mut params = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
        let now = OffsetDateTime::now_utc();
        params.not_before = now - Duration::days(1);
        params.not_after = now + Duration::days(30);
        if case == "expired" {
            params.not_before = now - Duration::days(2);
            params.not_after = now - Duration::days(1);
        }
        if case == "future" {
            params.not_before = now + Duration::days(1);
        }
        let key = rcgen::KeyPair::generate().unwrap();
        let certificate = params.self_signed(&key).unwrap();
        std::fs::write(&certificate_path, certificate.pem()).unwrap();
        let pem = if case == "wrong_key" {
            rcgen::KeyPair::generate().unwrap().serialize_pem()
        } else {
            key.serialize_pem()
        };
        let pem = zeroize::Zeroizing::new(pem);
        std::fs::write(&private_key_path, pem.as_bytes()).unwrap();
        let result = tls::Material::load(root.path(), &settings);
        if case == "valid" {
            assert!(result.unwrap().is_some());
        } else {
            assert!(result.is_err(), "{case}");
        }
    }
}
