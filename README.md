# Samsung

Samsung Tizen TVs from 2018 on, over the set's own remote-control websocket (the one the
SmartThings app's remote uses), with UPnP RenderingControl for absolute volume and mute and
Wake-on-LAN for power on.

One box, two things it does, the same split as Hisense, VIZIO and Roku: power, volume and input
belong to the `tv` ("Screen"), and apps, transport and the d-pad belong to the `media_player`
("Smart Hub").

## Setup

The set is found the way Control4 finds it. Every Tizen set answers an SDDP search as
`Samsung:<model>`, naming a `tv_ip_Samsung_<model>.c4z` driver, and SSDP
`urn:samsung.com:device:IPControlServer:1` is the fallback. An address can also be typed in.

Setup then:

1. reads `http://<tv>:8001/api/v2/` (no login needed) for the name, model, MAC and whether the set
   pairs with tokens;
2. reads the UPnP description at `:9197/dmr` and claims absolute volume and mute only if it lists
   RenderingControl;
3. opens `wss://<tv>:8002/api/v2/channels/samsung.remote.control?name=Juno`, which puts an
   **Allow / Deny prompt on the TV**. Allow answers with a token, which is stored as the `Token`
   property.

Pairing happens in setup and never at runtime: core redials a dropped websocket by replaying the
first handshake, so the token has to be in that handshake from the start, or the prompt would
come back every time the set woke up.

After adding it, set **HDMI inputs** to the number of jacks on the back. The manifest declares
HDMI 1–4, and the remote API cannot report how many there are. Q60-series sets have 3.

## What the API can and can't do

| | How |
| --- | --- |
| On | Wake-on-LAN to the MAC the set reports |
| Off | `KEY_POWER`, sent only while the last poll said `PowerState: on`, because the key is a toggle |
| Power state | `PowerState` from `:8001/api/v2/` on each poll. No answer counts as off |
| Input | `KEY_HDMI1`–`KEY_HDMI4`, sent blind. The API cannot read the current input back |
| Volume, mute | UPnP `SetVolume` / `SetMute`, polled with `GetVolume` / `GetMute`, plus the volume keys |
| Apps | `ed.installedApp.get` lists them and `ed.apps.launch` starts one by the set's own `appId`. The catalog's `tizen` string (the installed name) picks the entry |
| Transport, d-pad, Home | Remote keys |

Not declared, so not offered: skip (no next/previous key that apps honour), channel control,
hold-to-ramp, ARC, built-in sources, and the current input as state.

## Verified vs assumed

Everything marked **verified** was read from the living-room set (QN75Q60BDFXZA, 192.168.1.133)
using **read-only** requests. Nothing was paired, no key was sent, and nothing was changed. The
recordings are in [`fixtures/`](fixtures/) and pinned by
`the_living_room_set_is_a_2022_q60b_with_token_pairing`.

| Fact | Status | Evidence |
| --- | --- | --- |
| Model `QN75Q60BDFXZA`, platform `22_NIKEL_UHD`, Tizen, API 2.0.25 | verified | `GET :8001/api/v2/` |
| `TokenAuthSupport: true`, so wss on 8002 with a token | verified (flag) | device-info. Ports 8001 and 8002 open |
| MAC `a0:d0:5b:…` is the wired MAC, even though the field is called `wifiMac` | verified | matched the ARP table |
| `PowerState` reads `on` while on | verified | device-info |
| `PowerState` reads `standby` in standby / no answer when off | assumed | not observed; the set was on |
| UPnP RenderingControl at `:9197/upnp/control/RenderingControl1` | verified | `/dmr` description, `GetVolume` → 43, `GetMute` → 0 |
| `SetVolume` / `SetMute` work | assumed | standard RenderingControl; not sent |
| SDDP answer `Samsung:QN75Q60BDFXZA`, driver `tv_ip_Samsung_QN75Q60BDFXZA.c4z` | verified | SDDP `SEARCH` reply |
| SSDP `urn:samsung.com:device:IPControlServer:1` | verified | M-SEARCH reply |
| Pairing prompt → `ms.channel.connect` carrying `data.token` | assumed | published protocol; the fixture is not a capture |
| Keys (`KEY_VOLUP`, `KEY_POWER`, …) over the socket | assumed | published protocol |
| `KEY_HDMI1`–`3` select that input on a 2022 set | **assumed, the biggest risk** | reported working on some Tizen sets and not others |
| `ed.installedApp.get` answers on 2022 firmware | assumed | some 2021+ firmware reportedly ignores it |
| `ed.apps.launch` with `DEEP_LINK` / `NATIVE_LAUNCH` | assumed | published protocol |
| Wake-on-LAN wakes it | assumed | needs *Settings → General → Network → Expert Settings → Power On with Mobile* |
| 3 HDMI inputs on a Q60B | assumed | Samsung lists 3 for sibling Q60 models; count the jacks |
| `warmup_ms = 8000` from WoL to a socket that takes keys | assumed | not measured |
| 2016–2017 sets (no token, ws on 8001) | not supported | setup refuses them by name |

## Still needs a live test

Each of these sends something to the TV, so schedule them for when nobody is watching:

1. **Pairing.** Run setup and press Allow. Confirm a token comes back, then capture the real
   `ms.channel.connect` and replace `fixtures/ws-connect.json` with it.
2. **Wake-on-LAN.** Put the set in standby, send `on`, and time how long it takes until a key
   works. Set `warmup_ms` from that, and enable *Power On with Mobile* if nothing happens.
3. **Input switching.** `set_input` 1001 should land on the Denon (HDMI 1) and 1003 on the camera
   DVR (HDMI 3). If `KEY_HDMIn` does nothing, the fallback is SmartThings' cloud input command, a
   design change that needs deciding first.
4. **Power state in standby.** Confirm `PowerState: standby`, and that `off` (a toggle) never turns
   it back on.
5. **Volume.** Check `set_volume` and `set_mute` over UPnP, and that the poll follows the hardware
   remote.
6. **Apps.** Confirm the installed list arrives and Netflix / YouTube launch. Capture the reply into
   `fixtures/ws-installed-apps.json`.

## Building

```bash
cargo test
cargo build --release --target wasm32-wasip1
```

Releases are built by [`junohouse/driver-ci`](https://github.com/junohouse/driver-ci): push to
`main` for a beta, or tag `v1.2.0` for a release. To work on this against a local core checkout,
uncomment the `[patch]` block in `Cargo.toml`.
