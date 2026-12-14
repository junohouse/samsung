//! Against `fixtures/` — the device-info, UPnP and SDDP files are what the living-room set sent;
//! the websocket ones are the published shape, not yet captured. See `fixtures/README.md`.

use super::*;

const DEVICE_INFO: &str = include_str!("../fixtures/q60b-device-info.json");
const DMR: &str = include_str!("../fixtures/q60b-dmr.xml");
const GET_VOLUME: &str = include_str!("../fixtures/q60b-getvolume.xml");
const GET_MUTE: &str = include_str!("../fixtures/q60b-getmute.xml");
const SDDP: &str = include_str!("../fixtures/q60b-sddp.txt");
const WS_CONNECT: &str = include_str!("../fixtures/ws-connect.json");
const WS_UNAUTHORIZED: &str = include_str!("../fixtures/ws-unauthorized.json");
const WS_APPS: &str = include_str!("../fixtures/ws-installed-apps.json");
const MANIFEST: &str = include_str!("../manifests/samsung.tv.toml");

const HOST: &str = "192.168.1.133";

fn bound(hdmi: u64) -> Instance {
    let mut inst = Instance::default();
    inst.properties.insert("Address".into(), json!(HOST));
    inst.properties.insert("MAC address".into(), json!("a0:d0:5b:00:00:01"));
    inst.properties.insert("Token".into(), json!("11111111"));
    inst.properties.insert("HDMI inputs".into(), json!(hdmi));
    inst
}

/// Bound, socket up, set on — the state every keypress test starts from.
fn live() -> Instance {
    let mut inst = bound(3);
    inst.scratch.insert("ws_up".into(), json!(true));
    inst.scratch.insert("power".into(), json!(true));
    inst
}

fn sent(calls: &[HostCall]) -> Vec<Value> {
    calls
        .iter()
        .filter_map(|c| match c {
            HostCall::Tx { data, .. } => serde_json::from_slice(data).ok(),
            _ => None,
        })
        .collect()
}

fn keys(calls: &[HostCall]) -> Vec<String> {
    sent(calls)
        .iter()
        .filter_map(|m| m.pointer("/params/DataOfCmd").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn notified<'a>(calls: &'a [HostCall], want: &str) -> Option<&'a Args> {
    calls.iter().find_map(|c| match c {
        HostCall::Notify { name, args, .. } if name == want => Some(args),
        _ => None,
    })
}

fn warned(calls: &[HostCall]) -> bool {
    calls.iter().any(|c| matches!(c, HostCall::Log { level, .. } if level == "warn"))
}

fn http_reply(url: &str, body: Value) -> Args {
    args([("url", json!(url)), ("status", json!(200)), ("body", body)])
}

// ---- what the real set reported -------------------------------------------------------------

/// The facts the living-room set gave at its unauthenticated endpoint, pinned so a change to the
/// fixture is a change somebody has to mean.
#[test]
fn the_living_room_set_is_a_2022_q60b_with_token_pairing() {
    let info: Value = serde_json::from_str(DEVICE_INFO).unwrap();
    let d = &info["device"];
    assert_eq!(d["modelName"], "QN75Q60BDFXZA");
    assert_eq!(d["model"], "22_NIKEL_UHD", "22_ = the 2022 model year");
    assert_eq!(d["OS"], "Tizen");
    assert_eq!(d["TokenAuthSupport"], "true", "2018+ pairing: wss on 8002 with a token");
    assert_eq!(d["FrameTVSupport"], "false");
    assert_eq!(d["networkType"], "wired");
    assert_eq!(d["resolution"], "3840x2160");
    assert_eq!(info["version"], "2.0.25");
    // On a wired set `wifiMac` is still the address it answers ARP with — checked against the
    // ARP table when this was recorded — so it is the one Wake-on-LAN wants.
    assert_eq!(d["wifiMac"], "a0:d0:5b:00:00:01");
    assert!(DMR.contains(RC), "the set lists UPnP RenderingControl");
    assert_eq!(between(GET_VOLUME, "CurrentVolume"), Some("43"));
    assert_eq!(between(GET_MUTE, "CurrentMute"), Some("0"));
}

/// Control4 finds the set by its SDDP answer; this driver claims the same answer.
#[test]
fn the_sddp_rule_claims_what_the_set_announces() {
    let field = |k: &str| {
        SDDP.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}: ")))
            .map(|v| v.trim().trim_matches('"').to_string())
            .unwrap_or_default()
    };
    let seen = driver_sdk::sddp::Found {
        address: HOST.into(),
        host: field("Host"),
        ty: field("Type"),
        primary_proxy: field("Primary-Proxy"),
        manufacturer: field("Manufacturer"),
        model: field("Model"),
        driver: field("Driver"),
        extra: Default::default(),
    };
    let rule = r#"{ driver = "tv_ip_Samsung_*", manufacturer = "Samsung*" }"#;
    assert!(MANIFEST.contains(rule), "the test checks the manifest's own rule");
    let rule: driver_sdk::sddp::SddpMatch =
        serde_json::from_value(json!({ "driver": "tv_ip_Samsung_*", "manufacturer": "Samsung*" })).unwrap();
    assert!(rule.matches(&seen));

    let roku = driver_sdk::sddp::Found { driver: "roku_tv.c4z".into(), manufacturer: "Roku".into(), ..seen };
    assert!(!rule.matches(&roku));
}

// ---- setup ---------------------------------------------------------------------------------

#[test]
fn setup_from_a_discovery_row_goes_straight_to_asking_the_set() {
    let state = json!({ "sddp_candidates": [{ "address": "192.168.1.133:1902", "model": "QN75Q60BDFXZA" }] });
    let (step, next) = Samsung.flow(&state, &Args::new());
    let SetupStep::Fetch { request, .. } = step else { panic!("{step:?}") };
    assert_eq!(request.url, "http://192.168.1.133:8001/api/v2/");
    assert_eq!(next["phase"], "info");
}

#[test]
fn setup_with_two_sets_found_asks_which() {
    let state = json!({ "sddp_candidates": [{ "address": "10.0.0.2" }, { "address": "10.0.0.3" }] });
    let (step, _) = Samsung.flow(&state, &Args::new());
    assert!(matches!(step, SetupStep::Pick { ref rows, .. } if rows.len() == 2), "{step:?}");
}

/// The whole flow, from the recorded device-info to a paired candidate.
#[test]
fn setup_pairs_and_carries_the_model_mac_token_and_volume_capability() {
    let info: Value = serde_json::from_str(DEVICE_INFO).unwrap();
    let state = json!({ "phase": "info", "address": HOST });
    let (step, state) = Samsung.flow(&state, &args([("status", json!(200)), ("response", info)]));
    let SetupStep::Fetch { request, .. } = step else { panic!("{step:?}") };
    assert_eq!(request.url, "http://192.168.1.133:9197/dmr");

    let (step, state) = Samsung.flow(&state, &args([("status", json!(200)), ("response", json!(DMR))]));
    assert!(matches!(step, SetupStep::Instruct { .. }), "{step:?}");
    assert_eq!(state["upnp"], true);

    let (step, state) = Samsung.flow(&state, &Args::new());
    let SetupStep::Session { open: Some(c), send, .. } = step else { panic!("{step:?}") };
    assert_eq!((c.port, c.tls), (8002, true));
    assert!(send.starts_with("GET /api/v2/channels/samsung.remote.control?name=SnVubw== HTTP/1.1\r\n"));
    assert!(!send.contains("token="), "nothing to present on first pairing");

    // Read raw: the 101, then a frame header that decodes as noise, then the payload.
    let heard = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n\u{FFFD}~\u{1}\u{12}{}",
        WS_CONNECT.trim()
    );
    let (step, _) = Samsung.flow(&state, &args([("session", json!(1)), ("received", json!(heard))]));
    let SetupStep::Done { devices, .. } = step else { panic!("{step:?}") };
    let d = &devices[0];
    assert_eq!(d.driver_id, "samsung.tv");
    assert_eq!(d.label, "Samsung Q60BD 75 TV");
    assert_eq!(d.properties["Token"], "11111111");
    assert_eq!(d.properties["Model"], "QN75Q60BDFXZA");
    assert_eq!(d.properties["MAC address"], "a0:d0:5b:00:00:01");
    assert_eq!(d.properties["Address"], HOST);
    assert_eq!(d.capabilities["has_discrete_volume"], true);
    assert_eq!(d.capabilities["has_discrete_mute"], true);
}

#[test]
fn a_set_without_renderingcontrol_does_not_claim_absolute_volume() {
    let state = json!({ "phase": "pairing", "address": HOST, "upnp": false });
    let heard = WS_CONNECT.trim().to_string();
    let (step, _) = Samsung.flow(&state, &args([("session", json!(1)), ("received", json!(heard))]));
    let SetupStep::Done { devices, .. } = step else { panic!("{step:?}") };
    assert_eq!(devices[0].capabilities["has_discrete_volume"], false);
}

#[test]
fn deny_on_the_tv_fails_setup_and_says_so() {
    let state = json!({ "phase": "pairing", "address": HOST });
    let (step, _) = Samsung.flow(&state, &args([("received", json!(WS_UNAUTHORIZED))]));
    assert!(matches!(step, SetupStep::Failed { ref reason } if reason.contains("Deny")), "{step:?}");
}

#[test]
fn no_answer_yet_keeps_listening_on_the_same_socket_then_gives_up() {
    let state = json!({ "phase": "pairing", "address": HOST, "tries": 0 });
    let (step, next) = Samsung.flow(&state, &args([("session", json!(4)), ("received", json!(""))]));
    assert!(matches!(step, SetupStep::Session { session: Some(4), open: None, .. }), "{step:?}");
    assert_eq!(next["tries"], 1);

    let state = json!({ "phase": "pairing", "address": HOST, "tries": PAIR_TRIES - 1 });
    let (step, _) = Samsung.flow(&state, &args([("session", json!(4)), ("received", json!(""))]));
    assert!(matches!(step, SetupStep::Failed { .. }));
}

#[test]
fn a_2016_set_is_refused_rather_than_half_supported() {
    let mut info: Value = serde_json::from_str(DEVICE_INFO).unwrap();
    info["device"]["TokenAuthSupport"] = json!("false");
    let state = json!({ "phase": "info", "address": HOST });
    let (step, _) = Samsung.flow(&state, &args([("response", info)]));
    assert!(matches!(step, SetupStep::Failed { ref reason } if reason.contains("2016")), "{step:?}");
}

// ---- runtime -------------------------------------------------------------------------------

#[test]
fn binding_opens_the_socket_with_the_token_and_reports_only_the_jacks_the_set_has() {
    let mut inst = bound(3);
    let calls = Samsung.on_bind(&mut inst);
    let Some(HostCall::Connections { connections }) = calls.iter().find(|c| matches!(c, HostCall::Connections { .. }))
    else {
        panic!("{calls:?}")
    };
    let ids: Vec<LocalId> = connections.iter().map(|c| c.id).collect();
    assert_eq!(ids, vec![1001, 1002, 1003], "a Q60 has three — no phantom HDMI 4");
    assert!(connections.iter().all(|c| c.class == "HDMI" && c.proxy == Some(TV)));

    let handshake = calls.iter().find_map(|c| match c {
        HostCall::Tx { data, .. } => Some(String::from_utf8_lossy(data).into_owned()),
        _ => None,
    });
    let handshake = handshake.expect("the socket is opened on bind");
    assert!(handshake.contains("?name=SnVubw==&token=11111111 HTTP/1.1"), "{handshake}");
    assert!(handshake.contains("Upgrade: websocket"));
    assert!(calls.iter().any(|c| matches!(c, HostCall::Http(r) if r.url == "http://192.168.1.133:8001/api/v2/")));
    assert!(calls.iter().any(|c| matches!(c, HostCall::After { ms: 10_000, .. })));
}

#[test]
fn binding_without_a_token_warns_and_never_prompts_the_tv() {
    let mut inst = bound(4);
    inst.properties.remove("Token");
    let calls = Samsung.on_bind(&mut inst);
    assert!(warned(&calls));
    assert!(!calls.iter().any(|c| matches!(c, HostCall::Tx { .. })), "a tokenless handshake is a prompt on the TV");
}

#[test]
fn the_recorded_device_info_reads_as_on_and_volume_and_mute_follow() {
    let mut inst = bound(3);
    let info: Value = serde_json::from_str(DEVICE_INFO).unwrap();
    let calls = Samsung.on_event(&mut inst, 0, "http_response", &http_reply("http://192.168.1.133:8001/api/v2/", info));
    assert_eq!(notified(&calls, "power_changed").unwrap()["on"], true);
    // On, and the socket is not up: open it — core only redials a socket it once had.
    assert!(calls.iter().any(|c| matches!(c, HostCall::Tx { .. })));

    let rc = "http://192.168.1.133:9197/upnp/control/RenderingControl1";
    let calls = Samsung.on_event(&mut inst, 0, "http_response", &http_reply(rc, json!(GET_VOLUME)));
    assert_eq!(notified(&calls, "volume_changed").unwrap()["level"], 43);
    let calls = Samsung.on_event(&mut inst, 0, "http_response", &http_reply(rc, json!(GET_MUTE)));
    assert_eq!(notified(&calls, "mute_changed").unwrap()["mute"], false);
}

#[test]
fn no_answer_or_standby_reads_as_off_and_only_changes_are_reported() {
    let mut inst = live();
    let url = "http://192.168.1.133:8001/api/v2/";
    let gone = args([("url", json!(url)), ("status", json!(0)), ("error", json!("timeout"))]);
    let calls = Samsung.on_event(&mut inst, 0, "http_response", &gone);
    assert_eq!(notified(&calls, "power_changed").unwrap()["on"], false);
    assert!(!Samsung::connected(&inst));

    let mut info: Value = serde_json::from_str(DEVICE_INFO).unwrap();
    info["device"]["PowerState"] = json!("standby");
    let calls = Samsung.on_event(&mut inst, 0, "http_response", &http_reply(url, info));
    assert!(notified(&calls, "power_changed").is_none(), "still off: nothing new to say");
}

#[test]
fn connect_lists_apps_and_a_launch_uses_the_sets_own_app_id() {
    let mut inst = live();
    let calls = Samsung.on_event(&mut inst, 0, "rx", &args([("data", json!(WS_CONNECT))]));
    assert_eq!(sent(&calls)[0]["params"]["event"], "ed.installedApp.get");
    assert!(!inst.scratch.contains_key("token"), "same token as setup's: nothing to keep");

    let calls = Samsung.on_event(&mut inst, 0, "rx", &args([("data", json!(WS_APPS))]));
    assert_eq!(notified(&calls, "apps_changed").unwrap()["apps"], json!(["YouTube", "Netflix", "Prime Video", "Internet"]));

    // The catalog's `tizen` id for Netflix is "netflix" — the installed name.
    let a = args([("app", json!("Netflix")), ("launch_id", json!("netflix"))]);
    let calls = Samsung.on_command(&mut inst, MEDIA, "launch_app", &a);
    let m = &sent(&calls)[0];
    assert_eq!(m["params"]["event"], "ed.apps.launch");
    assert_eq!(m["params"]["data"]["appId"], "3201907018807");
    assert_eq!(m["params"]["data"]["action_type"], "DEEP_LINK");
    assert_eq!(notified(&calls, "app_changed").unwrap()["app"], "Netflix");

    let calls = Samsung.on_command(&mut inst, MEDIA, "launch_app", &args([("app", json!("prime"))]));
    assert_eq!(sent(&calls)[0]["params"]["data"]["appId"], "3201910019365");
    let calls = Samsung.on_command(&mut inst, MEDIA, "launch_app", &args([("app", json!("internet"))]));
    assert_eq!(sent(&calls)[0]["params"]["data"]["action_type"], "NATIVE_LAUNCH");
    let calls = Samsung.on_command(&mut inst, MEDIA, "launch_app", &args([("app", json!("hbo"))]));
    assert!(warned(&calls) && sent(&calls).is_empty());
}

#[test]
fn a_reissued_token_is_kept_for_the_next_handshake() {
    let mut inst = live();
    let msg = WS_CONNECT.replace("11111111", "22222222");
    Samsung.on_event(&mut inst, 0, "rx", &args([("data", json!(msg))]));
    assert_eq!(Samsung::token(&inst).as_deref(), Some("22222222"));
}

#[test]
fn a_refusal_on_the_socket_is_said_out_loud() {
    let mut inst = live();
    let calls = Samsung.on_event(&mut inst, 0, "rx", &args([("data", json!(WS_UNAUTHORIZED))]));
    assert!(warned(&calls));
    assert!(!Samsung::connected(&inst));
}

#[test]
fn keys_go_down_the_socket() {
    let mut inst = live();
    let cases = [
        (TV, "volume_up", "KEY_VOLUP"),
        (TV, "volume_down", "KEY_VOLDOWN"),
        (TV, "mute_toggle", "KEY_MUTE"),
        (TV, "power_toggle", "KEY_POWER"),
        (MEDIA, "play", "KEY_PLAY"),
        (MEDIA, "scan_forward", "KEY_FF"),
        (MEDIA, "open_app_launcher", "KEY_HOME"),
    ];
    for (proxy, cmd, want) in cases {
        let calls = Samsung.on_command(&mut inst, proxy, cmd, &Args::new());
        assert_eq!(keys(&calls), vec![want], "{cmd}");
    }
    let calls = Samsung.on_command(&mut inst, MEDIA, "dpad", &args([("key", json!("back"))]));
    assert_eq!(keys(&calls), vec!["KEY_RETURN"]);
}

#[test]
fn set_input_presses_the_hdmi_key_and_refuses_a_jack_the_set_lacks() {
    let mut inst = live();
    let calls = Samsung.on_command(&mut inst, TV, "set_input", &args([("connection", json!(1003))]));
    assert_eq!(keys(&calls), vec!["KEY_HDMI3"]);
    assert_eq!(notified(&calls, "input_changed").unwrap()["connection"], 1003);

    let calls = Samsung.on_command(&mut inst, TV, "set_input", &args([("connection", json!(1004))]));
    assert!(warned(&calls) && keys(&calls).is_empty(), "HDMI inputs = 3");
}

#[test]
fn volume_and_mute_are_absolute_over_upnp() {
    let mut inst = live();
    let calls = Samsung.on_command(&mut inst, TV, "set_volume", &args([("level", json!(25))]));
    let HostCall::Http(r) = &calls[0] else { panic!("{calls:?}") };
    assert_eq!(r.url, "http://192.168.1.133:9197/upnp/control/RenderingControl1");
    assert!(r.body.as_deref().unwrap().contains("<DesiredVolume>25</DesiredVolume>"));
    assert!(r.headers.iter().any(|(k, v)| k == "SOAPACTION" && v.ends_with("#SetVolume\"")));
    let content_types: Vec<&str> =
        r.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.as_str()).collect();
    assert_eq!(content_types, vec![r#"text/xml; charset="utf-8""#]);

    let calls = Samsung.on_command(&mut inst, TV, "set_mute", &args([("mute", json!(true))]));
    let HostCall::Http(r) = &calls[0] else { panic!("{calls:?}") };
    assert!(r.body.as_deref().unwrap().contains("<DesiredMute>1</DesiredMute>"));
}

#[test]
fn on_is_a_magic_packet_and_off_never_presses_power_on_a_set_that_is_off() {
    let mut inst = bound(3);
    let calls = Samsung.on_command(&mut inst, TV, "on", &Args::new());
    assert!(matches!(&calls[0], HostCall::Wol { mac } if mac == "a0:d0:5b:00:00:01"));

    // Off already: the power key is a toggle and would turn it on.
    assert!(Samsung.on_command(&mut inst, TV, "off", &Args::new()).is_empty());
    let mut inst = live();
    inst.scratch.insert("power".into(), json!(false));
    assert!(Samsung.on_command(&mut inst, TV, "off", &Args::new()).is_empty());

    let mut inst = live();
    let calls = Samsung.on_command(&mut inst, TV, "off", &Args::new());
    assert_eq!(keys(&calls), vec!["KEY_POWER"]);
    assert_eq!(notified(&calls, "power_changed").unwrap()["on"], false);
}

#[test]
fn a_key_before_the_socket_is_up_is_dropped_with_a_warning_not_written_raw() {
    let mut inst = bound(3);
    inst.scratch.insert("power".into(), json!(true));
    let calls = Samsung.on_command(&mut inst, TV, "volume_up", &Args::new());
    assert!(warned(&calls));
    assert!(keys(&calls).is_empty());
}

#[test]
fn json_objects_survives_frame_noise_and_stray_braces() {
    let text = "\u{FFFD}{{\"event\":\"a\"}\u{1}\u{FFFD}{\"event\":\"b\",\"data\":{\"x\":1}}";
    let got: Vec<Value> = json_objects(text);
    assert_eq!(got, vec![json!({"event":"a"}), json!({"event":"b","data":{"x":1}})]);
}

#[test]
fn an_unnamed_app_or_an_empty_request_launches_nothing() {
    let mut inst = live();
    inst.scratch.insert("apps".into(), json!([{"name": "", "appId": "1"}, {"name": "YouTube", "appId": "2"}]));
    for want in ["netflix", ""] {
        let calls = Samsung.on_command(&mut inst, MEDIA, "launch_app", &args([("app", json!(want))]));
        assert!(warned(&calls) && sent(&calls).is_empty(), "`{want}` launched something: {calls:?}");
    }
    let calls = Samsung.on_command(&mut inst, MEDIA, "launch_app", &args([("app", json!("youtube"))]));
    assert_eq!(sent(&calls)[0]["params"]["data"]["appId"], "2");
}
