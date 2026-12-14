# Fixtures

**Recorded** from the living-room set (QN75Q60BDFXZA, firmware reporting API 2.0.25) with
read-only requests only — nothing was paired, pressed or changed. MAC suffix, UUIDs and the
DIAL device id are scrubbed; the shape and every model fact are as the set sent them.

| file | how it was read |
| --- | --- |
| `q60b-device-info.json` | `GET http://<tv>:8001/api/v2/` |
| `q60b-dmr.xml` | `GET http://<tv>:9197/dmr` (UPnP MediaRenderer description) |
| `q60b-getvolume.xml`, `q60b-getmute.xml` | RenderingControl `GetVolume` / `GetMute` SOAP queries |
| `q60b-sddp.txt` | the set's answer to an SDDP `SEARCH` — what Control4 discovers it by |

**Not recorded** — written from the published shape of Samsung's remote-control websocket,
because opening that socket puts a pairing prompt on the TV. Replace these with captures once
the live pairing test has been run:

- `ws-connect.json` — `ms.channel.connect`, carrying the token
- `ws-unauthorized.json` — `ms.channel.unauthorized`, Deny pressed on the prompt
- `ws-installed-apps.json` — the reply to `ed.installedApp.get`
