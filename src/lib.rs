//! Samsung Tizen TVs (2018 on, `TokenAuthSupport: true`), over the set's own remote-control
//! websocket — the one the SmartThings app's remote uses — plus two unauthenticated side doors.
//!
//! ```text
//!   wss://<tv>:8002/api/v2/channels/samsung.remote.control?name=<b64>&token=<t>
//!     → {"method":"ms.remote.control","params":{"Cmd":"Click","DataOfCmd":"KEY_VOLUP",..}}
//!     → {"method":"ms.channel.emit","params":{"event":"ed.installedApp.get","to":"host"}}
//!     → {"method":"ms.channel.emit","params":{"event":"ed.apps.launch","to":"host","data":{..}}}
//!     ← {"event":"ms.channel.connect","data":{"token":"..",..}}      paired, or already was
//!     ← {"event":"ms.channel.unauthorized"}                          Deny pressed on the prompt
//!   GET  http://<tv>:8001/api/v2/                                    model, MAC, PowerState
//!   POST http://<tv>:9197/upnp/control/RenderingControl1             Get/SetVolume, Get/SetMute
//!   Wake-on-LAN                                                      the only way to turn it on
//! ```
//!
//! # Pairing happens in setup, not at runtime
//!
//! The first connection under a new name puts an Allow / Deny prompt on the TV; Allow answers
//! with a token, and every later connection presents it. Setup opens that socket, waits for the
//! token and stores it as the `Token` property. It has to be there: core redials a dropped
//! websocket by replaying the first handshake it was given, so a handshake sent without the
//! token would put the prompt back up every time the set came out of standby.
//!
//! # What the remote API cannot do
//!
//! It cannot say which input the set is on, and it has no absolute volume — volume and mute
//! come from UPnP RenderingControl instead, which setup only claims when the set lists it.
//! Input selection is the `KEY_HDMIn` key, sent blind.

use driver_sdk::Value;
use driver_sdk::*;

#[derive(Default)]
pub struct Samsung;

const MEDIA: LocalId = 1;
const TV: LocalId = 2;

/// "Juno", base64 — the name the TV lists this remote under in Settings → Connected Devices.
/// The token is issued to this name, so it must never change.
const NAME_B64: &str = "SnVubw==";
const REMOTE_PORT: u16 = 8002;
const RC: &str = "urn:schemas-upnp-org:service:RenderingControl:1";

fn addr(inst: &Instance) -> Option<&str> {
    inst.property("Address").as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn args(pairs: &[(&str, Value)]) -> Args {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

/// The upgrade request, as text. At runtime core reads the path out of it and performs the
/// handshake itself; in setup it goes down a raw session as written, so it is a complete one.
fn handshake(host: &str, token: Option<&str>) -> String {
    let token = token.map(|t| format!("&token={t}")).unwrap_or_default();
    format!(
        "GET /api/v2/channels/samsung.remote.control?name={NAME_B64}{token} HTTP/1.1\r\n\
         Host: {host}:{REMOTE_PORT}\r\n\
         Connection: Upgrade\r\n\
         Upgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    )
}

fn ws(msg: Value) -> HostCall {
    HostCall::Tx { control: 0, data: msg.to_string().into_bytes() }
}

fn key(k: &str) -> HostCall {
    ws(json!({
        "method": "ms.remote.control",
        "params": { "Cmd": "Click", "DataOfCmd": k, "Option": "false", "TypeOfRemote": "SendRemoteKey" },
    }))
}

fn emit(event: &str, data: Option<Value>) -> HostCall {
    let mut params = json!({ "event": event, "to": "host" });
    if let Some(d) = data {
        params["data"] = d;
    }
    ws(json!({ "method": "ms.channel.emit", "params": params }))
}

fn device_info(host: &str) -> HttpRequest {
    HttpRequest::new("GET", format!("http://{host}:8001/api/v2/"))
}

fn soap(host: &str, action: &str, extra: &str) -> HostCall {
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action} xmlns:u="{RC}"><InstanceID>0</InstanceID><Channel>Master</Channel>{extra}</u:{action}></s:Body></s:Envelope>"#
    );
    // Not `.json()`: that sets its own content-type, and the last one set is the one sent.
    let mut req = HttpRequest::new("POST", format!("http://{host}:9197/upnp/control/RenderingControl1"))
        .header("content-type", r#"text/xml; charset="utf-8""#)
        .header("SOAPACTION", format!("\"{RC}#{action}\""));
    req.body = Some(body);
    HostCall::Http(req)
}

/// The text between `<tag>` and `</tag>`. A SOAP reply carries one value; an XML parser for it
/// would be the largest thing in this driver.
fn between<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let end = start + xml[start..].find(&format!("</{tag}>"))?;
    Some(xml[start..end].trim())
}

/// Every JSON object in a run of raw websocket bytes read as text: the frame headers between them
/// are a few bytes of noise, and the payloads are plain JSON. Setup reads the socket raw, so this
/// is how it finds the token without a frame parser.
fn json_objects(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = text[i..].find('{') {
        let at = i + off;
        let mut it = serde_json::Deserializer::from_str(&text[at..]).into_iter::<Value>();
        match it.next() {
            Some(Ok(v)) => {
                out.push(v);
                i = at + it.byte_offset();
            }
            _ => i = at + 1,
        }
    }
    out
}

fn normalize(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Exact, then prefix, then substring — people do not say an app's full installed name.
// ponytail: duplicate of `driver_sdk::media::best_match` (junohouse/driver-sdk#2); switch once it merges.
fn best_match<'a>(want: &str, names: impl Iterator<Item = &'a str>) -> Option<usize> {
    let want = normalize(want);
    if want.is_empty() {
        return None;
    }
    let mut best: Option<(u8, usize)> = None;
    for (i, name) in names.enumerate() {
        let n = normalize(name);
        // `"anything".starts_with("")` — an unnamed app would otherwise match every request.
        if n.is_empty() {
            continue;
        }
        let rank = if n == want {
            0
        } else if n.starts_with(&want) || want.starts_with(&n) {
            1
        } else if n.contains(&want) || want.contains(&n) {
            2
        } else {
            continue;
        };
        if best.is_none_or(|(r, _)| rank < r) {
            best = Some((rank, i));
        }
    }
    best.map(|(_, i)| i)
}

impl Samsung {
    fn token(inst: &Instance) -> Option<String> {
        inst.scratch
            .get("token")
            .or_else(|| inst.properties.get("Token"))
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    }

    fn connected(inst: &Instance) -> bool {
        inst.scratch.get("ws_up").and_then(Value::as_bool) == Some(true)
    }

    fn powered(inst: &Instance) -> bool {
        inst.scratch.get("power").and_then(Value::as_bool) == Some(true)
    }

    fn open(inst: &Instance, host: &str) -> HostCall {
        HostCall::Tx { control: 0, data: handshake(host, Self::token(inst).as_deref()).into_bytes() }
    }

    fn poll(inst: &Instance, host: &str) -> Vec<HostCall> {
        let secs = inst.property("Poll interval").as_u64().unwrap_or(10).clamp(5, 900) as u32;
        let mut out = vec![
            HostCall::Http(device_info(host)),
            HostCall::After { ms: secs * 1000, note: "poll".into() },
        ];
        if Self::powered(inst) {
            out.push(soap(host, "GetVolume", ""));
            out.push(soap(host, "GetMute", ""));
        }
        out
    }

    /// The jacks this set has — the manifest's four narrowed to `HDMI inputs`.
    fn connections(inst: &Instance) -> HostCall {
        let n = inst.property("HDMI inputs").as_u64().unwrap_or(4).clamp(1, 4) as LocalId;
        HostCall::Connections {
            connections: (1..=n)
                .map(|i| ConnectionDecl {
                    id: 1000 + i,
                    proxy: Some(TV),
                    dir: Direction::Consumer,
                    class: "HDMI".into(),
                    name: format!("HDMI {i}"),
                })
                .collect(),
        }
    }

    fn launch(inst: &Instance, args: &Args) -> Vec<HostCall> {
        let apps = inst.scratch.get("apps").and_then(Value::as_array).cloned().unwrap_or_default();
        let name_of = |a: &Value| a.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let names: Vec<String> = apps.iter().map(name_of).collect();
        // The catalog's `tizen` string is the installed name exactly; a person's word is not.
        let exact = args.get("launch_id").and_then(Value::as_str).and_then(|id| {
            names.iter().position(|n| normalize(n) == normalize(id))
        });
        let want = args.get("app").and_then(Value::as_str).unwrap_or("");
        let Some(i) = exact.or_else(|| best_match(want, names.iter().map(String::as_str))) else {
            return vec![HostCall::warn(if apps.is_empty() {
                "samsung: the TV has not listed its apps yet — it does once the remote socket is up"
                    .to_string()
            } else {
                format!("samsung: no app matching `{want}`; installed: {}", names.join(", "))
            })];
        };
        let app = &apps[i];
        let id = app.get("appId").and_then(Value::as_str).unwrap_or_default();
        // Type 4 is a native Tizen app (the browser, the TV guide); everything from the store is 2.
        let action = if app.get("app_type").and_then(Value::as_u64) == Some(4) {
            "NATIVE_LAUNCH"
        } else {
            "DEEP_LINK"
        };
        vec![
            emit("ed.apps.launch", Some(json!({ "appId": id, "action_type": action }))),
            HostCall::notify(MEDIA, "app_changed", args_of("app", json!(names[i]))),
        ]
    }
}

fn args_of(k: &str, v: Value) -> Args {
    args(&[(k, v)])
}

impl DriverModule for Samsung {
    fn discover(&self, _driver_id: &str, state: &Value, input: &Args) -> (SetupStep, Value) {
        self.flow(state, input)
    }

    fn setup(&self, _driver_id: &str, state: &Value, input: &Args) -> (SetupStep, Value) {
        self.flow(state, input)
    }

    fn on_bind(&self, inst: &mut Instance) -> Vec<HostCall> {
        // Scratch outlives a restart; a socket does not.
        inst.scratch.insert("ws_up".into(), json!(false));
        let Some(host) = addr(inst).map(str::to_string) else {
            return vec![HostCall::warn("samsung: set the Address on this device first")];
        };
        let mut out = vec![Self::connections(inst)];
        if Self::token(inst).is_none() {
            out.push(HostCall::warn(
                "samsung: not paired — run this TV's setup again and press Allow on the TV",
            ));
        } else {
            out.push(Self::open(inst, &host));
        }
        out.extend(Self::poll(inst, &host));
        out
    }

    fn on_command(&self, inst: &mut Instance, proxy: LocalId, cmd: &str, args: &Args) -> Vec<HostCall> {
        // The one command that must work with the set asleep and no socket to speak of.
        if (proxy, cmd) == (TV, "on") {
            let Some(mac) = inst.property("MAC address").as_str().filter(|s| !s.is_empty()) else {
                return vec![HostCall::warn("samsung: set the MAC address on this device first")];
            };
            return vec![
                HostCall::Wol { mac: mac.into() },
                HostCall::notify(TV, "power_changed", args_of("on", json!(true))),
            ];
        }
        let Some(host) = addr(inst).map(str::to_string) else {
            return vec![HostCall::warn("samsung: set the Address on this device first")];
        };

        // Volume and mute over UPnP, which answers whether or not the socket is up.
        match (proxy, cmd) {
            (TV, "set_volume") => {
                let Some(level) = args.get("level").and_then(Value::as_u64) else {
                    return vec![HostCall::warn("samsung: set_volume needs a level")];
                };
                let level = level.min(100);
                return vec![
                    soap(&host, "SetVolume", &format!("<DesiredVolume>{level}</DesiredVolume>")),
                    HostCall::notify(TV, "volume_changed", args_of("level", json!(level))),
                ];
            }
            (TV, "set_mute") => {
                let mute = args.get("mute").and_then(Value::as_bool).unwrap_or(false);
                return vec![
                    soap(&host, "SetMute", &format!("<DesiredMute>{}</DesiredMute>", mute as u8)),
                    HostCall::notify(TV, "mute_changed", args_of("mute", json!(mute))),
                ];
            }
            _ => {}
        }

        // Everything else is the socket. Writing to it before the set has said `connect` would
        // make core open a plain line instead, and a handshake after that goes nowhere.
        if !Self::connected(inst) {
            if (proxy, cmd) == (TV, "off") && !Self::powered(inst) {
                return Vec::new(); // already off: the power key would turn it on
            }
            let mut out = vec![HostCall::warn(format!(
                "samsung: `{cmd}` dropped — the TV's remote socket is not connected yet"
            ))];
            if Self::token(inst).is_some() && Self::powered(inst) {
                out.push(Self::open(inst, &host));
            }
            return out;
        }

        if proxy == MEDIA && cmd == "launch_app" {
            return Self::launch(inst, args);
        }

        let k: String = match (proxy, cmd) {
            (TV, "off") if !Self::powered(inst) => return Vec::new(),
            (TV, "off") | (TV, "power_toggle") => "KEY_POWER".into(),
            (TV, "volume_up") => "KEY_VOLUP".into(),
            (TV, "volume_down") => "KEY_VOLDOWN".into(),
            (TV, "mute_toggle") => "KEY_MUTE".into(),
            (TV, "pulse_input") => "KEY_SOURCE".into(),
            (TV, "set_input") => {
                let conn = args.get("connection").and_then(Value::as_u64).unwrap_or(0);
                let n = inst.property("HDMI inputs").as_u64().unwrap_or(4);
                if !(1001..=1000 + n).contains(&conn) {
                    return vec![HostCall::warn(format!("samsung: no HDMI input for connection {conn}"))];
                }
                format!("KEY_HDMI{}", conn - 1000)
            }
            (MEDIA, "play") => "KEY_PLAY".into(),
            (MEDIA, "pause") => "KEY_PAUSE".into(),
            (MEDIA, "stop") => "KEY_STOP".into(),
            (MEDIA, "scan_forward") => "KEY_FF".into(),
            (MEDIA, "scan_reverse") => "KEY_REWIND".into(),
            (MEDIA, "open_app_launcher") => "KEY_HOME".into(),
            (MEDIA, "dpad") => match args.get("key").and_then(Value::as_str).unwrap_or("") {
                "up" => "KEY_UP",
                "down" => "KEY_DOWN",
                "left" => "KEY_LEFT",
                "right" => "KEY_RIGHT",
                "select" => "KEY_ENTER",
                "back" => "KEY_RETURN",
                "home" => "KEY_HOME",
                "menu" => "KEY_MENU",
                "info" => "KEY_INFO",
                other => return vec![HostCall::warn(format!("samsung: no key `{other}`"))],
            }
            .into(),
            (_, other) => return vec![HostCall::warn(format!("samsung: unhandled `{other}`"))],
        };

        let mut out = vec![key(&k)];
        match cmd {
            "off" => out.push(HostCall::notify(TV, "power_changed", args_of("on", json!(false)))),
            // Blind: the API cannot read the input back, so this is the only report there is.
            "set_input" => out.push(HostCall::notify(TV, "input_changed", args.clone())),
            "play" | "pause" | "stop" => {
                let state = match cmd {
                    "play" => "playing",
                    "pause" => "paused",
                    _ => "stopped",
                };
                out.push(HostCall::notify(MEDIA, "transport_changed", args_of("state", json!(state))));
            }
            _ => {}
        }
        out
    }

    fn on_event(&self, inst: &mut Instance, _control: LocalId, note: &str, a: &Args) -> Vec<HostCall> {
        let Some(host) = addr(inst).map(str::to_string) else { return Vec::new() };
        match note {
            "timer" if a.get("note").and_then(Value::as_str) == Some("poll") => Self::poll(inst, &host),
            "rx" => {
                let Some(msg) = a.get("data").and_then(Value::as_str).and_then(|d| serde_json::from_str::<Value>(d).ok())
                else {
                    return Vec::new();
                };
                self.on_socket(inst, &msg)
            }
            "http_response" => self.on_http(inst, &host, a),
            _ => Vec::new(),
        }
    }
}

impl Samsung {
    fn on_socket(&self, inst: &mut Instance, msg: &Value) -> Vec<HostCall> {
        match msg.get("event").and_then(Value::as_str).unwrap_or("") {
            "ms.channel.connect" => {
                inst.scratch.insert("ws_up".into(), json!(true));
                let mut out = vec![emit("ed.installedApp.get", None)];
                // A set re-issues a token now and then; keep the newest for the next handshake.
                if let Some(t) = msg.pointer("/data/token").and_then(Value::as_str)
                    && Self::token(inst).as_deref() != Some(t)
                {
                    inst.scratch.insert("token".into(), json!(t));
                    out.push(HostCall::Log { level: "info".into(), msg: "samsung: the TV issued a new token".into() });
                }
                out
            }
            "ms.channel.unauthorized" => {
                inst.scratch.insert("ws_up".into(), json!(false));
                vec![HostCall::warn(
                    "samsung: the TV refused this remote — run its setup again and press Allow, or \
                     remove `Juno` under Settings → General → External Device Manager → Device \
                     Connection Manager → Device List if it was denied there",
                )]
            }
            "ed.installedApp.get" => {
                let Some(list) = msg.pointer("/data/data").and_then(Value::as_array) else {
                    return Vec::new();
                };
                inst.scratch.insert("apps".into(), json!(list));
                let names: Vec<&str> = list.iter().filter_map(|a| a.get("name").and_then(Value::as_str)).collect();
                vec![HostCall::notify(MEDIA, "apps_changed", args_of("apps", json!(names)))]
            }
            _ => Vec::new(),
        }
    }

    fn on_http(&self, inst: &mut Instance, host: &str, a: &Args) -> Vec<HostCall> {
        let url = a.get("url").and_then(Value::as_str).unwrap_or("");
        let body = a.get("body");
        if url.ends_with(":8001/api/v2/") {
            // Standby answers `standby`; a set off at the wall, or asleep without network
            // standby, does not answer at all. Both are off.
            let on = body.and_then(|b| b.pointer("/device/PowerState")).and_then(Value::as_str) == Some("on");
            let was = inst.scratch.insert("power".into(), json!(on)).and_then(|v| v.as_bool());
            let mut out = Vec::new();
            if was != Some(on) {
                out.push(HostCall::notify(TV, "power_changed", args_of("on", json!(on))));
            }
            if !on {
                inst.scratch.insert("ws_up".into(), json!(false));
            } else if !Self::connected(inst) && Self::token(inst).is_some() {
                // Woken since the socket last stood: core only redials a socket it once had.
                out.push(Self::open(inst, host));
            }
            return out;
        }
        if url.contains("RenderingControl") {
            let xml = body.and_then(Value::as_str).unwrap_or("");
            if let Some(v) = between(xml, "CurrentVolume").and_then(|v| v.parse::<u64>().ok()) {
                return vec![HostCall::notify(TV, "volume_changed", args_of("level", json!(v)))];
            }
            if let Some(m) = between(xml, "CurrentMute") {
                return vec![HostCall::notify(TV, "mute_changed", args_of("mute", json!(m == "1")))];
            }
        }
        Vec::new()
    }
}

// ---------------------------------------------------------------------------------------
// Setup: find it, read what it is, pair.
// ---------------------------------------------------------------------------------------

/// An address out of a discovery sighting, without the port it announced from.
fn host_only(s: &str) -> String {
    let s = s.trim();
    match s.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.chars().all(|c| c.is_ascii_digit()) => h.to_string(),
        _ => s.to_string(),
    }
}

/// How many times setup listens for the prompt to be answered, five seconds each after the first
/// thirty — a minute in all, which is longer than the TV leaves its prompt up.
const PAIR_TRIES: u64 = 6;

impl Samsung {
    fn ask_info(host: &str, mut state: Value) -> (SetupStep, Value) {
        state["phase"] = json!("info");
        state["address"] = json!(host);
        (
            SetupStep::Fetch { request: device_info(host), note: format!("asking {host} what it is") },
            state,
        )
    }

    fn flow(&self, state: &Value, input: &Args) -> (SetupStep, Value) {
        let phase = state.get("phase").and_then(Value::as_str).unwrap_or("start");
        let address = state.get("address").and_then(Value::as_str).unwrap_or("").to_string();
        let fail = |reason: String| (SetupStep::Failed { reason }, Value::Null);
        match phase {
            "start" => {
                // What Control4 finds it by (SDDP), then SSDP.
                let found: Vec<&Value> = ["sddp_candidates", "ssdp_candidates"]
                    .iter()
                    .filter_map(|k| state.get(*k).and_then(Value::as_array))
                    .flatten()
                    .collect();
                let mut seen = Vec::new();
                let rows: Vec<PickRow> = found
                    .iter()
                    .filter_map(|f| {
                        let host = host_only(f.get("address")?.as_str()?);
                        if seen.contains(&host) {
                            return None;
                        }
                        seen.push(host.clone());
                        let model = f.get("model").and_then(Value::as_str).unwrap_or("Samsung TV");
                        Some(PickRow { value: host.clone(), cells: vec![model.into(), host], note: String::new() })
                    })
                    .collect();
                let chosen = state.get("chosen_address").and_then(Value::as_str).map(host_only);
                if let Some(host) = chosen.or_else(|| (rows.len() == 1).then(|| rows[0].value.clone())) {
                    return Self::ask_info(&host, json!({}));
                }
                let typed = Field {
                    name: "address".into(),
                    label: "Address".into(),
                    kind: "string".into(),
                    help: "Settings → General → Network → Network Status → IP Settings".into(),
                    default: None,
                    options: Vec::new(),
                    required: true,
                };
                if rows.is_empty() {
                    return (
                        SetupStep::Form {
                            title: "Find your Samsung TV".into(),
                            body: "Nothing answered on the network. Turn the TV on and enter its address.".into(),
                            fields: vec![typed],
                        },
                        json!({ "phase": "typed" }),
                    );
                }
                (
                    SetupStep::Pick {
                        title: "Which TV?".into(),
                        body: String::new(),
                        columns: vec!["Model".into(), "Address".into()],
                        rows,
                        field: "address".into(),
                        manual: Some(typed),
                    },
                    json!({ "phase": "typed" }),
                )
            }

            "typed" => match input.get("address").and_then(Value::as_str).map(host_only) {
                Some(h) if !h.is_empty() => Self::ask_info(&h, json!({})),
                _ => fail("an address is needed".into()),
            },

            "info" => {
                let Some(dev) = input.get("response").and_then(|r| r.get("device")) else {
                    return fail(format!(
                        "nothing answered at http://{address}:8001/api/v2/ — is the TV on, and is \
                         that its address?"
                    ));
                };
                let s = |k: &str| dev.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                if s("TokenAuthSupport") != "true" {
                    return fail(format!(
                        "{} is a 2016–2017 set (no token pairing, remote on port 8001) — this driver \
                         only speaks the 2018-and-later remote API so far",
                        s("modelName")
                    ));
                }
                let next = json!({
                    "phase": "dmr", "address": address,
                    "name": s("name"), "model": s("modelName"), "mac": s("wifiMac"),
                });
                (
                    SetupStep::Fetch {
                        request: HttpRequest::new("GET", format!("http://{address}:9197/dmr")),
                        note: "checking whether it takes an absolute volume".into(),
                    },
                    next,
                )
            }

            "dmr" => {
                let upnp = input.get("status").and_then(Value::as_u64) == Some(200)
                    && input.get("response").and_then(Value::as_str).is_some_and(|x| x.contains(RC));
                let mut next = state.clone();
                next["phase"] = json!("pair");
                next["upnp"] = json!(upnp);
                (
                    SetupStep::Instruct {
                        title: "Allow Juno on the TV".into(),
                        body: "Press Continue, then pick Allow on the prompt that appears on the TV \
                               within thirty seconds. This happens once."
                            .into(),
                        continue_label: "Continue".into(),
                    },
                    next,
                )
            }

            "pair" => {
                let mut next = state.clone();
                next["phase"] = json!("pairing");
                next["tries"] = json!(0);
                (
                    SetupStep::Session {
                        session: None,
                        open: Some(Connect {
                            host: address.clone(),
                            port: REMOTE_PORT,
                            tls: true,
                            client_cert: None,
                            client_key: None,
                        }),
                        accept: None,
                        send: handshake(&address, None),
                        send_bytes: Vec::new(),
                        read_ms: 30_000,
                        close: false,
                        note: "waiting for Allow on the TV".into(),
                    },
                    next,
                )
            }

            "pairing" => {
                if let Some(e) = input.get("error").and_then(Value::as_str) {
                    return fail(format!("could not reach the TV's remote socket: {e}"));
                }
                let heard = input.get("received").and_then(Value::as_str).unwrap_or("");
                for msg in json_objects(heard) {
                    match msg.get("event").and_then(Value::as_str) {
                        Some("ms.channel.connect") => {
                            let Some(token) = msg.pointer("/data/token").and_then(Value::as_str) else {
                                return fail(
                                    "the TV connected without issuing a token — it may not need \
                                     one, which this driver does not support yet"
                                        .into(),
                                );
                            };
                            return (SetupStep::done(vec![Self::candidate(state, token)]), Value::Null);
                        }
                        Some("ms.channel.unauthorized") => {
                            return fail("Deny was chosen on the TV. Run setup again and pick Allow.".into());
                        }
                        Some("ms.channel.timeOut") => {
                            return fail("the TV's prompt timed out. Run setup again.".into());
                        }
                        _ => {}
                    }
                }
                let tries = state.get("tries").and_then(Value::as_u64).unwrap_or(0) + 1;
                if tries >= PAIR_TRIES {
                    return fail("no answer from the TV's prompt.".into());
                }
                let mut next = state.clone();
                next["tries"] = json!(tries);
                (
                    SetupStep::Session {
                        session: input.get("session").and_then(Value::as_u64).map(|s| s as u32),
                        open: None,
                        accept: None,
                        send: String::new(),
                        send_bytes: Vec::new(),
                        read_ms: 5_000,
                        close: false,
                        note: String::new(),
                    },
                    next,
                )
            }

            other => fail(format!("unknown setup phase `{other}`")),
        }
    }

    fn candidate(state: &Value, token: &str) -> Candidate {
        let s = |k: &str| state.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let upnp = state.get("upnp").and_then(Value::as_bool) == Some(true);
        let label = if s("name").is_empty() { format!("Samsung TV ({})", s("address")) } else { s("name") };
        Candidate {
            label,
            kind: s("model"),
            driver_id: "samsung.tv".into(),
            properties: [
                ("Address", json!(s("address"))),
                ("MAC address", json!(s("mac"))),
                ("Token", json!(token)),
                ("Model", json!(s("model"))),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
            capabilities: [
                ("has_discrete_volume".to_string(), json!(upnp)),
                ("has_discrete_mute".to_string(), json!(upnp)),
            ]
            .into_iter()
            .collect(),
            verified: "paired — the TV issued a token".into(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests;

export_driver!(Samsung);
