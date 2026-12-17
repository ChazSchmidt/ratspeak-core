use super::*;

fn scope(identity: &str) -> BrowserScope {
    BrowserScope {
        identity: identity.into(),
        session: Session { igen: 1, rgen: 1 },
        lock_epoch: 1,
    }
}

fn ready(transport: BrowserTransport) -> BrowserAccess {
    let access = BrowserAccess::from_stored(None);
    access
        .apply_settings(BrowserAccessSettings {
            enabled: true,
            transport,
            insecure_http_acknowledged: transport == BrowserTransport::Http,
            ..Default::default()
        })
        .unwrap();
    let configuration = access.subscribe_settings().borrow().clone();
    access.listener_state(
        &configuration,
        Some(public_origin(&configuration.settings).unwrap()),
        None,
        None,
        None,
    );
    access
}

fn pending(access: &BrowserAccess, owner: &BrowserScope) -> PendingTicket {
    access
        .request_pairing(
            owner,
            "127.0.0.1".parse().unwrap(),
            "Test browser",
            access.settings().transport,
        )
        .unwrap()
}

fn paired(access: &BrowserAccess, owner: &BrowserScope) -> SessionTicket {
    access.open_pairing(owner).unwrap();
    let request = pending(access, owner);
    access.approve(owner, &request.request.request_id).unwrap();
    access
        .exchange(
            owner,
            request.cookie.expose(),
            request.csrf.expose(),
            access.settings().transport,
        )
        .unwrap()
}

#[test]
fn fresh_and_unreadable_settings_never_enable_access() {
    for stored in [
        None,
        Some("not json"),
        Some(r#"{"settings":{"enabled":true}}"#),
    ] {
        let access = BrowserAccess::from_stored(stored);
        assert!(!access.settings().enabled);
        assert_eq!(access.open_pairing(&scope("a")), Err(AccessError::Disabled));
    }
}

/// Web access is hidden for now: a stored "on" from an earlier build loads off. Undo with `OFFERED`.
#[test]
fn a_stored_on_loads_off_while_web_access_is_hidden() {
    const { assert!(!OFFERED, "Web access is hidden") };
    let access = ready(BrowserTransport::Https);
    let stored = access.serialize_settings(access.settings()).unwrap();
    let loaded = BrowserAccess::from_stored(Some(&stored));
    assert!(!loaded.settings().enabled);
    assert_eq!(loaded.open_pairing(&scope("a")), Err(AccessError::Disabled));
}

#[test]
fn both_host_approval_and_the_exact_pending_cookie_are_required() {
    let access = ready(BrowserTransport::Https);
    let owner = scope("a");
    assert!(matches!(
        access.request_pairing(
            &owner,
            "127.0.0.1".parse().unwrap(),
            "Browser",
            BrowserTransport::Https
        ),
        Err(AccessError::PairingClosed)
    ));
    access.open_pairing(&owner).unwrap();
    let a = pending(&access, &owner);
    let b = pending(&access, &owner);
    assert!(matches!(
        access.exchange(
            &owner,
            a.cookie.expose(),
            a.csrf.expose(),
            BrowserTransport::Https
        ),
        Err(AccessError::Unauthorized)
    ));
    access.approve(&owner, &a.request.request_id).unwrap();
    assert!(matches!(
        access.exchange(
            &owner,
            b.cookie.expose(),
            a.csrf.expose(),
            BrowserTransport::Https
        ),
        Err(AccessError::Unauthorized)
    ));
    assert!(matches!(
        access.exchange(
            &owner,
            a.cookie.expose(),
            b.csrf.expose(),
            BrowserTransport::Https
        ),
        Err(AccessError::Unauthorized)
    ));
    assert!(matches!(
        access.authenticate(&owner, &a.request.comparison_code, BrowserTransport::Https),
        Err(AccessError::Unauthorized)
    ));
    let session = access
        .exchange(
            &owner,
            a.cookie.expose(),
            a.csrf.expose(),
            BrowserTransport::Https,
        )
        .unwrap();
    assert_ne!(session.cookie.expose(), a.cookie.expose());
    assert!(
        access
            .authenticate(&owner, session.cookie.expose(), BrowserTransport::Https)
            .is_ok()
    );
    assert!(matches!(
        access.exchange(
            &owner,
            a.cookie.expose(),
            a.csrf.expose(),
            BrowserTransport::Https
        ),
        Err(AccessError::Unauthorized)
    ));
    assert!(
        access
            .authenticate(&owner, a.cookie.expose(), BrowserTransport::Https)
            .is_err()
    );
}

#[test]
fn revoked_or_ended_identity_sessions_cannot_resume_even_after_switching_back() {
    let access = ready(BrowserTransport::Https);
    let a = scope("a");
    let session = paired(&access, &a);
    let mut changes = access.subscribe_authority();
    changes.borrow_and_update();
    let id = access.status(Some(&a)).browsers[0].session_id.clone();
    access.revoke(&id);
    assert!(changes.has_changed().unwrap());
    assert!(access.check(&a, &session.permit).is_err());
    let session = paired(&access, &a);
    assert!(access.check(&scope("b"), &session.permit).is_err());
    assert!(access.check(&a, &session.permit).is_err());
    let session = paired(&access, &a);
    access.invalidate();
    assert!(access.check(&a, &session.permit).is_err());
}

#[test]
fn http_is_explicit_and_cannot_reuse_a_secure_session() {
    let access = ready(BrowserTransport::Https);
    let a = scope("a");
    let session = paired(&access, &a);
    assert!(
        access
            .authenticate(&a, session.cookie.expose(), BrowserTransport::Http)
            .is_err()
    );
    let mut settings = access.settings();
    settings.transport = BrowserTransport::Http;
    assert!(access.apply_settings(settings.clone()).is_err());
    assert!(
        access.check(&a, &session.permit).is_ok(),
        "a refused change leaves the old setting intact"
    );
    settings.insecure_http_acknowledged = true;
    access.apply_settings(settings).unwrap();
    assert!(access.check(&a, &session.permit).is_err());
    assert_ne!(
        access.cookie_name(BrowserTransport::Http, false),
        access.cookie_name(BrowserTransport::Https, false)
    );
}

#[test]
fn credentials_stay_out_of_admin_status_and_saved_settings() {
    let access = ready(BrowserTransport::Https);
    let a = scope("a");
    let session = paired(&access, &a);
    let status = serde_json::to_string(&access.status(Some(&a))).unwrap();
    let stored = access.serialize_settings(access.settings()).unwrap();
    for text in [&status, &stored] {
        assert!(!text.contains(session.cookie.expose()));
        assert!(!text.contains(session.csrf.expose()));
    }
    assert!(!stored.contains("Test browser"));
    assert!(
        BrowserAccess::from_stored(Some(&stored))
            .status(Some(&a))
            .browsers
            .is_empty()
    );
}

#[test]
fn idle_and_absolute_deadlines_include_suspension_and_reads_do_not_extend_them() {
    let access = ready(BrowserTransport::Https);
    let a = scope("a");
    let session = paired(&access, &a);
    let before = access.lock().granted[&session.permit.session_id].last_activity;
    access
        .authenticate(&a, session.cookie.expose(), BrowserTransport::Https)
        .unwrap();
    access.check(&a, &session.permit).unwrap();
    assert_eq!(
        access.lock().granted[&session.permit.session_id].last_activity,
        before
    );
    access
        .lock()
        .granted
        .get_mut(&session.permit.session_id)
        .unwrap()
        .last_activity = ContinuousInstant::now() - SESSION_IDLE;
    assert!(access.check(&a, &session.permit).is_err());
    let session = paired(&access, &a);
    access
        .lock()
        .granted
        .get_mut(&session.permit.session_id)
        .unwrap()
        .created = ContinuousInstant::now() - SESSION_MAX_AGE;
    assert!(access.activity(&a, &session.permit).is_err());
}

#[test]
fn pairing_closes_and_expires_without_consuming_another_browsers_request() {
    let access = ready(BrowserTransport::Https);
    let a = scope("a");
    access.open_pairing(&a).unwrap();
    let request = pending(&access, &a);
    assert!(
        access
            .pending_status(&a, request.cookie.expose(), BrowserTransport::Https)
            .is_ok()
    );
    access.close_pairing();
    assert!(
        access
            .pending_status(&a, request.cookie.expose(), BrowserTransport::Https)
            .is_err()
    );
    access.open_pairing(&a).unwrap();
    let request = pending(&access, &a);
    access.lock().pairing_until = Some(ContinuousInstant::now() - Duration::from_secs(1));
    assert!(access.approve(&a, &request.request.request_id).is_err());
}

#[test]
fn pairing_requests_are_bounded_and_reopening_does_not_reset_rate_limits() {
    let access = ready(BrowserTransport::Https);
    let a = scope("a");
    access.open_pairing(&a).unwrap();
    for _ in 0..5 {
        pending(&access, &a);
    }
    access.close_pairing();
    access.open_pairing(&a).unwrap();
    assert!(matches!(
        access.request_pairing(
            &a,
            "127.0.0.1".parse().unwrap(),
            "Browser",
            BrowserTransport::Https
        ),
        Err(AccessError::Busy)
    ));
    for n in 2..=9 {
        access
            .request_pairing(
                &a,
                IpAddr::from([127, 0, 0, n]),
                "Browser",
                BrowserTransport::Https,
            )
            .unwrap();
    }
    assert!(matches!(
        access.request_pairing(
            &a,
            "127.0.0.20".parse().unwrap(),
            "Browser",
            BrowserTransport::Https
        ),
        Err(AccessError::Busy)
    ));
}

#[test]
fn a_stale_listener_cannot_report_ready_after_an_aba_setting_change() {
    let access = ready(BrowserTransport::Https);
    let old = access.subscribe_settings().borrow().clone();
    let mut off = old.settings.clone();
    off.enabled = false;
    access.apply_settings(off).unwrap();
    access.apply_settings(old.settings.clone()).unwrap();
    access.listener_state(
        &old,
        Some("https://127.0.0.1:5050".into()),
        None,
        None,
        None,
    );
    assert_eq!(access.status(None).listener, "starting");
}

#[test]
fn configured_origins_reject_userinfo_paths_and_nonloopback_proxy_backends() {
    let mut s = BrowserAccessSettings {
        enabled: true,
        transport: BrowserTransport::HttpsProxy,
        ..Default::default()
    };
    for value in [
        "http://host.example",
        "https://user:pass@host.example",
        "https://host.example/path",
        "https://host.example/?key=x",
        "https://host.example/#x",
    ] {
        s.public_address = value.into();
        assert!(validate_settings(&s).is_err(), "{value}");
    }
    s.public_address = "https://HOST.example:443/".into();
    assert!(validate_settings(&s).is_ok());
    assert_eq!(public_origin(&s).unwrap(), "https://host.example");
    s.listen_ip = "0.0.0.0".into();
    assert!(validate_settings(&s).is_err());
}

#[test]
fn remote_capabilities_are_known_and_never_include_administration_or_secrets() {
    struct Names(std::collections::BTreeSet<&'static str>);
    impl ratspeak_api::CommandVisitor for Names {
        fn command<C: ratspeak_api::Command>(&mut self) {
            self.0.insert(C::NAME);
        }
        fn binary<C: ratspeak_api::BinaryCommand>(&mut self) {
            self.0.insert(C::NAME);
        }
    }
    let mut names = Names(Default::default());
    ratspeak_api::visit_commands(&mut names);
    for name in policy::COMMANDS.iter().chain(policy::PROJECTED_COMMANDS) {
        assert!(names.0.contains(name), "unknown capability {name}");
    }
    for name in policy::EVENTS {
        assert!(
            ratspeak_api::events::NAMES.contains(name),
            "unknown event {name}"
        );
    }
    for name in policy::ADMIN_COMMANDS
        .iter()
        .chain(ratspeak_api::SECRET_REPLIES)
    {
        assert!(!policy::may_call(name), "{name}");
    }
    for name in [
        "stop",
        "unlock_identity",
        "switch_identity",
        "rsnode_update_start",
        "voice_call",
        "unknown_future_command",
    ] {
        assert!(!policy::may_call(name));
    }
}

#[test]
fn pending_expiry_is_capped_by_the_host_pairing_window() {
    let access = ready(BrowserTransport::Https);
    let owner = scope("a");
    access.open_pairing(&owner).unwrap();
    access.lock().pairing_until = Some(ContinuousInstant::now() + Duration::from_secs(20));
    let request = pending(&access, &owner);
    assert!(request.request.expires_in_seconds <= 20);
    assert!(access.status(Some(&owner)).pending[0].expires_in_seconds <= 20);
    let (view, _, _) = access
        .pending_status(&owner, request.cookie.expose(), BrowserTransport::Https)
        .unwrap();
    assert!(view.expires_in_seconds <= 20);
}

#[test]
fn csrf_tokens_are_bound_to_the_exact_live_session() {
    let access = ready(BrowserTransport::Https);
    let owner = scope("a");
    let first = paired(&access, &owner);
    let second = paired(&access, &owner);
    access
        .check_csrf(&owner, &first.permit, first.csrf.expose())
        .unwrap();
    for token in ["", "not a token", second.csrf.expose()] {
        assert!(access.check_csrf(&owner, &first.permit, token).is_err());
    }
    access.logout(&first.permit);
    assert!(
        access
            .check_csrf(&owner, &first.permit, first.csrf.expose())
            .is_err()
    );
    access
        .check_csrf(&owner, &second.permit, second.csrf.expose())
        .unwrap();
}
