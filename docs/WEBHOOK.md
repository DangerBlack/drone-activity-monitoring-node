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
the same notification can arrive twice. Use `id` to de-duplicate.

## Request

`POST <webhook_url>` with `Content-Type: application/json`. Any `2xx`
answer counts as delivered. `4xx` (except 408 and 429) are permanent errors:
the notification is retried at most 10 times. Network errors, `5xx`, 408 and
429 are retried at every service window without limit.

`http://` URLs are accepted (e.g. n8n on the local network) but the body,
which contains positions, then travels unencrypted. The URL is treated as a
secret: it is never printed on the serial console.

## Drone event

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
    "serial": "1596F3507452",
    "id_known": true,
    "trust": "PLAUSIBLE",
    "trust_worst": "PLAUSIBLE",
    "score": 0.45,
    "reasons": "serial_format",
    "spoofer": null,
    "time": "2026-11-29T11:00:10.100Z",
    "time_hhmm": "11:00 UTC",
    "synced": true,
    "first_seen": "2026-11-29T11:00:10.000Z",
    "last_seen": "2026-11-29T11:00:10.100Z",
    "duration_s": 0,
    "drone_lat": 40.43189,
    "drone_lon": -74.07012,
    "alt_m": 117.0,
    "height_m": 62.0,
    "speed_mps": 8.25,
    "pilot_lat": 40.43155,
    "pilot_lon": -74.0698,
    "pilot_kind": "takeoff",
    "rssi": -68,
    "transport": "bt4",
    "model": null,
    "operator_id": null
  }
}
```

- `type`: `APPEAR` (drone arrived) or `DEPART` (left: `last_seen` and
  `duration_s` then cover the whole presence, `trust_worst` the worst
  verdict seen).
- `payload.trust`: `AUTHENTICATED`, `PLAUSIBLE`, `SUSPICIOUS` or `SPOOFED`;
  `reasons` lists the trust engine's findings separated by `|`; `spoofer`
  names a known spoofing tool when its signature is recognised.
- `payload.pilot_kind`: `takeoff`, `live`, `fixed`, or `null`.
- `payload.synced`: `false` means the device had no NTP time yet: `time` is
  then an uptime (`boot7+123.456s`), see the `CLOCK` rows of the log.
- `id`: unique per notification and channel; use it to drop duplicates.
- `event_id`: the same id written in the SD evidence log and shown in the
  Telegram message, to match the three.
- `text` / `content`: ready-to-show message (Slack reads `text`, Discord
  reads `content`).
- `maps`: map links, `null` when the drone did not transmit that position.
- `payload`: raw values, `null` when not transmitted (never invented).
  The exact field list is `Payload` in `damn-core/src/outbox.rs`.
- When the SD card is failing the notification is sent from memory and has
  `"saved_on_sd": false` (the text says so too).

## Alerts (SD card, online)

```json
{
  "source": "damn",
  "schema": 1,
  "type": "ALERT",
  "alert": "failing",
  "text": "⚠️ SD card failing: evidence is NOT being saved. ...",
  "content": "(same as text)"
}
```

`alert` is one of:

- `failing`, `recovered`: the SD card stopped / started again accepting
  writes;
- `boot`: booted without the card, or card back with evidence recovered
  from internal memory;
- `online`: first boot with a new configuration ("online, all good", with
  Wi-Fi name, channels, storage and a short config id). Sent **once per
  configuration**: the device keeps a fingerprint (hash) of the settings in
  `state/config-id.txt` once every channel has the message, so reboots and
  boot loops stay silent; changing any value in `config.txt` sends it
  again.

## n8n in two nodes

1. **Webhook** node, method POST, path of your choice. Copy its production
   URL into `webhook_url`.
2. An **IF** node on `{{$json.body.type}}` and `{{$json.body.payload.trust}}`
   (e.g. e-mail only for `APPEAR`, or only when the trust is `SUSPICIOUS` or
   `SPOOFED`), followed by Send Email / Telegram / anything else, using
   `{{$json.body.text}}` as the message.
