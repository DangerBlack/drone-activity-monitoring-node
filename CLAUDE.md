# CLAUDE.md — D.A.M.N., Drone Activity Monitoring Node (Rust / ESP32-S3)

> File di contesto per Claude Code. Scopo, vincoli, architettura e convenzioni.
> Leggilo sempre prima di proporre modifiche al codice.

---

## 1. Scopo del progetto

Dispositivo **fisso, sempre acceso**, basato su **ESP32-S3**, che resta in ascolto
dei segnali **Remote ID** dei droni e, quando un drone compare sopra la proprieta':

1. ne registra i dati su microSD (prova locale, persistente), **incluso il
   verdetto di affidabilita'** (vedi §2);
2. invia una **notifica Telegram** con i dettagli, le due posizioni (drone +
   pilota) e un bottone **SNOOZE**;
3. invia una **notifica di uscita** quando il drone si allontana.

Caso d'uso: documentare in modo difensivo i sorvoli non autorizzati del proprio
domicilio (casa isolata: anche un singolo sfioramento e' significativo), per
fornire un pacchetto di prove alle forze dell'ordine.

### Natura del progetto — IMPORTANTE
Ricevitore **puramente passivo**. Capta solo trasmissioni Remote ID che i droni
sono gia' obbligati per legge a emettere in chiaro.
- **MAI** jamming, spoofing GPS, disturbo radio o trasmissione di Remote ID falsi.
- Qualunque richiesta in quella direzione va rifiutata: fuori scope.

---

## 2. Spoof detection come feature di prima classe

Remote ID e' un *claim*, non una prova: chiunque puo' trasmettere qualsiasi
serial/posizione. Il crate `remoteid` include un **trust engine** che assegna a
ogni trasmettitore un verdetto: **Authenticated / Plausible / Suspicious /
Spoofed** (con firme DRIP RFC 9575 quando presenti).

Requisito: il verdetto **non e' decorativo**. Deve:
- essere scritto in **ogni riga di log** (campo `trust`);
- comparire in **ogni notifica** Telegram;
- NON alterare la decisione di loggare/notificare (si registra tutto, anche un
  `Spoofed`: anzi, uno spoof sopra casa e' esso stesso un fatto da documentare).

---

## 3. Stack e ambiente — DECISIONE CHIAVE

**OS sviluppo:** Linux.

### std/esp-idf vs no_std/esp-hal (decisione presa, ribaltabile)
Scelto: **`std` via ESP-IDF** (`esp-idf-svc` / `esp-idf-hal` / `esp-idf-sys`).
Motivo: il progetto richiede HTTPS (Telegram), filesystem FAT su SD, NTP e Wi-Fi
station on-demand. In `no_std` (come fa il repo di riferimento) TLS e filesystem
sono molto onerosi; ESP-IDF li fornisce gia' pronti con wrapper Rust ergonomici.
Il crate `remoteid` e' `no_std` ma funziona identico dentro un binario `std`
(e' solo un decoder di byte), quindi non si perde nulla sul fronte decodifica.
- Alternativa (NON scelta): `no_std` + `esp-hal` su C3/C6, aderente al repo di
  riferimento, piu' leggera ma con rete/SD molto piu' faticose. Valutarla solo se
  si rinuncia a HTTPS/SD a bordo.

### Toolchain
- Target: **ESP32-S3 = Xtensa** -> toolchain via **`espup`** (installa Rust
  Xtensa + ESP-IDF). Target `xtensa-esp32s3-espidf`.
- Flashing/monitor: **`espflash`** / `cargo-espflash` (`cargo run` compila,
  flasha e apre il monitor).
- Build system: `cargo` + `esp-idf-sys` (scarica/compila ESP-IDF al primo build).

### Crate chiave
- **`remoteid`** (crates.io, `0.4`, `default-features = false, features =
  ["std", "verify"]`): decode ASTM F3411 + EN 4709-002 + DJI DroneID, trust
  engine. E' il cuore; non reimplementare il parsing. `std` abilita il
  `Tracker` (trust per trasmettitore + controlli tra trasmettitori, es. stesso
  serial da due radio = `IdentityClone`, memoria limitata); `verify` abilita
  la verifica firme DRIP (verdetto `Authenticated`). Su ESP-IDF abbiamo std,
  quindi nessun costo di portabilita'.
- Riferimento d'integrazione: repo **`Mattbusel/remoteid-esp32`** (MIT). NB: e'
  C3/C6 RISC-V + `esp-hal` no_std; da noi serve come guida/materiale, NON come
  base diretta. Cosa prendere e cosa no e' dettagliato in **§12b** (leggere prima
  di scrivere `decode.rs`, `rid_capture.rs` e i test).

---

## 4. Hardware

### Board
- **ESP32-S3-WROOM-1 N16R8** (16 MB flash, 8 MB PSRAM), pin header gia' saldati.
- Antenna su PCB (WROOM-1, non 1U): portata medio-corta. Nessun connettore esterno.
- Alimentazione: caricatore USB-C standard (sempre acceso).
- NB: l'S3 (Xtensa) non e' il target di default del repo di riferimento (C3/C6
  RISC-V). Capace di Wi-Fi + BT5, ma toolchain e feature vanno impostate per S3.

### Modulo microSD (SPI) — collegamento con Dupont F-F, nessuna saldatura

| Modulo SD | ESP32-S3 | Note |
|-----------|----------|------|
| VCC       | **5V**   | il modulo ha regolatore interno; NON a 3V3 |
| GND       | GND      | |
| MISO      | GPIO13   | |
| MOSI      | GPIO11   | |
| SCK       | GPIO12   | |
| CS        | GPIO10   | configurabile |

Nessun componente passivo aggiuntivo (pull-up gia' sul modulo).

### Clock
Nessun RTC hardware. Ora via NTP (vedi §7); drift tra sync trascurabile ma
dichiarato nei log.

---

## 4b. Capacita' radio da coprire

Il Remote ID viaggia su: Wi-Fi Beacon, Wi-Fi NAN, Bluetooth 4 Legacy, Bluetooth 5
Long Range + Extended Advertising. L'S3 copre tutte e quattro. La cattura e'
il pezzo tecnicamente rischioso (vedi §12), in particolare BLE5 Long Range/coded
PHY e Wi-Fi promiscuous.

---

## 5. Vincolo centrale: conflitto radio e Wi-Fi on-demand

Una sola radio Wi-Fi non puo' insieme stare in promiscuous mode (cattura beacon
droni) e connessa in station mode (Telegram/NTP/getUpdates).

**Strategia:** Wi-Fi **on-demand**.
- Default = **ascolto puro**, nessuna rete connessa -> copertura di cattura piena.
- Ci si connette **solo** quando serve (flush outbox, NTP, healthcheck, getUpdates
  per lo snooze), per il tempo minimo, poi si torna in ascolto.

Conseguenze accettate:
- **Bluetooth** continua a funzionare durante le finestre Wi-Fi -> copertura BT piena.
- **Cattura Wi-Fi droni = parziale**: durante le finestre di servizio non si ascolta.
- Finestre di servizio il piu' corte possibile.

Espansione futura (NON ora): seconda board come ricevitore dedicato + prima come
gateway, per copertura Wi-Fi piena.

---

## 6. Architettura — macchina a stati

```
    [LOAD_CONFIG]      (boot: legge config.txt da SD, fallback ai default)
          |
    [LOAD_STATE]       (boot: carica outbox pendente + tabella snooze da SD)
          |
    [COLD_START_SYNC]  (boot: 1 tentativo di connessione per NTP)
          |
    +-> [LISTENING] -------------------------------------+
    |      scan BT + capture Wi-Fi; decode via `remoteid`|
    |      -> trust verdict; aggiorna tabella droni;     |
    |      rileva APPEAR/DEPART; scrive LOG + OUTBOX      |
    |              |                                      |
    |   serve finestra di servizio?                      |
    |   (outbox non vuota OR e' ora NTP/health)          |
    |              | si                                   |
    |      [WIFI_SERVICE]                                 |
    |        1. connect Wi-Fi                             |
    |        2. se dovuto: NTP + healthcheck ping         |
    |        3. getUpdates -> gestisci callback SNOOZE     |
    |        4. flush OUTBOX (rispettando snooze)         |
    |        5. disconnect Wi-Fi                           |
    |              |                                      |
    +--------------+  torna in LISTENING                  |
```

### Rilevamento APPEAR / DEPART (semplice, come richiesto)
- Tabella droni presenti, chiave = **UAS serial / Basic ID**.
- Primo pacchetto di un serial assente -> **APPEAR**: log + enqueue notifica
  ingresso.
- Pacchetti successivi: aggiornano `last_seen` + campione **TRACK** throttled.
- `now - last_seen > disappear_timeout` (default 120 s) -> **DEPART**: log +
  enqueue notifica uscita + rimozione.
- **Isteresi** = il disappear_timeout. Assorbe i micro-dropout di bordo.
- **Nessun debounce pesante**: la casa e' isolata, ogni rientro reale si logga e
  si notifica. Il controllo "non spammare" e' demandato allo SNOOZE (§9).

---

## 7. Orologio, NTP, drift, healthcheck

- **NTP** in una finestra `WIFI_SERVICE`, intervallo configurabile (default 3 h,
  `ntp_interval_s`).
- **Cold-start sync** al boot: tentativo di connessione per avere l'ora prima di
  loggare. Se no rete -> LISTENING con timestamp su uptime, record `UNSYNCED`;
  dal primo NTP in poi `SYNCED`. Ogni riga di log porta il flag.
- **Drift** tra sync accettato (secondi). RTC hardware (DS3231) solo se serve ora
  certa con blackout prolungati — fuori scope.
- **Healthchecks.io (dead-man's switch):** ping a `healthcheck_url` per dire "vivo".
  Default agganciato alla finestra NTP (stesso intervallo). Impostare **grace
  ampio** (period 3 h, grace 30-45 min) perche' un ping puo' ritardare durante
  l'invio di notifiche. Opzionale `healthcheck_interval_s` per disaccoppiarlo.

---

## 8. Log (evidence) e rotazione

- **Compatto, una riga per evento**, CSV-like. **Rotazione giornaliera**:
  `/logs/rid-YYYYMMDD.csv`. Cap opzionale per dimensione.
- Tipi di riga: `APPEAR`, `TRACK` (throttle default 3 s, `track_interval_s`),
  `DEPART`.
- Campi minimi:
  `timestamp, time_synced, event_type, uas_serial, trust, drone_lat, drone_lon,
  drone_alt, pilot_lat, pilot_lon, speed, rssi`
  (campi assenti nel pacchetto -> vuoti, mai inventati; `trust` = verdetto §2).
- Log = catena di custodia: mai modificare a posteriori; sempre dati grezzi.
- Il log **non e' mai soggetto a SNOOZE**: lo snooze silenzia solo le notifiche.

---

## 9. Notifiche Telegram + SNOOZE

Invio via **Bot API** su HTTPS (ESP-IDF fornisce TLS). Tutte le notifiche passano
**sempre** dall'outbox (§10): mai inviare senza prima persistere.

### Messaggi
- **Ingresso (APPEAR):**
  1. testo: serial, **trust verdict**, quota, velocita', ora, flag sync, RSSI,
     + un **event_id** univoco (serial+timestamp) visibile, cosi' un raro
     duplicato e' riconoscibile a colpo d'occhio;
  2. `sendLocation` posizione **drone**;
  3. `sendLocation` posizione **pilota / decollo**;
  4. **inline keyboard** con bottone `😴 Snooze 3h`, `callback_data =
     "snooze:<uas_serial>"`.
- **Uscita (DEPART):** testo con durata presenza e ora di uscita.

### SNOOZE (silenzia un drone specifico per 3 h)
- La pressione del bottone arriva come **callback_query**: la si legge con
  `getUpdates` durante la finestra `WIFI_SERVICE` (step 3 della §6). Offset di
  getUpdates **persistito** su SD per non riprocessare.
- Alla ricezione di `snooze:<serial>`: scrivi in **tabella snooze persistente**
  (`/state/snooze.txt`) la coppia `serial -> expiry (now + snooze_duration_s,
  default 10800)`; poi `answerCallbackQuery` (ferma lo spinner) ed eventuale
  `editMessageText` di conferma.
- **Prima di enqueue** di qualsiasi notifica per un serial: se `now < expiry` in
  tabella -> **salta la notifica** (ma **logga comunque** l'evento su SD).
- Latenza: lo snooze diventa effettivo dalla finestra successiva; durante un
  evento attivo le finestre sono frequenti -> praticamente immediato.
- La tabella snooze e' **persistita** (sopravvive ai riavvii) e si auto-pulisce
  delle entry scadute.

### Errori d'invio
- `429 Too Many Requests` (con `retry_after`) e' l'unico errore d'invio reale da
  gestire: attendi `retry_after` e ritenta.
- Telegram **non** deduplica `sendMessage` identici e non offre idempotenza:
  i duplicati non danno errore (vedi §10). Caso cosi' raro da essere accettato.

---

## 10. Outbox pattern (at-least-once)

Due file **distinti** su SD:
1. **Evidence log** (§8) — permanente, append-only, rotazione. E' la prova.
2. **Outbox** — coda transitoria notifiche (`/outbox/pending.ndjson`), un record
   per riga: `id`, `type` (APPEAR/DEPART), `event_id`, `payload`, `state`,
   `attempts`.

Flusso:
- Alla rilevazione: **prima** scrivi log + outbox, **poi** eventuale invio. La
  prova e' salva anche con rete giu' o riavvio.
- `flush` (in WIFI_SERVICE): per ogni pendente -> `state=SENDING` (persistito) ->
  invia -> su OK `state=SENT`/rimozione. Il crash resta possibile solo nella
  finestra minima tra OK e scrittura SENT.
- **At-least-once scelto consapevolmente**: meglio un raro duplicato che una
  notifica persa (sistema probatorio). L'`event_id` rende il duplicato
  riconoscibile; al boot un record `SENDING` ambiguo si confronta con un
  **sent-marker** persistente per event_id (c'e' -> no-op + cleanup; non c'e' ->
  ritenta).
- Al **boot**, outbox non vuota -> ritentata al primo WIFI_SERVICE. Nessuna
  notifica persa per riavvio.

Exactly-once impossibile su questa API: documentato e accettato.

---

## 11. Configurazione e credenziali — da file sulla SD

Tutta la config (credenziali + parametri) da **`config.txt`** sulla root della SD,
formato **`.ini` / `key=value`**, `#` per commenti. Niente segreti compilati ->
si cambia Wi-Fi/token/parametri editando un file e riavviando, **senza riflashare**.

Modulo **`config_loader`**: parsing; **default compilati** per ogni chiave
mancante; robustezza a SD assente / file mancante / righe malformate (niente
panic; errore chiaro su seriale; credenziali essenziali assenti -> modalita'
degradata che logga/ascolta ma non si connette, segnalata).

### Sicurezza — scelta consapevole
Credenziali **in chiaro** sulla SD. Accettato: sono comunque estraibili da un dump
della flash, quindi proteggere solo la SD sarebbe teatro della sicurezza. Minaccia
reale = **accesso fisico**, mitigata dal device **in casa**. Credenziali rotabili
in minuti. Nessuna cifratura. **Mai** loggare segreti su seriale.

### Esempio `config.txt`
```ini
# --- Rete ---
wifi_ssid       = LaMiaRete
wifi_password   = cambiami
# --- Telegram ---
telegram_token  = 123456:ABC...
telegram_chat   = 987654321
# --- Monitoraggio ---
healthcheck_url = https://hc-ping.com/xxxxxxxx
# --- Tuning (secondi) ---
ntp_interval_s        = 10800   # 3h
# healthcheck_interval_s = 3600 # opz.: disaccoppia da NTP
disappear_timeout_s   = 120
track_interval_s      = 3
snooze_duration_s     = 10800   # 3h
wifi_connect_timeout_s = 20
# --- Pin SD (opzionali; default nel firmware) ---
# sd_cs = 10 ; sd_sck = 12 ; sd_mosi = 11 ; sd_miso = 13
```

`config.example.txt` versionato come template. `.gitignore` esclude copie locali
di `config.txt` (comunque i segreti non stanno nel repo).

---

## 12. Dipendenze e rischi da verificare (primo blocco di lavoro)

La **cattura radio e' il pezzo rischioso**, confermato dal fatto che persino
`remoteid-esp32` lascia `ble_scan.rs` come ultimo miglio. Prima di andare avanti:
1. Confermare toolchain **S3/Xtensa via espup** e build `std`/esp-idf funzionante.
2. **BLE scan incl. BLE5 Extended Advertising / Long Range (coded PHY)** in Rust
   su esp-idf: valutare `esp32-nimble` (host NimBLE) vs `esp-wifi`. Verificare che
   l'Extended Advertising sia ricevibile. RISCHIO PRINCIPALE.
3. **Wi-Fi promiscuous / beacon + NAN capture**: probabilmente via `esp-idf-sys`
   FFI (`esp_wifi_set_promiscuous` + callback). Verificare.
4. **SD FAT** via esp-idf vfs (`esp_vfs_fat_*`) o crate equivalente.
5. **HTTPS a Telegram**: `esp-idf-svc` `EspHttpConnection` con TLS (mbedtls).
6. **NTP/SNTP** via `esp-idf-svc`.
7. Integrazione **`remoteid`** (`default-features = false`) nel binario std:
   confermare build e feed dei byte dal layer di cattura.
Non assumere ricevitore "chiavi in mano": decode+trust sono pronti (`remoteid`),
tutto il resto (cattura live, config, outbox, netservice, notifier, snooze) e'
sviluppo nuovo.

---

## 12b. Cosa riusare dal repo `Mattbusel/remoteid-esp32` (MIT)

Repo clonabile: `https://github.com/Mattbusel/remoteid-esp32`. Criterio: si prende
cio' che e' **indipendente dalla board**; si scarta cio' che e' legato allo stack
C3/esp-hal/no_std (noi: S3/esp-idf/std).

**DA RIUSARE / STUDIARE DA VICINO:**
- **`src/detector.rs`** -> modello diretto per il nostro **`decode.rs`**. E' decode
  + verdetto di trust, **indipendente dalla board**, compila anche per `cargo test`
  su laptop. Mostra come cablare il crate `remoteid` e ottenere il Verdict. ALTO VALORE.
- **`src/captures.rs`** -> **fixture di test**. Frame reali DJI DroneID e ASTM
  "cotti" nel binario. Usarli in **M3** per provare tutta la catena
  decode -> trust -> log -> outbox -> notifica PRIMA che la radio live funzioni.
  Portare questi frame reali nei nostri test.
- **`src/ble_scan.rs`** -> **mappa concettuale** del pezzo difficile (accendere la
  radio BLE e passare i byte al decoder). E' il "last mile" lasciato aperto nel
  repo. ATTENZIONE: scritto per `esp-wifi`/no_std; da noi va riscritto per
  esp-idf/std (NimBLE via `esp32-nimble` o FFI). Leggere per capire il flusso, non
  copiare.
- Bonus: `detector.rs`/`remoteid` decodificano anche **DJI DroneID**, non solo
  ASTM standard. Mantenere questa capacita' (molti droni reali sono DJI).

**DA NON PRENDERE (stack diverso):**
- `src/main.rs` -> bring-up ESP32-C3 con esp-hal no_std. Noi: S3 + esp-idf std.
  Guardare solo la forma del loop di scansione, non il bring-up.
- `Cargo.toml`, `rust-toolchain.toml`, `.cargo/config.toml` -> target/HAL sbagliati
  per noi (C3 RISC-V / esp-hal vs S3 Xtensa / esp-idf). Da rifare da zero.
- `rustfmt.toml` -> copiabile solo se si vuole lo stesso stile.

**Licenza:** MIT -> riuso lecito con attribuzione (citare l'autore nei file derivati).

**Nota onesta:** il repo fa risparmiare su decode, trust engine e dati di test, ma
NON sul pezzo piu' critico per noi (cattura radio viva), che li' e' proprio cio'
che manca ed e' scritto per un altro stack. Spinta iniziale, non scorciatoia sul
lavoro difficile.

---

## 13. Struttura del repository

Due crate **separati** (non workspace: target e toolchain diversi).

```
.
|-- CLAUDE.md
|-- config.example.txt          # template da copiare sulla SD come config.txt
|-- rustfmt.toml
|-- damn-core/              # logica board-independent, `cargo test` su laptop
|   |-- src/
|   |   |-- config.rs           # config.txt -> Config (default, warning, mai panic)
|   |   |-- clock.rs            # Timestamp SYNCED/UNSYNCED, sync NTP, drift
|   |   |-- decode.rs           # RawFrame -> Sighting (Tracker + trust). Modello: detector.rs
|   |   |-- drone_table.rs      # APPEAR/TRACK/DEPART, isteresi, throttle
|   |   |-- evidence.rs         # CSV giornaliero /logs/rid-YYYYMMDD.csv
|   |   |-- outbox.rs           # /outbox/pending.ndjson at-least-once + sent-marker
|   |   |-- snooze.rs           # /state/snooze.txt
|   |   |-- telegram.rs         # Bot API sopra trait `Http`
|   |   |-- webhook.rs          # canale webhook: POST JSON (n8n, Slack, Discord)
|   |   |-- notify.rs           # Record -> messaggi (testo + 2 location + bottone)
|   |   |-- app.rs              # boot/Pipeline (LISTENING)/NetService (WIFI_SERVICE), trait `Platform`
|   |   |-- storage.rs          # salute SD: errori, prova periodica, avvisi
|   |   |-- capture.rs          # pre-filtri Wi-Fi/BLE + riassemblaggio frammenti BLE5
|   |   |-- fsutil.rs           # replace "atomico" su FAT, recovery .tmp
|   |   `-- fixtures.rs         # frame reali (da captures.rs §12b) per test + autotest
|   `-- tests/                  # fixtures.rs (M3), end_to_end.rs, data/*.pcap (OpenDroneID + spoofer)
`-- firmware/                   # binario ESP-IDF (xtensa-esp32s3-espidf)
    |-- Cargo.toml, build.rs, rust-toolchain.toml (channel "esp"), .cargo/config.toml
    |-- sdkconfig.defaults      # PSRAM octal, NimBLE ext adv, coex, FAT LFN, cert bundle
    `-- src/
        |-- main.rs             # bring-up + (poi) thread Pipeline / NetService
        |-- selftest.rs         # decode+trust su fixture al boot
        |-- sd.rs               # mount SPI SD su /sd (pin fissi: config.txt sta sulla SD)
        |-- flash.rs            # FAT di riserva su flash interna (/flash)
        |-- rid_capture.rs      # NimBLE ext scan + Wi-Fi promiscuous -> RawFrame (canale)
        `-- platform.rs         # impl Platform: Wi-Fi on-demand, SNTP, EspHttpConnection
```

Regola: tutto cio' che non tocca hardware va in `damn-core`, con test.
Il firmware implementa solo `RawFrame` in ingresso e `app::Platform`.
Su ESP-IDF la SD montata e' un path VFS: `damn-core` usa `std::fs`.

### Comportamenti decisi in implementazione (oltre al testo sopra)
- **APPEAR ritardato fino a record completo**: BT4 manda un tipo di messaggio
  per volta; l'APPEAR parte quando ci sono posizione drone + pilota, o al
  massimo dopo 3 s (`APPEAR_GRACE_MS`). `first_seen`/`event_id` restano quelli
  del primo frame.
- **Cambio di verdetto trust -> riga TRACK immediata** (fuori throttle) con
  `note = "trust X -> Y"`. Il DEPART riporta anche il verdetto peggiore.
- **Trasmettitore senza Basic ID**: dopo 3 s compare come `NOID-<mac>` (e'
  esso stesso un fatto da documentare); `uas_serial` vuoto nel CSV.
- **Righe di sistema** nel log: `BOOT` e `CLOCK` (sync NTP con drift, mono e
  unix) -> le righe UNSYNCED si riportano al tempo reale. Colonne extra dopo
  le minime della §8: `event_id, transport, tx_addr, height, pilot_kind,
  operator_id, model, trust_score, trust_reasons, spoofer, boot, uptime_ms, note`.
- Righe UNSYNCED in `/logs/rid-unsynced-b<boot>.csv`. Cap dimensione ->
  `rid-YYYYMMDD-1.csv`, mai cancellare.
- Outbox: `progress` per sotto-messaggio (crash a meta' -> rimanda solo il
  resto). 4xx (non 429) ripetuti 10 volte -> `FAILED` (resta nel file).
  Errori di rete: nessun limite, backoff 30 s -> 15 min tra le finestre.
- Snooze ricevuto senza NTP: vale solo per quel boot. Con orologio non
  valutabile si notifica (meglio un messaggio in piu').
- Callback snooze accettati solo dalla `telegram_chat` configurata.
- **Lingua**: messaggi su seriale e testi Telegram in inglese.
- **Webhook** (`webhook.rs`, `webhook_url`): secondo canale di notifica,
  POST JSON per APPEAR/DEPART e avvisi SD (formato in docs/WEBHOOK.md).
  Telegram e webhook sono **indipendenti**: record di outbox per canale,
  uno giu' non blocca l'altro. Lo **snooze vale solo per Telegram**: il
  webhook riceve sempre tutto (i filtri li fa chi riceve, es. n8n).
  Almeno un canale obbligatorio: senza nessuno -> `Mode::NoNotifier`,
  errore su seriale a ogni heartbeat e healthcheck `/fail`; il log su SD
  continua.
- **SD guasta** (`storage.rs`): 3 scritture fallite di fila -> avviso Telegram diretto, healthcheck
  `<url>/fail`, notifiche da coda in RAM (max 32) con nota "NON salvato su
  SD"; al ripristino riga `STORAGE` con la finestra del guasto. Guasto per
  10 min -> riavvio (non con un drone presente, salvo +30 min).
  Nessuna scrittura di prova (usura SD): la verifica sono le scritture
  vere (passaggi di droni, riga `CLOCK` a ogni NTP, ogni 3 h).
- **Avviso "online" una volta per configurazione**: all'avvio si calcola
  un'impronta (FNV-1a) della config effettiva; se diversa da
  `state/config-id.txt` -> messaggio "online" su tutti i canali (Wi-Fi,
  canali, storage, id breve). L'impronta si salva solo quando tutti i
  canali l'hanno ricevuto: un bootloop non manda raffiche.
- **Stack**: il decoder usa ~28 KB, la pipeline ha picchi ~43.5 KB. Il
  thread pipeline (64 KB) si crea per primo all'avvio (RAM interna non
  ancora frammentata), esegue l'autotest e poi riceve il lavoro. TLS e
  buffer Wi-Fi/lwIP in PSRAM. Lo stack in PSRAM per la pipeline e'
  escluso: deve poter scrivere sulla flash interna.
- **Riserva in flash interna** (partizione `storage`, ~9.9 MB, `/flash`):
  copia di config.txt e contatore boot; senza SD all'avvio si lavora li'
  (avviso + healthcheck `/fail` per tutto il boot); quando la SD torna le
  prove vanno in `logs/internal/` e le notifiche pendenti si riaccodano.

## 14. Fasi di sviluppo (milestone)

0. **M0 — Catena provata:** clona/flasha `remoteid-esp32` (vedi §12b) per vedere
   decode+trust su frame reali. Conferma toolchain. Identifica `detector.rs` e
   `captures.rs` come materiale da riusare.
1. **M1 — Scaffolding S3/std:** `Cargo.toml`, `.cargo/config.toml`,
   `rust-toolchain.toml`, `sdkconfig.defaults`; build vuota che flasha e stampa
   "alive" su seriale (target S3, esp-idf).
2. **M2 — Config loader:** mount SD, lettura `config.txt`, parsing key=value,
   default/fallback, gestione file mancante/malformato.
3. **M3 — Decode:** `decode.rs` modellato su `detector.rs` (§12b); alimentato
   prima con i frame reali di `captures.rs`, stampa UasData + trust su seriale.
   Questi frame diventano le nostre fixture di `cargo test`.
4. **M4 — Cattura live (RISCHIO):** BLE scan reale (poi Wi-Fi) -> byte al decoder,
   in `rid_capture.rs`. Usare `ble_scan.rs` (§12b) come mappa, ma riscrivere per
   esp-idf/std. Qui si risolvono i punti §12.2/§12.3.
5. **M5 — Tabella droni:** APPEAR/DEPART con isteresi e timeout.
6. **M6 — Storage:** evidence log + rotazione giornaliera + TRACK, con campo trust.
7. **M7 — Clock:** cold-start sync, NTP all'intervallo, flag SYNCED/UNSYNCED.
8. **M8 — Netservice + Outbox:** Wi-Fi on-demand, outbox at-least-once, sent-marker.
9. **M9 — Telegram:** ingresso (testo+trust + 2 sendLocation + inline kbd) e uscita.
10. **M10 — Snooze:** getUpdates/callback, tabella snooze persistente, gating notifiche.
11. **M11 — Healthcheck:** ping healthchecks.io (agganciato a NTP o disaccoppiato).
12. **M12 — Hardening:** errori SD/rete, watchdog, robustezza riavvii, test blackout.

Una milestone alla volta, build verificabile a ogni passo. Sempre la versione piu'
semplice che funziona, poi iterare.

---

## 15. Convenzioni di codice (Rust)

- Preferire codice senza `panic` nei path caldi; gestione errori con `Result` e
  `anyhow`/`thiserror` dove sensato. Evitare `unwrap()` fuori dal bring-up.
- Attenzione a heap/stack: il decoder `remoteid` e' no-alloc; non introdurre
  allocazioni inutili nei percorsi di cattura.
- Niente blocchi lunghi nel loop di ascolto: la rete sta solo in WIFI_SERVICE.
- Log seriale con livelli (`log` + `esp-println`/esp-idf log); **mai** loggare segreti.
- Moduli isolati e testabili; `decode.rs` deve poter girare anche in `cargo test`
  su laptop (come fa `detector.rs` del repo di riferimento).
- `#![forbid(unsafe_code)]` dove possibile; l'unsafe ammesso solo nel confine FFI
  esp-idf-sys, isolato e commentato.

---

## 16. Note legali/etiche

Progetto **difensivo e passivo**: legge una trasmissione pubblica, come una targa.
In Italia un drone che riprende dentro il domicilio puo' configurare interferenze
illecite nella vita privata (art. 615-bis c.p.) oltre a violazioni ENAC/EASA; i
log (col verdetto di trust) supportano una denuncia. Il firmware non deve MAI
superare la ricezione passiva. L'utente non e' un legale: per l'uso probatorio
vale sempre una consulenza.

---

## 17. Stato avanzamento

- **damn-core**: config (M2 logica), decode+trust (M3), tabella (M5),
  evidence log (M6), clock (M7 logica), outbox + NetService (M8 logica),
  Telegram (M9), snooze (M10), healthcheck (M11 logica) -> fatti e testati
  su laptop (`cd damn-core && cargo test`): 53 test, inclusi pcap reali
  OpenDroneID (Wi-Fi beacon, NAN, BT5 Long Range) e spoofer noti (tutti
  `SPOOFED` con firma dello strumento).
- **firmware**: scritti e compilati sd.rs (M2), rid_capture.rs (M4: NimBLE
  ext scan 1M + coded PHY, Wi-Fi promiscuous), platform.rs (M7/M8: Wi-Fi
  on-demand, SNTP, HTTPS), main.rs (thread pipeline + loop servizio).
  Provati su hardware dal 2026-12-01 (Freenove FNK0099): cattura BLE,
  decode, log SD, Telegram, webhook, healthcheck OK con un test al banco
  (vedi docs/DEVLOG.md). Manca un drone vero e la cattura Wi-Fi. Prima `. ~/export-esp.sh`. Partizioni in
  `firmware/partitions.csv` (app 6 MB, immagine ~2 MB; `storage` FAT
  ~9.9 MB di riserva). Rilevamento SD guasta + riserva in flash: fatti
  (parte di M12). ATTENZIONE: niente
  deserializzazione serde di `f32` sul target (crash LLVM Xtensa). Checklist
  del primo flash in docs/DEVLOG.md.
- Primo avvio su hardware fatto (2026-12-01); log in docs/DEVLOG.md.

