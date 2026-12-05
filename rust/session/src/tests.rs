use std::{fs, time::Duration};

use koba_domain::{
    BatteryTelemetry, BuildIdentity, DeviceSnapshot, Observation, RefreshResult, RuntimeHealth,
    preferences::{LanguagePreference, PreferenceChange, ThemePreference},
};
use koba_local_ipc::{
    Observer, RefreshState, Session, ViewState,
    device_server::{DeviceServer, RefreshRequest},
    preference_server::PreferenceServer,
    preferences::{PreferenceChannel, PreferenceObserver, PreferenceView},
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};

use crate::{authority::Authority, store::Store};

const DEADLINE: Duration = Duration::from_secs(5);

#[tokio::test]
async fn migrates_a_profile_and_persists_only_confirmed_changes() {
    let staging = tempfile::tempdir().unwrap();
    let external = staging.path().join("legacy-settings.json");
    let directory = staging.path().join("rust-profile");
    fs::create_dir(&directory).unwrap();
    let original = fixture();
    fs::write(&external, serde_json::to_vec(&original).unwrap()).unwrap();

    let store = Store::open(&directory, Some(&external)).unwrap();
    assert!(
        matches!(Store::open(&directory, None), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    let (authority, state, requests) = Authority::new(store);
    let identity = BuildIdentity {
        version: "1.2.11".into(),
        build: "gfixture".into(),
    };
    let endpoint = format!("KobaProduction.PcManager.Rust.Test.{}", std::process::id());
    let server = PreferenceServer::bind(&endpoint, identity.clone(), state, requests).unwrap();
    let server = tokio::spawn(server.run());
    let authority = tokio::spawn(authority.run());

    let incompatible = BuildIdentity {
        build: "other-payload".into(),
        ..identity.clone()
    };
    let mut refused = PreferenceChannel::new(endpoint.clone(), incompatible)
        .unwrap()
        .observe(|| {})
        .unwrap();
    let rejected = next(&mut refused).await;
    assert!(!rejected.connected && rejected.snapshot.is_none() && rejected.error.is_some());
    assert!(refused.current().snapshot.is_none());

    let channel = PreferenceChannel::new(endpoint, identity).unwrap();
    let mut editor = channel.observe(|| {}).unwrap();
    let mut follower = channel.observe(|| {}).unwrap();
    let restored = next(&mut editor).await;
    assert!(restored.connected, "{restored:?}");
    assert_eq!(restored.snapshot.unwrap().revision, 42);
    assert_eq!(restored.presets[0].buttons[0].actions[0].value, "60");
    let followed = next(&mut follower).await;
    assert!(followed.connected, "{followed:?}");
    assert_eq!(followed.snapshot.unwrap().theme, ThemePreference::Dark);
    assert!(editor.change(PreferenceChange::Language(LanguagePreference::Russian)));
    assert_eq!(
        revision(&mut editor, 43).await.snapshot.unwrap().language,
        LanguagePreference::Russian
    );
    assert_eq!(
        revision(&mut follower, 43).await.snapshot.unwrap().language,
        LanguagePreference::Russian
    );
    assert!(editor.change(PreferenceChange::Theme(ThemePreference::Light)));
    assert_eq!(
        revision(&mut editor, 44).await.snapshot.unwrap().theme,
        ThemePreference::Light
    );

    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    timeout(DEADLINE, authority)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let mut expected = original.clone();
    expected["revision"] = json!(44);
    expected["ui"]["language"] = json!("ru");
    expected["ui"]["theme"] = json!("light");
    let written: Value =
        serde_json::from_slice(&fs::read(directory.join("settings.json")).unwrap()).unwrap();
    assert_eq!(written, expected);
    let untouched: Value = serde_json::from_slice(&fs::read(&external).unwrap()).unwrap();
    assert_eq!(untouched, original);

    let reloaded = Store::open(&directory, None).unwrap();
    assert_eq!(reloaded.snapshot().revision, 44);
    assert_eq!(reloaded.snapshot().theme, ThemePreference::Light);
}

#[test]
fn corrupt_settings_require_recovery_before_claiming_the_data() {
    let staging = tempfile::tempdir().unwrap();
    let file = staging.path().join("settings.json");
    let incompatible = b"{\"schema\":2,\"ui\":{\"theme\":\"dark\"}}";
    fs::write(&file, incompatible).unwrap();
    assert!(Store::open(staging.path(), None).is_err());
    assert_eq!(fs::read(&file).unwrap(), incompatible);
}

#[tokio::test]
async fn settings_reset_waits_for_confirmed_full_charge() {
    use koba_domain::{
        ChargeLimit,
        controls::{Control, FirmwareCommand, Outcome},
    };
    use koba_local_ipc::{
        controls::ControlJob,
        preference_server::{Mutation, PreferenceMutation},
    };
    use tokio::sync::oneshot;

    let staging = tempfile::tempdir().unwrap();
    let (mut authority, preferences, requests) =
        Authority::new(Store::open(staging.path(), None).unwrap());
    let mut device = battery_snapshot(1, 81);
    device.charge_limit = Observation::Ready(ChargeLimit::Protection80);
    let (_device_sender, devices) = watch::channel(device);
    let (dispatch, mut commands) = mpsc::channel::<ControlJob>(1);
    authority.attach_charge_reset(devices, dispatch);
    let owner = tokio::spawn(authority.run());
    let expected = preferences.borrow().snapshot.revision;

    for (outcome, accepted) in [(Outcome::Unconfirmed, false), (Outcome::Confirmed, true)] {
        let (done, reply) = oneshot::channel();
        requests
            .send(PreferenceMutation {
                command: Mutation::ResetPreferences { revision: expected },
                done,
            })
            .await
            .unwrap();
        let work = timeout(DEADLINE, commands.recv()).await.unwrap().unwrap();
        assert_eq!(
            work.command,
            Control::Firmware(FirmwareCommand::ChargeLimit(ChargeLimit::Full))
        );
        assert_eq!(preferences.borrow().snapshot.revision, expected);
        work.complete.send(outcome).unwrap();
        assert_eq!(timeout(DEADLINE, reply).await.unwrap().unwrap(), accepted);
        assert_eq!(
            preferences.borrow().snapshot.revision,
            expected + u64::from(accepted)
        );
    }
    drop(requests);
    timeout(DEADLINE, owner).await.unwrap().unwrap().unwrap();
}

async fn next(observer: &mut PreferenceObserver) -> PreferenceView {
    timeout(DEADLINE, observer.changed())
        .await
        .unwrap()
        .unwrap()
}

async fn revision(observer: &mut PreferenceObserver, revision: u64) -> PreferenceView {
    timeout(DEADLINE, async {
        loop {
            let view = observer.changed().await.unwrap();
            if !view.pending
                && view
                    .snapshot
                    .is_some_and(|snapshot| snapshot.revision == revision)
            {
                return view;
            }
        }
    })
    .await
    .unwrap()
}

fn fixture() -> Value {
    json!({
        "schema": 1, "revision": 42, "legacySetting": {"keep": true},
        "ui": {
            "language": "en", "theme": "dark", "trayAutostart": false,
            "refreshCycleRates": [60, 120],
            "trayPresets": [{
                "id": "test-preset", "title": "Travel", "visible": true,
                "buttons": [
                    {"id": "low", "title": "Economy", "icon": "quiet", "actions": [{"kind": 1, "value": "60"}]},
                    {"id": "high", "title": "Work", "icon": "balanced", "actions": []}
                ]
            }],
            "homeAssistant": {"enabled": true, "port": 9171, "token_digest": "test-ha-verifier"},
            "mcp": {"enabled": true, "grants": [{"label": "test-agent"}]}
        }
    })
}

#[tokio::test]
async fn client_receives_local_observations_and_correlated_refresh_without_machine_service() {
    let staging = tempfile::tempdir().unwrap();
    let identity_path = staging.path().join("build-identity.json");
    let identity = BuildIdentity {
        version: "1.2.11".into(),
        build: format!("g{}", "a".repeat(40)),
    };
    fs::write(
        &identity_path,
        json!({"version": identity.version, "build": identity.build}).to_string(),
    )
    .unwrap();

    let endpoint = format!(
        "KobaProduction.PcManager.Rust.DeviceTest.{}",
        std::process::id()
    );
    let (observations, state) = watch::channel(battery_snapshot(41, 79));
    let (requests, mut refresh) = mpsc::channel::<RefreshRequest>(1);
    let server = DeviceServer::bind(&endpoint, identity, state, requests).unwrap();
    let server = tokio::spawn(server.run());
    let session = Session::from_legacy_build(endpoint, &identity_path).unwrap();
    let mut observer = session.observe(|| {}).unwrap();

    assert_eq!(
        next_device(&mut observer).await,
        ViewState::Observing {
            snapshot: battery_snapshot(41, 79),
            refresh: RefreshState::Idle,
            health: RuntimeHealth::CoreUnavailable,
        }
    );
    assert!(observer.refresh());
    let request = timeout(DEADLINE, refresh.recv()).await.unwrap().unwrap();
    observations.send_replace(battery_snapshot(42, 80));
    request.done.send(true).unwrap();

    let confirmed = timeout(DEADLINE, async {
        loop {
            let state = next_device(&mut observer).await;
            if matches!(
                state,
                ViewState::Observing {
                    refresh: RefreshState::Finished(_),
                    ..
                }
            ) {
                return state;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        confirmed,
        ViewState::Observing {
            snapshot: battery_snapshot(42, 80),
            refresh: RefreshState::Finished(RefreshResult::Completed),
            health: RuntimeHealth::CoreUnavailable,
        }
    );
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

async fn next_device(observer: &mut Observer) -> ViewState {
    timeout(DEADLINE, observer.changed())
        .await
        .unwrap()
        .unwrap()
}

fn battery_snapshot(revision: u64, percent: u8) -> DeviceSnapshot {
    DeviceSnapshot {
        profile: None,
        energy_saver: Observation::NotImplemented,
        revision,
        telemetry: Observation::Ready(BatteryTelemetry {
            online: Some(true),
            charging: Some(true),
            discharging: Some(false),
            percent: Some(percent),
            remaining_wh: None,
            full_wh: Some(84.724),
            design_wh: Some(95.989),
            voltage: None,
            rate_w: None,
        }),
        charge_limit: Observation::NotImplemented,
        performance: Observation::NotImplemented,
        microphone_muted: Observation::NotImplemented,
        internal_display_hz: Observation::NotImplemented,
        display_modes: Vec::new(),
        monitors: Vec::new(),
        vendor_input: koba_domain::shortcuts::InputState::Stopped,
    }
}
