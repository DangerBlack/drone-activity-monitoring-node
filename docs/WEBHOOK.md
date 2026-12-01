# Webhook notifications

Besides Telegram, the device can POST every drone arrival and departure to
a URL of your choice (`webhook_url` in `config.txt`): an n8n / Make /
Home Assistant workflow, a Slack or Discord incoming webhook, your own
server. Telegram and the webhook are **independent channels**:

- configure one or both; with neither the device only logs to the card and
  reports a configuration error (serial, healthcheck `/fail`);
- each has its own queue entries: if one is down the other still delivers,
  and a channel that already delivered is never re-sent;
- the Telegram **Snooze** button affects Telegram only. The webhook always
  receives every APPEAR and DEPART; filter on the receiving side;
- SD card alerts and the "online" notice are sent on both.

Delivery is at-least-once, like Telegram: after a crash or a network error
the same notification can arrive twice. Use `id` to de-duplicate. The full
body format is in [Message format](#message-format).

## Request

`POST <webhook_url>` with `Content-Type: application/json`. Any `2xx`
answer counts as delivered. `4xx` (except 408 and 429) are permanent errors:
the notification is retried at most 10 times. Network errors, `5xx`, 408 and
429 are retried at every service window without limit.

`http://` URLs are accepted (e.g. n8n on the local network) but the body,
which contains positions, then travels unencrypted. The URL is treated as a
secret: it is never printed on the serial console.

## Message format

Every request body is one JSON object. The fields common to all messages:

| Field | Type | Meaning |
|-------|------|---------|
| `source` | string | Always `"damn"`. Use it to recognise the device. |
| `schema` | integer | Body format version, currently `1`. Bumped only on incompatible changes; new fields can be added without a bump, so ignore fields you do not know. |
| `type` | string | `APPEAR` (drone arrived), `DEPART` (drone left) or `ALERT` (device message). |
| `text` | string | Ready-to-show message, plain text with `\n` line breaks. |
| `content` | string | Same as `text` (Discord reads `content`, Slack reads `text`). |

Drone events (`APPEAR`, `DEPART`) add `id`, `event_id`, `maps` and
`payload`; alerts add `alert`.

## Drone events: `APPEAR` and `DEPART`

| Field | Type | Meaning |
|-------|------|---------|
| `id` | string | Unique per notification **and channel**: `<event_id>/<TYPE>/webhook`. Use it to drop duplicates (delivery is at-least-once). |
| `event_id` | string | `<serial>@<first seen, UTC>`. The same id is in the SD evidence log and in the Telegram message, to match the three. APPEAR and DEPART of one presence share it. |
| `maps.drone` | string or `null` | OpenStreetMap link to the drone position. |
| `maps.pilot` | string or `null` | OpenStreetMap link to the pilot / take-off position. |
| `payload` | object | Raw values, below. |
| `saved_on_sd` | boolean, optional | Present (and `false`) only when the SD card was failing and the notification was sent from memory: it is **not** in the evidence log. |

`payload` (a value is `null` when the drone did not transmit it: never
invented):

| Field | Type | Meaning |
|-------|------|---------|
| `serial` | string | UAS serial number, or `NOID-<radio address>` for a transmitter that sends no Basic ID (that is itself worth documenting). |
| `id_known` | boolean | `false` for `NOID-…` transmitters. |
| `trust` | string | Current verdict: `AUTHENTICATED`, `PLAUSIBLE`, `SUSPICIOUS` or `SPOOFED`. |
| `trust_worst` | string | Worst verdict seen during this presence (meaningful in `DEPART`). |
| `score` | number | Trust score 0–1 (3 decimals). |
| `reasons` | string | Trust engine findings separated by `\|` (e.g. `system_clock_drift\|serial_format`), empty if none. |
| `spoofer` | string or `null` | Name of a known spoofing tool when its signature is recognised. |
| `time` | string | Time of this event: UTC ISO 8601 with milliseconds when `synced`, otherwise an uptime `boot<N>+<seconds>s`. For `DEPART` it is when the departure was decided (last signal + timeout). |
| `time_hhmm` | string | `HH:MM UTC` of `time` (or the uptime form). |
| `synced` | boolean | `false`: no NTP time yet when the event happened; see the `CLOCK` rows of the log to convert. |
| `first_seen` / `last_seen` | string | First and last frame of this presence, same format as `time`. |
| `duration_s` | integer | `last_seen − first_seen` in seconds (0 in `APPEAR`). |
| `drone_lat`, `drone_lon` | number or `null` | Drone position, WGS84 degrees. |
| `alt_m` | number or `null` | Drone altitude in metres: geodetic (WGS84 ellipsoid), or barometric when only that is sent. |
| `height_m` | number or `null` | Height above the take-off point or ground, metres. |
| `speed_mps` | number or `null` | Horizontal speed, m/s. |
| `pilot_lat`, `pilot_lon` | number or `null` | Pilot position, WGS84 degrees. |
| `pilot_kind` | string or `null` | What the pilot position is: `takeoff`, `live` (pilot's current position), `fixed`. |
| `rssi` | integer or `null` | Signal strength, dBm. |
| `transport` | string | Radio it came on: `bt4`, `bt5`, `wifi_beacon`, `wifi_nan`. |
| `model` | string or `null` | Drone model, when the protocol carries it (DJI DroneID). |
| `operator_id` | string or `null` | Operator registration id (EU: national registration number). |

The values in `APPEAR` are those known when the notification was
created; `DEPART` carries the last known values of the whole presence
(here the operator id arrived after the APPEAR, and the verdict dropped to
`SUSPICIOUS`).

### APPEAR

Real output for one of the test drones (BLE 4, take-off position):

```json
{
  "source": "damn",
  "schema": 1,
  "type": "APPEAR",
  "id": "1596F3507452@20261129T110010Z/APPEAR/webhook",
  "event_id": "1596F3507452@20261129T110010Z",
  "text": "🚁 DRONE DETECTED\nSerial: 1596F3507452\nTrust: ℹ️ PLAUSIBLE (score 0.45)\nReasons: serial_format\nAltitude: 117.0 m (h 62.0 m)\nSpeed: 8.2 m/s\nTime: 2026-11-29T11:00:10.100Z [SYNCED]\nRSSI: -68 dBm · via bt4\nDrone position: 40.431890, -74.070120 https://www.openstreetmap.org/?mlat=40.431890&mlon=-74.070120#map=17/40.431890/-74.070120\nTake-off point: 40.431550, -74.069800 https://www.openstreetmap.org/?mlat=40.431550&mlon=-74.069800#map=17/40.431550/-74.069800\nEvent ID: 1596F3507452@20261129T110010Z",
  "content": "(same as text)",
  "maps": {
    "drone": "https://www.openstreetmap.org/?mlat=40.431890&mlon=-74.070120#map=17/40.431890/-74.070120",
    "pilot": "https://www.openstreetmap.org/?mlat=40.431550&mlon=-74.069800#map=17/40.431550/-74.069800"
  },
  "payload": {
    "alt_m": 117.0,
    "drone_lat": 40.43189,
    "drone_lon": -74.07012,
    "duration_s": 0,
    "first_seen": "2026-11-29T11:00:10.000Z",
    "height_m": 62.0,
    "id_known": true,
    "last_seen": "2026-11-29T11:00:10.100Z",
    "model": null,
    "operator_id": null,
    "pilot_kind": "takeoff",
    "pilot_lat": 40.43155,
    "pilot_lon": -74.0698,
    "reasons": "serial_format",
    "rssi": -68,
    "score": 0.45,
    "serial": "1596F3507452",
    "speed_mps": 8.25,
    "spoofer": null,
    "synced": true,
    "time": "2026-11-29T11:00:10.100Z",
    "time_hhmm": "11:00 UTC",
    "transport": "bt4",
    "trust": "PLAUSIBLE",
    "trust_worst": "PLAUSIBLE"
  }
}
```

### DEPART

The same drone leaving:

```json
{
  "source": "damn",
  "schema": 1,
  "type": "DEPART",
  "id": "1596F3507452@20261129T110010Z/DEPART/webhook",
  "event_id": "1596F3507452@20261129T110010Z",
  "text": "🛫 DRONE LEFT\nSerial: 1596F3507452\nLast signal: 2026-11-29T11:00:19.950Z\nTime present: 9s\nFinal trust: ⚠️ SUSPICIOUS\nEvent ID: 1596F3507452@20261129T110010Z",
  "content": "(same as text)",
  "maps": {
    "drone": "https://www.openstreetmap.org/?mlat=40.431890&mlon=-74.070120#map=17/40.431890/-74.070120",
    "pilot": "https://www.openstreetmap.org/?mlat=40.431550&mlon=-74.069800#map=17/40.431550/-74.069800"
  },
  "payload": {
    "alt_m": 117.0,
    "drone_lat": 40.43189,
    "drone_lon": -74.07012,
    "duration_s": 9,
    "first_seen": "2026-11-29T11:00:10.000Z",
    "height_m": 62.0,
    "id_known": true,
    "last_seen": "2026-11-29T11:00:19.950Z",
    "model": null,
    "operator_id": "FIN87astrdge12k8",
    "pilot_kind": "takeoff",
    "pilot_lat": 40.43155,
    "pilot_lon": -74.0698,
    "reasons": "system_clock_drift|serial_format",
    "rssi": -68,
    "score": 0.3,
    "serial": "1596F3507452",
    "speed_mps": 8.25,
    "spoofer": null,
    "synced": true,
    "time": "2026-11-29T11:02:20.000Z",
    "time_hhmm": "11:02 UTC",
    "transport": "bt4",
    "trust": "SUSPICIOUS",
    "trust_worst": "SUSPICIOUS"
  }
}
```

## Alerts: `ALERT`

| Field | Type | Meaning |
|-------|------|---------|
| `alert` | string | Which alert, below. |

| `alert` | When | Text starts with |
|---------|------|------------------|
| `online` | First boot with a new configuration. Sent **once per configuration**: the device keeps a fingerprint (hash) of the settings in `state/config-id.txt` once every channel has the message, so reboots and boot loops stay silent; changing any value in `config.txt` sends it again. | `✅ D.A.M.N. online` |
| `failing` | The SD card stopped accepting writes (3 in a row). Evidence is not being saved; notifications go on from memory. | `⚠️ SD card failing` |
| `recovered` | The card accepts writes again after a `failing`. | `✅ SD card writable again` |
| `range` | A spot of the range tester ([`tools/range-tester`](../tools/range-tester/README.md)) was heard: best RSSI per radio. | `📶 Range test - spot` |
| `boot` | Booted without a readable card (evidence on internal memory), or the card is back and the evidence saved on internal memory was copied to it. | `⚠️ SD card not readable at boot` / `✅ SD card available again` |

Alerts are not queued on the card (it may be the thing that is broken):
they are kept in memory and retried at every service window until
delivered.

```json
{
  "source": "damn",
  "schema": 1,
  "type": "ALERT",
  "alert": "online",
  "text": "✅ D.A.M.N. online: new configuration applied.\nFirmware 0.1.0, boot #155\nWi-Fi: Casa\nNotifications: Telegram + webhook\nHealthcheck: on\nStorage: SD card\nConfig id: c88cec53\nListening for Remote ID (Bluetooth + Wi-Fi). This message is sent once per configuration.",
  "content": "(same as text)"
}
```

## n8n in two nodes

1. **Webhook** node, method POST, path of your choice. Copy its production
   URL into `webhook_url`.
2. An **IF** node on `{{$json.body.type}}` and `{{$json.body.payload.trust}}`
   (e.g. e-mail only for `APPEAR`, or only when the trust is `SUSPICIOUS` or
   `SPOOFED`), followed by Send Email / Telegram / anything else, using
   `{{$json.body.text}}` as the message. Alerts have `type` `ALERT` and no
   `payload`: route them on `{{$json.body.alert}}` (e.g. ignore `online`).
