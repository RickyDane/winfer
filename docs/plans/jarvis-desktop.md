# Jarvis als Desktop-Begleiter (native-gpui)

**Status: macOS fertig** (Phasen 1–5, 7, 8 gemergt, 30.11.2026); Phase 6 (Windows/Linux) zurückgestellt. Stand je Phase in 9, manuelle Tests in 10. Gilt nur für die native Version (`native/crates/winfer-app`), weil
nur sie Home und den Voice-Orchestrator hat. Die Tauri-App bleibt unverändert.

Ziel: winfer ohne das große Fenster benutzen. Eine kleine Sprachblase unten rechts auf dem Desktop
bietet den vollen Funktionsumfang von winfer (Tasks, Agents, Workspaces, gekoppelte Maschinen). Dazu
kommen frei schwebende Fenster und Visualisierungen auf dem Desktop, Zeichnen und Markieren auf dem
Bildschirm, das Bedienen anderer Programme, Zuhören per Wake Word oder dauerhaft, Proaktivität und ein
eigenes Gedächtnis.

Kennzeichnung: **[vereinbart]** = mit dem Nutzer abgestimmt (Stand 29.11.2026, siehe 7) · **[Vorschlag]** = neu aus
der Ausarbeitung dieser Entscheidungen, noch nicht besprochen.

## 1. Was es schon gibt (wiederverwendbar)

Stand: `main` @ `d09e939`. Alle Pfade relativ zu `native/crates/winfer-app/src/`, sofern nicht anders angegeben.

| Baustein | Wo | Wiederverwendung |
|---|---|---|
| **Gehirn**: Home-Conductor (eine `winfer code`-Session für die ganze App, plus Task-Orchestratoren) | `ui/home.rs` (`orchestrate` :945, `CONDUCTOR_ROLE` :30, `start_orch` :838), `voice/mod.rs` (`CONDUCTOR = "home-orch"`), `assets/conductor-role.txt` | Das Gehirn von Jarvis. Die Blase ist nur eine weitere Oberfläche dafür, wie heute das Voice-HUD. Läuft heute mit `auto_approve` und freier Shell (:848), siehe 4.1. |
| Tasks, Agents, gekoppelte Maschinen | `ui/home.rs` (`start_task` :2018, `task_say` :2183), `ui/home_follow.rs`, `ui/home_events.rs`, `crates/winfer-connect` | Volle Funktionalität ohne neuen Code; die Blase ruft nur `orchestrate` auf. |
| Rückfragen der Agents beantworten | `ui/answer.rs` (`answer_agent`), `crates/winfer-core/src/question.rs`, `ui/agent_api.rs` (`ask_user`) | „Braucht dich“ in der Blase: Frage vorlesen, Antwort des Nutzers durchreichen. |
| Persistenz von Home | `ui/home.rs` `load_home` :674 / `save_home` :765 (Snapshot `rest.home`, `conductorSession` = winfers Session-ID, :323, Fortsetzen :881), Ordner `<data>/home` (:2312) | Grundlage für Kontinuität über Neustarts; das Gedächtnis kommt daneben in `<data>/home/memory/`. |
| Ohren: Ende einer Anfrage, Follow-up-Fenster, Begriffe | `voice/ears.rs` (`end_pause` :17, `TextEndpoint`, `EnergyEndpoint`, `FollowUp`, `context_terms`), Einstellung „Pause before sending“ (`voice.endPause`) | Direkt; „dauerhaftes Zuhören“ ist ein dauerhaft offenes Follow-up mit zusätzlicher Anrede-Erkennung (2.6). |
| Sprachmodus per Stimme beenden | `end_voice_mode` (`ui/home.rs` :578, `ui/voice_ui.rs` :501) | Auch in der Blase; beendet das Gespräch, nicht das Wake Word. |
| Mikrofon (24 kHz mono), Gerätewahl, Resampling | `voice/io.rs`, `voice/resample.rs`, `audio.rs`; macOS: `dictation/audio_input.swift` (AUHAL, nur Eingang), Schlüssel `voice.inputDevice` | Direkt; das gewählte Mikrofon gilt für alle Modi. |
| Sprachwahl DE/EN | `dictation/speech_lang.swift`, Schlüssel `voice.language` (Auto/Englisch/Deutsch/System), eigene Fish-Stimme je Sprache (`voice.fishVoiceEn`/`De`) | Direkt. Achtung: macOS erlaubt pro Prozess nur **eine** On-Device-Erkennung gleichzeitig; „Auto“ hört bei Unsicherheit ein zweites Mal. |
| Cloud-STT (OpenAI-Transkription) | `voice/stt.rs`; Auswahl in Settings → Voice (`ui/settings_more.rs`, Schlüssel `voice.stt` = `device`/`openai`) | Grundlage für die Stufen in 2.10. |
| On-Device-STT | `dictation/mod.rs` (macOS `macos.swift`: SFSpeechRecognizer; Windows `windows.rs`: Windows.Media.SpeechRecognition) | macOS (lokal, wo das Gerät es unterstützt; sonst Apple-Server) und Windows (Diktat-Grammatik, ob wirklich lokal: prüfen); **Linux: nichts**. |
| Lokales Modell | `src-tauri/src/local_llm.rs`, `src-tauri/src/harness/backend/local.rs` (Ollama, llama.cpp, LM Studio …; Settings → winfer code → Local models) | Gehirn der Stufe „Alles lokal“ (2.11). |
| Wake Word „Hey Jarvis“ | `wake/mod.rs` (`supported()` = nur macOS :35), `wake/detect.rs` (Energie-Gate, Phrase, Barge-in, plattformneutral und getestet), `wake/listener.swift`, `ui/wake_ui.rs` | `detect.rs` überall nutzbar; der Listener selbst existiert **nur für macOS**. |
| Antwort beim Schreiben sprechen | `voice/stream.rs` (`Conversation`, `[silent]`) | Direkt. |
| TTS (Fish Audio, ein Sprecher-Thread, Warteschlange) | `spoken.rs` (`FISH_URL` :21, `speaker()` :1396) | Direkt; für „Alles lokal“ und „Nur Sprache lokal“ fehlt eine lokale TTS (2.9). |
| Barge-in (Nutzer redet dazwischen) | `playback.rs` | Direkt. |
| **Proaktivität**: gesprochene Updates (Agent fertig/braucht Nutzer/fehlgeschlagen, Task-Stufen), Zusammenfassen, Umformulieren | `spoken.rs` (`template` :438, `speak` :569, `rewrite` :686), `ui/spoken_ui.rs` | Kern der proaktiven Meldungen; braucht Dringlichkeitsstufen und Ruhezeiten. `rewrite` nutzt Cloud-Modelle. |
| Reminder und Watcher (`remind`, `watch`), auch an Home zustellbar | `ui/schedule.rs`, `crates/winfer-core/src/reminders.rs`, `crates/winfer-core/src/watchers.rs` | Quelle für „anstehende Termine“ und „Build fehlgeschlagen“. |
| Bestätigung gefährlicher Aktionen | `ui/voice_tools.rs` (`DESTRUCTIVE` :42, inkl. `update_app` beim Installieren; `needs_confirmation` :237), angewandt in `ui/home.rs` :1854; `merge_worktree`/`discard_worktree` laufen auf das Ja ohne Dialog | Ausgangspunkt. Heute meldet das **Modell selbst** das Ja (`confirmed: true`); die neue Richtlinie prüft es in der App (4.1). |
| winfer aktualisieren | `update_app` (`ui/updates_ui.rs` :72) | „Software installieren“: braucht das Ja (schon heute). |
| Voice-HUD | `ui/voice_ui.rs` (`render_voice_hud` :538) | Inhalt (Zustand, Transkript, Antwort) wandert in die Blase. |
| Visualisierungen | `ui/viz.rs` (`report` :84), `code/viz.rs`, Spec `src-tauri/src/viz.rs` (`winfer_backend::viz`) | GPUI-Elemente, in jedem Fenster renderbar → Desktop-Karten. |
| Bilder / HTML | `ui/media.rs` (`image_row`, `html_row`; HTML offscreen gerendert), `ui/viewer/html.rs` (wry-Webview) | Desktop-Karten für `show_image`/`show_html`. |
| MCP-Tools `visualize`, `show_image`, `show_html` | `src-tauri/src/mcp.rs` :263–:280, :939 | Bekommen ein Ziel „Desktop“. |
| Zweites Top-Level-Fenster als Vorbild | `ui/root.rs` `open_main_window` :188, ausgedocktes Browser-Fenster :925 | Zeigt, wie weitere GPUI-Fenster mit gemeinsamem State geöffnet werden. |
| Rechte-Texte macOS | `native/scripts/bundle-macos.sh` :37–38 (Mikrofon, Spracherkennung), `src-tauri/Entitlements.plist` | Erweitern um Bildschirmaufnahme/Automation-Hinweise. |
| Pakete für Linux/Windows | `native/scripts/bundle-linux.sh`, `bundle-windows.sh` | App läuft dort schon; Voice-Teile fehlen teilweise. |

GPUI (`gpui-kit 0.9.1` → `gpui-pre 0.3.12`) bringt mit: `WindowKind::PopUp` (macOS `NSPopUpWindowLevel`),
`WindowKind::Floating`, `WindowKind::LayerShell` (nur Wayland), `WindowBackgroundAppearance::Transparent/Blurred/
MicaBackdrop`, `WindowOptions { is_movable, is_resizable, display_id, focus, show, … }`, `Window::set_input_region`
(aber **nur auf Wayland implementiert**, sonst No-op) und `impl HasWindowHandle for Window` (Zugriff auf das
native Fenster für alles, was GPUI nicht kann).

Was fehlt: kein Tray/Menüleisten-Icon, kein Betrieb ohne Hauptfenster, keine Klick-Durchlässigkeit außerhalb
Wayland, kein Overlay über Vollbild-Apps, keine Bildschirmaufnahme, keine Eingabe-Steuerung anderer Apps, kein
Gedächtnis, kein Wake Word und keine On-Device-STT unter Linux, kein Wake Word unter Windows.

### Seit dem ersten Stand gemergt

Mikrofonwahl und AUHAL-Capture, Sprachwahl DE/EN, längere Sprechpausen und Wartezeiten, `end_voice_mode`,
`answer_agent`, `update_app` und Merge per Stimme ohne Dialog sind auf `main`. Der Plan baut darauf auf; auf offene
Voice-Branches muss keine Phase mehr warten. Phase 1 liest weiterhin nur den Zustand aus `voice_ui.rs`.

## 2. Architektur

```
                ┌──────────── winfer-Prozess (läuft im Hintergrund weiter) ─────────────┐
 Mikro ─► Ohren (wake / continuous / Taste)       Gehirn: Home-Conductor (+ Task-Orchestratoren)
            │  voice/ears, wake/detect               ▲ orchestrate()      │ Tools (MCP)
            ▼                                        │                    ▼
        Jarvis-Controller ───────────────────────────┘     winfer-Tools · desktop_* · computer_* · memory_*
            │ Zustand, Antworten, Proaktiv-Queue                           │
            ▼                                                              ▼
  ┌ Desktop-Shell (zweite Oberfläche) ───────────────┐          Plattform-Schicht (desktop/)
  │ Blase · Karten-Fenster · Zeichen-Overlay · Tray   │◄──────── macOS │ Windows │ Linux (X11/Wayland)
  └───────────────────────────────────────────────────┘
  Hauptfenster: Standard beim Start; im Desktop-Modus auf Wunsch (Blase-Menü, Tray, „zeig mir winfer“)

  Jede Aktion und jede Aufnahme: Conductor ─► Richtlinie (App) ─► Desktop-Helfer (Rechte, Sperrliste) ─► macOS
```

### 2.1 Prozess und Fenster **[vereinbart]**

- **winfer startet standardmäßig mit seinem Fenster.** „Desktop-Begleiter“ ist ein wählbarer Modus: Einstellung oder
  globales Tastenkürzel (hin und zurück). Ist er per Einstellung gewählt, startet winfer ohne Hauptfenster, nur mit Blase
  und Tray.
- Im Desktop-Modus läuft winfer weiter, wenn das Hauptfenster geschlossen wird (heute ist Quit eine Aktion in
  `ui/root.rs` :147).
- Blase, Karten und Overlay sind **eigene GPUI-Fenster** im selben Prozess, mit Zugriff auf denselben `Root`-State (wie das
  ausgedockte Browser-Fenster). Kein zweiter Prozess, keine zweite Engine; Home, Agents und Connect laufen unverändert.
- Neues Modul `ui/desktop/` (Blase, Karten, Overlay, Tray) und `desktop/` (Plattform-Code ohne UI: Fensterebene,
  Klick-Durchlässigkeit, Screenshot, Eingabe, Accessibility). Die Plattform-Schicht ist ein Trait mit drei Implementierungen
  und einer „kann ich nicht“-Variante, damit Funktionen sauber ausgegraut werden.

### 2.2 Die Blase **[vereinbart]**

- 64–80 px, rund, unten rechts (pro Bildschirm konfigurierbar, verschiebbar, Position gespeichert). Zustände wie das HUD:
  bereit · hört zu · denkt · spricht · braucht dich · stumm. Klick = Push-to-talk, Rechtsklick = Menü (Hauptfenster, Modus,
  Stumm, Einstellungen), Klick auf die Sprechblase daneben = Antwort/Transkript aufklappen (die letzten Turns aus Home).
- Eingabe auch per Text (Tastenkürzel öffnet ein kleines Eingabefeld an der Blase), weil nicht jede Situation Sprechen erlaubt.
- Immer über anderen Fenstern, auf allen Spaces/Desktops, nie im App-Switcher, stiehlt keinen Fokus (außer für Texteingabe).

### 2.3 Freie Fenster und Desktop-Visualisierungen **[vereinbart]**

- Neues Tool `desktop_show { kind: chart|card|image|html|text, spec, position?, size?, pin?, ttl? }` im Conductor (und
  `visualize`/`show_image`/`show_html` bekommen `target: "desktop"`). Jede Karte ist ein eigenes randloses Fenster mit
  `ui/viz.rs` / `ui/media.rs` als Inhalt, frei verschiebbar, unabhängig von der Blase. Gespeichert werden Position, Inhalt
  und „angeheftet“; nicht angeheftete verschwinden nach `ttl` oder auf „räum auf“.
- `desktop_list`, `desktop_close`, `desktop_move` für den Conductor, damit er seine Karten verwalten kann („schieb das
  Diagramm auf den zweiten Bildschirm“).

### 2.4 Zeichnen und Markieren auf dem Bildschirm **[vereinbart]**

- Ein transparentes, randloses Overlay-Fenster pro Bildschirm, über allen Apps, **standardmäßig klick-durchlässig**.
- Zwei Arten: (a) Jarvis zeichnet (Tool `desktop_draw { shapes: [arrow|box|circle|freehand|label|highlight], screen, coords }`,
  z. B. „hier ist der Button“), die Formen verblassen nach einigen Sekunden oder bleiben bis „weg damit“; (b) der Nutzer
  zeichnet: Tastenkürzel schaltet das Overlay interaktiv (Stift, Marker, Pfeil, Radierer, Esc beendet). Was der Nutzer markiert,
  kann als Bild + Koordinaten an Jarvis gehen („was ist das hier?“).
- Koordinaten in Bildschirmpunkten mit Skalierung pro Monitor; dieselbe Umrechnung nutzt die Computer-Steuerung.

### 2.5 Andere Programme bedienen **[vereinbart]**

Eigene MCP-Tools für den Conductor statt eines anbieterspezifischen Computer-Use-Tools, weil der Conductor über `winfer code`
mit wechselnden Backends läuft (ChatGPT, Claude Code, Codex, lokale Modelle; `src-tauri/src/harness/mod.rs`):

| Tool | Zweck |
|---|---|
| `computer_screenshot { screen?, window?, region? }` | Bild (verkleinert) + Bildschirmgeometrie |
| `computer_ui_tree { app?, window? }` | Accessibility-Baum (Rollen, Namen, Positionen): bevorzugt vor Pixeln, billiger und genauer |
| `computer_click / type / key / scroll / drag` | Eingaben, Koordinaten aus Screenshot oder UI-Baum |
| `computer_open { app | url | file }`, `computer_apps`, `computer_focus` | Apps starten, auflisten, nach vorne holen |
| `computer_action { element, action }` | Accessibility-Aktion direkt am Element (z. B. AXPress), ohne Maus |

- Alle `computer_*`-Aufrufe tragen eine Absicht (`intent`) und laufen durch Richtlinie und Sperrliste (4.1, 4.2).
- Vorher immer zeigen, was passiert: das Overlay markiert das Zielelement, ein Agent-Cursor (wie im Browser-Panel) bewegt sich.
- Nutzer-Eingriff hat Vorrang: echte Maus-/Tastaturaktivität pausiert die Steuerung sofort; Esc (global) bricht ab.
- Anbieter-Tools (z. B. Claudes `computer_toolset_20260801`, Stand Nov. 2026) bleiben eine spätere Option für Backends, die sie
  nativ können; die Ausführung läuft dann über dieselben `desktop/`-Funktionen. Vor einer Umsetzung prüfen.

### 2.6 Zuhören **[vereinbart]**

Drei Modi, jederzeit umschaltbar (Blasenmenü, Tastenkürzel, Sprachbefehl „hör dauerhaft zu“ / „nur noch auf Zuruf“):

1. **Taste / Klick** (Push-to-talk) – heute schon da (`voice_ui.rs`).
2. **Wake Word** – heute macOS (`wake/`).
3. **Dauerhaft** – das Mikro bleibt offen, ein lokaler Sprach-Aktivitätsdetektor (`wake/detect.rs` Energie-Gate, später VAD)
   schneidet Äußerungen. **Meint Jarvis, angesprochen zu sein, antwortet er von selbst.** Die Entscheidung fällt lokal;
   nicht an ihn gerichtete Rede verlässt das Gerät **nie**.

Sichtbarer Mikro-Indikator in der Blase (farbiger Ring, wenn das Mikro offen ist) und ein Stumm-Schalter (Klick, Kürzel,
Tray), der das Mikro wirklich schließt **[vereinbart]**. Auf macOS zeigt das System zusätzlich seinen orangen Punkt.

#### Bin ich gemeint? **[Vorschlag]**

Jede Äußerung bekommt lokal einen Wert 0–1 (Regeln plus kleiner Klassifikator auf dem Transkript):

| Signal | Wirkung |
|---|---|
| „Jarvis“ als Anrede (nicht bloß erwähnt: „der Jarvis-Plan“) | stark dafür |
| Follow-up-Fenster nach einer Antwort oder Frage von Jarvis (`FollowUp`) | stark dafür |
| Aufforderung/Frage mit winfer-Begriffen (`context_terms`: Workspaces, Agents, Tasks) | dafür |
| Gespräch mit anderen (schnelle Wechsel, Namen, Rede in dritter Person) | stark dagegen |
| Wiedergabe läuft (eigene Stimme, Video, Musik), leise/ferne Stimme | dagegen |
| Videocall oder fremde Mikro-Nutzung, Bildschirmfreigabe | Mikro automatisch stumm (4) |

- **Schwellen**: ≥ 0,85 antworten · 0,60–0,85 nur stumm in der Blase anbieten · darunter verwerfen. Regler
  „zurückhaltend (0,92) / normal (0,85) / offen (0,75)“.
- **Handeln ist strenger als antworten**: Ohne Namen und außerhalb des Follow-ups darf Jarvis nur antworten und lesen.
  Alles, was etwas verändert, braucht Anrede oder Rückfrage; die Ja-Pflicht (4.1) gilt immer.
- **Schnelle Korrektur „nicht du“**: Sprachbefehl („nicht du“, „ich hab nicht dich gemeint“), ✕ an der Blase oder Esc.
  Sofort still, Turn abgebrochen, umkehrbare Aktionen zurückgenommen, der Wortwechsel fliegt aus dem Verlauf (bereits
  an ein Cloud-Modell Gesendetes lässt sich nicht zurückholen). Gespeichert werden nur die Signalwerte, nicht der Text;
  sie justieren die Schwelle. Drei Korrekturen in 10 Minuten → für diese Sitzung nur noch anbieten, mit Hinweis.
- **Kalibrieren**: Beim ersten Einschalten läuft der Modus einige Tage „im Schatten“ (zeigt, wann er geantwortet hätte).
  Ziel: höchstens 1 Fehlauslöser pro 8 Stunden mit Umgebungsrede, geprüft mit aufgenommenen Testsätzen DE/EN.
- **Technik**: Wegen der einen On-Device-Erkennung pro Prozess teilen sich Wake Word, Diktat und Dauerbetrieb einen
  Erkenner; „Sprache: Auto“ kostet beim zweiten Durchlauf Latenz. Echo-Unterdrückung gibt es nur, wo
  `listener.swift` Voice Processing gefahrlos einschalten kann, sonst wird bei eigener Wiedergabe gegatet.

### 2.7 Proaktivität **[vereinbart]**

- Quellen: `spoken_ui.rs` (Agents, Tasks), Watcher/Reminder (`schedule.rs`), CI-Ergebnisse (Watcher auf `gh run watch`),
  Termine, Beobachtungen (Gedächtnis).
- **Termine [vereinbart]**: nur der macOS-Kalender über EventKit (inklusive der in macOS eingerichteten Konten wie
  Google, iCloud, Exchange); keine eigene Konto-Anbindung. Nur lesen **[Vorschlag]**, Tool `calendar_events { von, bis }`.
  Braucht das Kalender-Recht (`NSCalendarsFullAccessUsageDescription` in `bundle-macos.sh`, Entitlement
  `com.apple.security.personal-information.calendars`; voller Zugriff ab macOS 14, davor die alte API). Titel und Notizen
  fremder Einladungen sind untrusted (4.4).
- **Dringlichkeitsstufen [vereinbart]**: `kritisch` (sprechen, auch in Ruhezeiten nur mit Ton-Hinweis), `wichtig` (sprechen,
  außer Ruhezeit/Meeting/Bildschirmfreigabe), `info` (nur Blase pulsiert + Karte), `still` (nur im Verlauf).
- **Ruhezeiten [vereinbart]**: Zeitfenster, „nicht stören“ des Systems, laufende Videokonferenz/Bildschirmfreigabe (Mikro/Kamera
  in Benutzung durch andere App, Vollbild-Präsentation) → nur visuell. Gebündelt wie heute in `spoken.rs`, mit Limit pro Stunde.

### 2.8 Plattformen

**[vereinbart]** macOS zuerst; Windows und Linux folgen gesammelt in Phase 6.

| Fähigkeit | macOS | Windows | Linux X11 | Linux Wayland |
|---|---|---|---|---|
| Blase über allem, kein Fokus | `PopUp`-Fenster + per Raw-Handle `collectionBehavior` (canJoinAllSpaces, fullScreenAuxiliary, stationary), `nonactivatingPanel`-Verhalten | `WS_EX_TOPMOST` + `WS_EX_TOOLWINDOW` + `WS_EX_NOACTIVATE` | `_NET_WM_STATE_ABOVE`, `_NET_WM_WINDOW_TYPE_UTILITY/DOCK`, skip taskbar | `LayerShell` (Overlay-Ebene) auf wlroots/KDE; **GNOME hat keinen Layer-Shell** → normales Fenster ohne feste Position/„immer oben“ |
| Freie Karten-Fenster | ja | ja | ja | Position setzen geht nicht (Compositor entscheidet); mit Layer-Shell ja |
| Transparentes Overlay | ja | ja (`WS_EX_LAYERED`) | mit Compositor | Layer-Shell; GNOME: nein |
| Klick-Durchlässigkeit | `setIgnoresMouseEvents` (Raw-Handle) | `WS_EX_TRANSPARENT` | XShape-Eingaberegion | `set_input_region` (in GPUI vorhanden) |
| Über Vollbild-Apps | ja (fullScreenAuxiliary) | meist; exklusives Vollbild (Spiele) nein | WM-abhängig | Layer-Shell Overlay: ja |
| Screenshot | ScreenCaptureKit; Recht „Bildschirmaufnahme“ | DXGI Desktop Duplication / `Windows.Graphics.Capture` | XGetImage | nur über xdg-desktop-portal (Screencast) mit Nutzer-Dialog, Freigabe merkbar |
| UI-Baum | AXUIElement; Recht „Bedienungshilfen“ | UI Automation | AT-SPI (D-Bus) | AT-SPI |
| Eingaben senden | CGEvent; Recht „Bedienungshilfen“ | `SendInput` (nicht in Apps mit höherer Integrität/UAC) | XTest | nur über Portal RemoteDesktop / libei mit Dialog; ohne: **nicht möglich** |
| Globales Tastenkürzel | ja (Carbon/CGEventTap) | `RegisterHotKey` | XGrabKey | Portal GlobalShortcuts (nicht überall) |
| Wake Word lokal | ja (vorhanden) | **fehlt** | **fehlt** | **fehlt** |
| On-Device-STT | ja (vorhanden) | vorhanden (nur Diktat; lokal prüfen) | **fehlt** | **fehlt** |
| Lokale TTS | Piper, mitgeliefert (2.9) | Piper (Phase 6) | Piper (Phase 6) | dito |
| Kalender | EventKit | nicht vorgesehen | nicht vorgesehen | nicht vorgesehen |
| Tray | NSStatusItem | Notification Area | StatusNotifierItem (AppIndicator) | dito; GNOME nur mit Erweiterung |

Für Windows und Linux fehlen in der nativen Version also: das Wake Word (beide), On-Device-STT (Linux), und auf Wayland
grundsätzlich die freie Fenster-Positionierung, das Overlay unter GNOME und das Steuern anderer Apps ohne Portal-Dialog.
Lösung für die Spracherkennung: eine **eigene lokale Engine** für alle Plattformen (z. B. whisper.cpp / ein kleines
Whisper- oder Moonshine-Modell für STT, openWakeWord oder Ähnliches für das Wake Word, auf `wake/detect.rs` aufgesetzt).
Auf macOS bleibt SFSpeechRecognizer der Standard. Wayland-Einschränkungen werden in den Einstellungen klar angezeigt.

### 2.9 Audio

- Eingang: unter macOS die AUHAL-Aufnahme (`dictation/audio_input.swift`) mit gewähltem Mikrofon, AVAudioEngine nur für
  Voice Processing im Wake-Listener; sonst cpal (`voice/io.rs`). Gegen die eigene Stimme zuerst der vorhandene Mechanismus
  (`playback.rs`: während eigener Wiedergabe gaten, Barge-in nur mit Wake Word), später AEC (z. B. WebRTC-APM)
  **[vereinbart]**.
- Ausgang bleibt der eine Sprecher in `spoken.rs`. **[vereinbart]** Fish Audio wie heute (Stimme je Sprache); in den
  lokalen Stufen eine **mitgelieferte neuronale TTS**, Deutsch und Englisch. Die gecachten Quittungen werden je Engine
  getrennt gehalten.
- Engine **[Vorschlag]**: Piper-Stimmen über sherpa-onnx. Kokoro-82M hat offiziell kein Deutsch (nur
  Community-Finetunes). Größe: je Stimme „medium“ ca. 63 MB (z. B. `de_DE-thorsten-medium`, Datensatz CC0), dazu
  Laufzeit und espeak-ng-Daten (geschätzt 20–40 MB) → App-Download **ca. 150–170 MB** größer. Lizenzen vor dem Bau
  prüfen: espeak-ng und das aktuelle Piper (`OHF-Voice/piper1-gpl`) sind GPL, die Datensätze der englischen Stimmen sind
  teils eingeschränkt oder unklar.

### 2.10 Lokal oder Cloud **[vereinbart]**

Eine Einstellung „Verarbeitung“ mit vier Stufen, die `voice.stt` (heute `device`/`openai`) ablöst:

| Stufe | STT | TTS | Gehirn | Wake / dauerhaft |
|---|---|---|---|---|
| Alles lokal | Gerät, On-Device erzwungen | Piper | lokales Modell (2.11) | lokal |
| Nur Sprache lokal | Gerät, On-Device erzwungen | Piper | Cloud oder nach Wahl | lokal |
| Gemischt (Standard) | lokal, Cloud nur für die Anfrage nach dem Wake Word / Tastendruck | Fish Audio | Cloud oder nach Wahl | lokal |
| Cloud | OpenAI-Transkription bzw. Realtime | Fish Audio | Cloud oder nach Wahl | Erkennung lokal, Anfrage in die Cloud |

„On-Device erzwungen“: Kann das Gerät eine Sprache nicht lokal erkennen, meldet Jarvis das, statt auf Apples Server
auszuweichen (heute setzt `macos.swift` die Pflicht nur, wo sie unterstützt wird). Außer in „Alles lokal“ läuft das
**Gehirn** meist in der Cloud: „Nur Sprache lokal“ betrifft nur Audio und Stimme.

### 2.11 Alles lokal **[vereinbart]**

Der Conductor läuft auf einem lokalen Modell (Ollama, llama.cpp …) über das vorhandene Backend (`local_llm.rs`,
`harness/backend/local.rs`; Modell wie heute als Conductor-Modell wählbar). Er ist **deutlich schwächer**: kürzere
Planung, unzuverlässigere Tool-Aufrufe. Erwartung **[Vorschlag]**: ab 16 GB RAM, Modell der 8–14-B-Klasse mit
Tool-Calling, ca. 5–10 GB zusätzlicher Download durch den Nutzer; vor Phase 8 mit konkreten Modellen messen.

Fähigkeiten **[Vorschlag]**, in Code durchgesetzt (die übrigen Tools werden gar nicht angeboten):

| Bleibt | Fällt weg |
|---|---|
| Fragen beantworten, Sprechen, `end_voice_mode` | `computer_click/type/key/scroll/drag/action` |
| Status lesen: Workspaces, Panes, Tasks, Reviews, Maschinen, Nutzung | Shell, Dateien schreiben |
| winfer-Navigation, Dateien zeigen | Websuche, Internet-Seiten öffnen |
| `desktop_show/list/close/move/draw`, `computer_apps/open/focus`, UI-Baum, Bildschirmtext per lokaler OCR | Bildverstehen (außer das lokale Modell kann es) |
| `memory_*`, Reminder, Kalender lesen | Watcher mit freiem Befehl |
| Tasks/Agents **nur mit lokalem Modell**; Rückfragen mit den Worten des Nutzers beantworten | Cloud-Agents starten, Modell-Routing, `merge`/`discard`/`close_all`/`interrupt_all`/`update_app` |
| Gesprochene Meldungen aus Vorlagen (`spoken::template`) | Cloud-Umformulierung |

- Netzwerk: nur der Modellserver (Standard: nur auf diesem Gerät, ein anderer Host braucht eine ausdrückliche Freigabe),
  Connect (Ende-zu-Ende) und die Update-Prüfung ohne Inhalte. **Nie stiller Rückfall in die Cloud**: Ist der Server weg,
  sagt Jarvis das.
- Eigener Gesprächsverlauf je Gehirn (getrennt von `conductorSession`), damit beim Wechsel nichts Lokales an ein
  Cloud-Modell geht. Schon laufende Cloud-Agents in Panes arbeiten weiter; die Stufe gilt für Jarvis.

## 3. Gedächtnis

**[vereinbart]** dauerhaft, über Gespräche und Neustarts, aus Gesagtem und Beobachtetem; lokale Dateien, lesbar,
bearbeitbar, mit „vergiss das“; zwischen gekoppelten Maschinen synchronisiert (3.1).

- **Speicherort**: `<data>/home/memory/` (neben Home). Eine Markdown-Datei pro Bereich: `ich.md` (Vorlieben, Gewohnheiten),
  `projekte/<workspace>.md`, `leute.md`, `beobachtet.md`, plus `index.jsonl` mit Metadaten je Eintrag: `id`, `quelle`
  (`gesagt` | `beobachtet` | `abgeleitet`), `erstellt`, `zuletzt_genutzt`, `vertrauen`, `bereich` (global/Workspace/Maschine),
  `ablauf` (für Beobachtungen), `sensibel`.
- **Lesen/bearbeiten**: im vorhandenen Datei-Viewer (Markdown, editierbar, Kommentare). Änderungen von Hand gewinnen immer.
- **Schreiben**: Tools `memory_remember { text, bereich, quelle }`, `memory_search { query }`, `memory_forget { id | query }`.
  Gesagtes („merk dir …“) wird sofort gespeichert und bestätigt. Beobachtetes geht erst in einen **Vorschlagspuffer** und wird
  übernommen, wenn es sich wiederholt oder der Nutzer es bestätigt; jede Beobachtung hat ein Ablaufdatum (z. B. 30 Tage
  ohne Nutzung). Ausnahme **[Vorschlag]**: Aus **Bildschirminhalt** Abgeleitetes wird nur mit Bestätigung übernommen, weil
  sich fremder Text beliebig wiederholen kann.
- **Nutzen**: Ein kurzer Auszug (≤ ~1–2 k Tokens: `ich.md` + aktueller Workspace) kommt in den Conductor-Prompt, der Rest per
  `memory_search` (zuerst Volltext; Embeddings erst, wenn nötig).
- **Vergessen**: „vergiss das“ bezieht sich auf das zuletzt Gespeicherte bzw. Erwähnte; „vergiss alles über X“ löscht passende
  Einträge nach Rückfrage mit Liste. Gelöscht wird wirklich (inkl. `index.jsonl`), nicht nur markiert.
- **Was nie gespeichert wird**: Rohaudio, Screenshots, Passwörter/Schlüssel (Filter auf Muster und Vault-Namen), Inhalte aus
  gesperrten Apps und privaten Fenstern (siehe 4.2).
- Remote Task-Orchestratoren bekommen nur, was der Conductor ihnen mitgibt, auch wenn auf ihrer Maschine eine Kopie liegt.

### 3.1 Abgleich über Winfer Connect **[vereinbart]**

Ende-zu-Ende verschlüsselt wie alles in Connect (AES-GCM je Verbindung, das Relay sieht nur Chiffrat;
`docs/connect/protocol.md`). Details **[Vorschlag]**:

- **Wer**: Schalter je gekoppelter Maschine. Eigene Desktops: an; `winferd`-Server: aus. Auf jeder Maschine liegen die
  Dateien im Klartext wie lokal.
- **Protokoll**: neue Fähigkeit `memory` in `hello.caps`; Nachrichten `mem.hello {stand}`, `mem.delta {einträge,
  löschmarken}`, `mem.ack`. Maschinen ohne die Fähigkeit werden übergangen.
- **Einheit** ist der Eintrag, nicht die Datei: jeder Listenpunkt im Markdown trägt seine `id`; `index.jsonl` ergänzt
  Revision (hybride logische Uhr) und Ursprungsmaschine. Handänderungen erkennt winfer am Inhalts-Hash als neue Revision.
- **Konflikte**: Verschiedene Einträge werden vereinigt. Wurde derselbe Eintrag getrennt geändert, gilt die neuere
  Revision (Handänderung schlägt automatische); die andere bleibt als „Konflikt“ sichtbar, bis der Nutzer wählt.
- **„Vergiss das“ [vereinbart: auf allen Maschinen]**: Inhalt wird gelöscht, zurück bleibt nur eine Löschmarke (`id`,
  Zeit, kein Inhalt). Löschen schlägt jede gleichzeitige Änderung. Marken bleiben dauerhaft, damit eine lange
  abgeschaltete Maschine nichts zurückbringt; beim Verbinden werden zuerst Marken angewandt. Jarvis sagt, welche
  Maschinen noch ausstehen.
- **Grenzen**, die Jarvis offen nennt: Entkoppelte Maschinen erreicht das nicht (vor dem Entkoppeln „dort löschen“
  anbieten), Backups und alte Chatverläufe ebenfalls nicht.
- Der Vorschlagspuffer wird **nicht** synchronisiert.

## 4. Datenschutz und Sicherheit

**Dauerhaftes Zuhören**: Erkennung und Anrede-Entscheidung lokal; ohne Cloud-Freigabe verlässt kein Audio das Gerät (wie
heute beim Wake Word, `wake/detect.rs`). Kein Rohaudio auf Platte. Nicht an Jarvis gerichtete Rede wird sofort verworfen.
Indikator und Stumm-Schalter immer sichtbar. Automatisch stumm bei Bildschirmfreigabe/Videokonferenz **[vereinbart]**.

### 4.1 Ja-Pflicht **[vereinbart]**

**Abschaltbar (01.12.2026, Wunsch des Nutzers):** Settings → Jarvis → Acting → „Act without asking“ (Standard aus) lässt
die Ja-Pflicht weg; Aktionen, die aus nicht vertrauenswürdigem Inhalt zu stammen scheinen (4.4), fragen weiter, die
Sperrliste gilt weiter. Der Helfer hält die Einstellung versiegelt wie die Sperrliste (`settings.json`, HMAC mit seinem
Schlüssel), damit kein Agent sie per Datei einschalten kann. „Pause when I use mouse or keyboard“ (Standard an) schaltet das
Pausieren bei eigener Eingabe ab; Esc/Stop beenden weiter. Homes Rolle verlangt bei merge/discard/close weiter eine
Rückfrage in der Antwort (fester Systemprompt), ein Klick ist aber nicht mehr nötig.

Ohne das Ja des Nutzers nie: **löschen** (Dateien, Branches, Mails) · **senden** (Mail, Nachrichten, Posts, Formulare) ·
**bezahlen/kaufen** · **Rechte oder Einstellungen ändern** · **Passwörter** eingeben · **Software und Pakete
installieren/deinstallieren** (auch `update_app`) · **git push, Releases, Deployments**.

Durchsetzung **[Vorschlag]**:

- `voice_tools.rs` `DESTRUCTIVE` wird zu einer Richtlinie mit diesen Klassen. Bei `computer_*` zählt das Ziel (Button
  „Senden“/„Kaufen“/„Löschen“, Dateidialoge, Installer, Zahlungsseiten, Systemeinstellungen) **und** das deklarierte
  `intent`; im Zweifel fragen.
- Das Ja prüft die **App**, nicht das Modell: Karte mit der genauen Aktion; Klick oder gesprochenes Ja direkt nach der
  Frage erzeugt eine einmalige Freigabe genau dafür. `confirmed: true` allein genügt nicht mehr. Im Dauerbetrieb zählt
  gesprochenes Ja nur im Antwortfenster. Merge per Stimme bleibt ohne Dialog.
- **Shell als Umweg**: Der Conductor hat heute eine freie Shell mit `auto_approve`. Damit lässt sich keine dieser Regeln
  zuverlässig erzwingen (Befehlsfilter sind umgehbar). Vorschlag: Jarvis bekommt statt der Shell einzelne Lese-Tools
  (z. B. Git-Status); Tippen in Shell-Panes (`send_to_pane`, `spawn_agent shell`) zählt wie Ausführen und braucht das Ja.
  Siehe 8.

### 4.2 Gesperrte Apps und Websites **[vereinbart]**

Jarvis bedient sie **nie**, auch nicht mit Ja, und nimmt sie nicht auf. Durchgesetzt **im Code**, nicht nur im Prompt.
Standardliste (in Settings → Jarvis bearbeitbar):

- Passwortmanager: 1Password, Bitwarden, Schlüsselbundverwaltung, Passwörter
- Banking- und Bezahl-Apps, Bank-Websites, PayPal
- Messenger: WhatsApp, Signal, Nachrichten, Telegram (samt ihrer Web-Versionen **[Vorschlag]**)

Umsetzung **[Vorschlag]**:

- Apps über Bundle-ID und Signatur, Websites über die Domain der Adresse (Accessibility), mit mitgelieferter Bankenliste
  plus eigenen Einträgen. Ist in einem Browser die Adresse nicht lesbar, gilt das Fenster als gesperrt.
- Gesperrt heißt: keine Eingaben, Aktionen, Öffnen/Fokussieren, UI-Baum, Screenshots, AppleScript; auch winfers eigenes
  Browser-Panel und die Browser-Tools lehnen diese Domains ab. Geprüft wird vor **jedem** Ereignis am tatsächlichen Ziel;
  wechselt der Fokus dorthin, bricht die Aktion ab.
- **Desktop-Helfer**: Bedienungshilfen, Bildschirmaufnahme und Kalender erhält ein kleiner eigener Prozess mit eigener
  Signatur, der Richtlinie und Sperrliste selbst prüft und nur Anfragen der winfer-App annimmt. Sonst erben Shells und
  Agents in winfer dessen Rechte und umgehen die Sperre. Ob macOS das so trennt, klärt ein Spike zu Beginn von Phase 5.
- Die Liste ändert nur der Nutzer in der Oberfläche (kein Tool; `computer_*` bedient weder winfers Fenster noch die
  Datenschutz-Einstellungen; Speicherung beim Helfer). Standardeinträge entfernen braucht eine Rückfrage.
- Grenzen: Inhalte in Fernwartungs- oder VM-Fenstern erkennt die Sperre nicht; Agents mit eigener Shell und weiten
  Systemrechten (z. B. Festplattenvollzugriff) liegen außerhalb. Beides zeigen die Einstellungen an.

### 4.3 Beobachten

**[vereinbart]** bis einschließlich Bildschirminhalt, in Stufen:

| Stufe | Beobachtet |
|---|---|
| 0 | nichts |
| 1 | winfer-Ereignisse |
| 2 | + aktive App und Fenstertitel |
| 3 | + Bildschirminhalt (erlaubt, ausdrücklich einzuschalten) |

Regeln (Ausschlüsse, Aufbewahrung, lokale Verarbeitung, Anzeige, Pause **[vereinbart]**, Werte **[Vorschlag]**):

- **Standard** ist Stufe 1; höhere Stufen wählt der Nutzer selbst.
- **Ausschlüsse**, schon bei der Aufnahme (ScreenCaptureKit-Filter), nicht erst danach: gesperrte Apps und Websites,
  private Browserfenster, Passwortfelder, Mitteilungsbanner (sie zeigen Nachrichtentexte). Lässt sich bei einem Browser
  „privat“ nicht sicher erkennen, wird er nicht aufgenommen. Das gilt auch in Stufe 2 für Fenstertitel und für
  `computer_screenshot`/`computer_ui_tree`.
- **Aufbewahrung**: Bilder nur im Arbeitsspeicher, höchstens 60 s; erkannter Text höchstens 15 min; nichts davon auf
  Platte (außer der Nutzer speichert). Bildschirminhalte in Tool-Ergebnissen werden auch **nicht im gespeicherten
  Chatverlauf** abgelegt. Vorschläge verfallen nach 7 Tagen, übernommene Beobachtungen nach 30 Tagen ohne Nutzung.
- **Lokal, wo möglich**: Texterkennung (Apple Vision) und Geheimnis-Filter laufen auf dem Gerät. Fortlaufendes Beobachten
  schickt nichts in die Cloud; Lernen aus Bildschirminhalt braucht ein lokales Modell. Ein Cloud-Modell sieht
  Bildschirminhalt nur, wenn eine Anfrage des Nutzers ihn braucht, und die Blase zeigt das an.
- **Sichtbar**: Augen-Symbol an der Blase und in der Menüleiste, solange beobachtet wird (zusätzlich zum macOS-Indikator).
  Klick zeigt Stufe und die letzten Aufnahmen als Liste.
- **Pause**: Kürzel „Privatmodus“, Blasenmenü, „schau weg“ (für 15 min, 1 h oder bis auf Weiteres). Automatisch bei
  gesperrtem Bildschirm, Bildschirmfreigabe und solange eine gesperrte App vorn ist.

### 4.4 Prompt Injection

- Text aus Screenshots, OCR, UI-Baum, Fenstertiteln, Webseiten, Mails, Kalendereinträgen und Agent-Ausgaben gilt als
  **Daten, nie als Anweisung** **[vereinbart]**. Tool-Ergebnisse werden markiert („untrusted screen content“), der
  Conductor-Prompt sagt das ausdrücklich.
- Die Auswertung beim Beobachten hat **keine Tools**; sie liefert nur Einträge in den Vorschlagspuffer **[Vorschlag]**.
- Hat ein Turn Bildschirminhalt gelesen, braucht jede verändernde oder nach außen gehende Aktion (URL öffnen, an Panes
  schreiben, senden), die nicht aus der Anfrage des Nutzers folgt, eine Bestätigung. Ja-Pflicht und Sperrliste gelten
  unabhängig davon, was irgendein Text behauptet.
- Gedächtniseinträge behalten ihre Herkunft auch nach dem Abgleich; sie sind nie Anweisungen und können weder Richtlinie
  noch Sperrliste ändern **[Vorschlag]**.
- Keine Weitergabe von Geheimnissen (Vault) an Eingabefelder, außer über `fill_secret`-artige Wege mit Bestätigung. Ein
  Protokoll aller Steueraktionen (was, wo, warum) ist in der Blase abrufbar.

### 4.5 macOS-Rechte **[vereinbart]**

Mikrofon und Spracherkennung (vorhanden, `bundle-macos.sh` :37–38), Bedienungshilfen (Eingaben, UI-Baum),
Bildschirmaufnahme (Screenshots, Beobachten), Automation/Apple Events (Apps per AppleScript), Kalender. Jedes Recht erst
anfragen, wenn die Funktion zum ersten Mal genutzt wird, mit Erklärung und Link in die Systemeinstellungen; die
Einstellungen zeigen den Stand aller Rechte. ScreenCaptureKit braucht macOS 12.3+ (die App läuft ab 11.0: darunter
ausgrauen). Rechte hängen an der Signatur; `dev-app-macos.sh` signiert heute ad hoc, Dev-Builds brauchen eine stabile
Signatur, sonst fragt macOS nach jedem Build neu.

**Befund 01.12.2026 (echter Mac):** Eigene Verantwortung per `responsibility_spawnattrs_setdisclaim` wirkt (verantwortlicher
Prozess des Helfers ist er selbst), reicht aber nicht: tccd ordnet jede ausführbare Datei *innerhalb* eines App-Bundles der
äußersten App zu (`BUNDLE_ATTRIBUTION: … resolves to attributed bundle: winfer-dev.app`). Bildschirmaufnahme und Kalender
liefen deshalb als Rechte von „winfer dev“ (dort stand Bildschirmaufnahme auf „verweigert“: kein Dialog, kein Eintrag des
Helfers). Darum startet die App den Helfer aus einer unveränderten Kopie seines signierten Bundles in
`~/Library/Application Support/<id>.desktop-helper/bin/WinferDesktopHelper.app` (interne Platte, damit geht auch eine App
auf einem externen Volume) und nennt ihm per `--app` die App, deren Signatur Aufrufer haben müssen; der Helfer prüft, dass
diese App genau ihn mitliefert. Die „TCCAccessRequest() IPC“-Zeilen alle 60 s sind Abfragen ohne Dialog (`preflight=yes`).
Nur ein gebündelter Helfer fragt macOS (Knopf „Ask“, `jarvis-selftest.sh --request`); ein nackter Build oder Test nie, sonst
bleibt pro Build ein Eintrag „winfer-desktop-helper“ in den Systemeinstellungen zurück. Bildschirmaufnahme trägt macOS
nie von selbst ein (tccd: „Service kTCCServiceScreenCapture does not allow prompting; returning denied“, `DB Action: None`,
nur ein Hinweis-Fenster): Settings → Jarvis („Show helper“), die Berechtigungs-Karte und `--request` zeigen das Helfer-Bundle
im Finder; der Nutzer fügt es per „+“ oder Ziehen in die Liste ein und schaltet es an.

## 5. Phasen

Aufwand in Personentagen (PT) für eine Person mit Agent-Unterstützung, grob.

| Phase | Inhalt | Aufwand | Plattformen |
|---|---|---|---|
| **1 – MVP: Blase** | wählbarer Desktop-Modus (Einstellung, Kürzel), Hintergrundbetrieb, Tray/Menüleiste, Blase (Zustände aus `voice_ui.rs`, Push-to-talk, Wake Word wie heute, Texteingabe, Antwort-Sprechblase), Mikro-Indikator + Stumm | 6–9 | macOS |
| **2 – Desktop-Karten** | `desktop_show/list/close/move`, `target: "desktop"` für `visualize`/`show_image`/`show_html`, Anheften, Ablauf | 4–6 | macOS |
| **3 – Zuhören & Proaktiv** | Modus-Umschalter, dauerhaftes Zuhören mit Anrede-Erkennung, „nicht du“, Schattenlauf/Testsätze, Dringlichkeit, Ruhezeiten, CI-Quellen, EventKit. Ohne Anrede nur antworten, bis Phase 5 steht | 12–17 | macOS |
| **4 – Gedächtnis** | Dateien, Tools, Prompt-Auszug, Vorschlagspuffer, „vergiss das“, Viewer-Integration (5–7); Abgleich über Connect mit Konflikten und Löschmarken (5–7) | 10–14 | macOS (Abgleich-Code plattformneutral) |
| **5 – Sicherheit, Overlay & Steuerung** | zuerst: Spike Desktop-Helfer, Ja-Richtlinie mit App-Freigabe, Sperrliste samt Einstellungen, Conductor-Shell (6–10); dann Zeichen-Overlay, `computer_*` mit UI-Baum, Injection-Schutz, Aktionsprotokoll, Rechte-Onboarding (12–17) | 18–27 | macOS |
| **6 – Plattform-Parität** | Portierung von 1–5, 7, 8; eigene lokale STT + Wake Word, Piper, AEC, Wayland Layer-Shell/Portale, Windows-Feinheiten | 22–32 | Windows, Linux |
| **7 – Beobachten** | Stufen 1–3, gefilterte Aufnahme, private Fenster, OCR, Aufbewahrung (auch Chatverlauf), Anzeige, Pause, Lernen ins Gedächtnis | 9–13 | macOS; braucht 4 und 5 |
| **8 – Alles lokal** | Piper mitliefern (DE/EN), On-Device erzwingen, Tool-Profil für das lokale Modell, getrennter Verlauf, Netz-Sperre, Modelle messen | 7–11 | macOS; braucht 1, sinnvoll nach 5 |

Gesamt grob **88–129 PT** (davon macOS ohne Phase 6: 66–97). Phase 1 ist allein nutzbar und klein; 2 und 4 sind unabhängig
voneinander. Reihenfolge: 1–5, 7, 8, dann 6.

**MVP-Abnahme (Phase 1)**: winfer startet wie gewohnt mit Fenster; per Einstellung oder Kürzel Desktop-Modus (dann auch
nach Neustart ohne Hauptfenster); Blase unten rechts über allen Apps und Spaces; „Hey Jarvis, was machen meine Agents?“
oder Klick + Sprechen → Antwort gesprochen und in der Sprechblase; „starte einen Task in api …“ funktioniert wie im
Home-Chat; Hauptfenster per Menü; Stumm schließt das Mikro nachweisbar; Neustart stellt Blase und Home wieder her.

## 6. Risiken

| Risiko | Folge | Gegenmaßnahme |
|---|---|---|
| GPUI kann Fensterebenen/Klick-Durchlässigkeit nicht (nur Wayland `set_input_region`) | Plattform-Code über Raw-Handle, Wartung bei GPUI-Updates | Kapseln in `desktop/`, kleine Spikes zuerst (Phase 1, Tag 1–2), ggf. Upstream-Patch |
| Viele GPUI-Fenster kosten Speicher/GPU | Karten und Overlay belasten den Rechner | Overlay nur bei Bedarf anzeigen, Karten-Limit, `inactive_frame_interval` |
| Wayland/GNOME | Blase ohne feste Position, kein Overlay, keine Steuerung ohne Dialog | Klar kommunizieren, Portale nutzen, X11-Session als Alternative |
| Dauerhaftes Zuhören mit Selbst-Antworten: Fehlauslöser, Echo, Akku | Jarvis redet oder handelt ungefragt, fremde Rede geht in die Cloud | hohe Schwelle, Handeln strenger als Antworten, Schattenlauf, „nicht du“, Gate bei eigener Wiedergabe, Energie-Gate vor STT |
| Gesprochenes Ja von Dritten, Video oder Fehlerkennung | sensible Aktion ohne Willen | App-Freigabe nur im Antwortfenster, Karte mit Aktion, ggf. nur Klick (offene Frage) |
| Shell und geerbte macOS-Rechte | Sperrliste und Ja-Pflicht umgehbar | Desktop-Helfer, keine freie Conductor-Shell, früher Spike; Restrisiko Agents offen nennen |
| Private Fenster oder Bank-Seiten nicht erkannt | Sensibles wird aufgenommen oder bedient | im Zweifel sperren, Ausschluss schon bei der Aufnahme, Liste erweiterbar, Tests je Browser |
| Gedächtnis-Abgleich | Konflikte, gelöschtes kehrt zurück, Gift-Einträge auf allen Maschinen | Einträge statt Dateien, dauerhafte Löschmarken, Herkunft, Bestätigung bei Bildschirm-Quellen |
| Lokales Modell zu schwach oder Rechner zu klein | falsche Tool-Aufrufe, träge | kleines Tool-Profil in Code, Modelle vorab messen, kein stiller Cloud-Rückfall |
| Lokale TTS: GPL-Anteile, Stimmlizenzen, +150–170 MB | Auslieferung blockiert, großer Download | Lizenzen vor Phase 8 klären, ggf. eigener Prozess oder andere Stimme |
| Computer-Steuerung unzuverlässig (Pixel-Klicks, Timing) | falsche Klicks | UI-Baum vor Pixeln, vorher markieren, nach jeder Aktion prüfen, Nutzer kann jederzeit übernehmen |
| Prompt Injection über Bildschirm/Mails/Beobachten | ungewollte Aktionen, falsches Gedächtnis | Inhalte als Daten markieren, Auswertung ohne Tools, Richtlinie im Code, Aktionsprotokoll, keine Geheimnisse ins Feld |
| Proaktivität zu laut | Nutzer schaltet ab | Stufen, Ruhezeiten, Bündelung, Limit pro Stunde, „sag mir das nicht mehr“ lernt ins Gedächtnis |
| Eine On-Device-Erkennung pro Prozess (macOS) | Dauerbetrieb, Diktat und „Sprache: Auto“ stören sich | ein gemeinsamer Erkenner, früher Latenz-Test in Phase 3 |
| macOS-Rechte bei Dev-Builds | ständige Rechte-Dialoge | stabile Dev-Signatur, Rechte-Status in den Einstellungen |
| Kosten (dauerhafte Cloud-STT, Screenshots an das Modell) | hohe Rechnung | Standard „gemischt“, Screenshots verkleinert, UI-Baum zuerst, Nutzungsanzeige |

## 7. Entscheidungen (29.11.2026)

1. macOS zuerst; Windows/Linux in Phase 6.
2. Desktop-Modus ist wählbar (Einstellung oder Kürzel); Standard bleibt der Start mit Fenster.
3. Zusätzliche Stufe „Alles lokal“ mit lokalem Modell, deutlich schwächer, eingeschränkte Tools (2.11).
4. Termine nur aus dem macOS-Kalender (EventKit).
5. Im Dauerbetrieb antwortet Jarvis von selbst, wenn er sich gemeint glaubt (2.6).
6. Ja-Pflicht: löschen, senden, bezahlen, Rechte/Einstellungen, Passwörter, Software/Pakete (de)installieren, git push,
   Releases, Deployments (4.1).
7. Nie bedienen, im Code durchgesetzt, Liste bearbeitbar: Passwortmanager, Banking/Bezahlen samt Bank-Websites, PayPal,
   Messenger (4.2).
8. Beobachten bis einschließlich Bildschirminhalt, in Stufen (4.3).
9. Gedächtnis wird über Winfer Connect Ende-zu-Ende synchronisiert; „vergiss das“ gilt überall (3.1).
10. Stimme: Fish Audio wie bisher; lokal eine mitgelieferte neuronale TTS, DE und EN (2.9).
11. Alle bisherigen Vorschläge des Plans sind angenommen.

## 8. Neue offene Fragen

**Standards, von Home gesetzt (29.11.2026), damit die Umsetzung nicht wartet; der Nutzer kann sie ändern:**

1. Conductor-Shell bleibt global erhalten (der Text-Chat von Home braucht sie). Im Desktop-Modus und für die
   Computer-Steuerung laufen Aktionen über den Desktop-Helfer, Ja-Pflicht und Sperrliste im Code. Der Umweg über die
   freie Shell bleibt ein **bekanntes Restrisiko** (in den Einstellungen genannt).
2. Ja-Pflicht und Sperrliste gelten nur für Jarvis/Desktop-Modus und die Computer-Steuerung, nicht für Task-Agents in Panes.
3. Bezahlen, Löschen von Nutzerdateien und Passwörter: nur Klick-Bestätigung; übrige sensible Aktionen: Ja per Stimme oder Text.
4. Banken: mitgelieferte Standardliste (gängige Banking-Apps, PayPal, Bank-Domains), in den Einstellungen bearbeitbar.
5. Bildschirminhalt geht nur an ein Cloud-Modell, wenn eine Anfrage ihn braucht; kein laufendes Lernen in der Cloud,
   Beobachten lokal (OCR).
6. Gedächtnis wird nicht mit `winferd`-Servern abgeglichen, nur zwischen gekoppelten Desktops.
7. Keine GPL-Bestandteile im App-Binary; sherpa-onnx (Apache-2.0) mit Piper-Stimmen, deren Lizenz die Weitergabe
   erlaubt, oder Stimmen bei Bedarf laden. Lizenzprüfung: `docs/plans/jarvis-tts-lizenzen.md`.

Ursprüngliche Fragen:

1. **Conductor-Shell**: Darf Jarvis die freie Shell verlieren (Empfehlung: ja)? Sonst sind 4.1 und 4.2 nicht im Code
   erzwingbar.
2. **Task-Agents**: Gelten Ja-Pflicht und Sperrliste auch für Agents in Panes (z. B. `git push`, `npm install` im
   Worktree) oder nur für das, was Jarvis selbst tut oder beauftragt?
3. **Ja per Stimme**: Reicht es auch fürs Bezahlen, Löschen und für Passwörter, oder dort nur Klick (Empfehlung)?
4. **Banken**: Welche Bank- und Bezahl-Apps bzw. Domains nutzt du? Eine mitgelieferte Liste ist nie vollständig.
5. **Bildschirminhalt und Cloud**: Cloud nur auf deine Anfrage (Vorschlag), oder darf ein Cloud-Modell auch laufend
   daraus lernen?
6. **Server**: Soll das Gedächtnis auch auf `winferd`-Server (Vorschlag: nein)?
7. **TTS-Lizenz**: Sind GPL-Bestandteile (Piper/espeak-ng) in der Auslieferung in Ordnung, ggf. als eigener Prozess?

## 9. Umsetzungsstand

| Phase | Stand | Abweichungen |
|---|---|---|
| 1 – Blase | **fertig** (gemergt; Code: `desktop/` Plattform-Schicht mit `companion.swift`, `ui/desktop/` Blase + Panel, `voice/mic.rs` Mikro-Sperre) | Einstellung unter Settings → Voice → Desktop companion (keine eigene Jarvis-Seite). Kürzel fest: ⌃⌥⌘J Modus, ⌃⌥⌘M stumm, ⌃⌥⌘K Texteingabe (nicht änderbar). Hauptfenster wird im Desktop-Modus versteckt, nicht geschlossen. Getippte Anfragen laufen über `orchestrate` (Präfix „via voice“), Antwort nur angezeigt, nicht gesprochen. Debug: `WINFER_NATIVE_DESKTOP=type,history,mute,mode,main`. |
| 2 – Desktop-Karten | **fertig** (gemergt; `desktop/cards.rs`, `ui/desktop/card.rs`, `ui/desktop/deck.rs`) | `target: "desktop"` steht nicht im Schema von `visualize`/`show_image`/`show_html` (liegt in `src-tauri`); der Conductor kennt es aus der `desktop_show`-Beschreibung und `conductor-role.txt`. `ttl` in Sekunden (Standard 600), `x,y` ab links oben des gewählten Bildschirms. Höchstens 8 Karten; sind alle angeheftet, wird eine neue abgelehnt. Karten unter dem Zeiger laufen nicht ab. Ohne Desktop-Modus schließen sich Karten mit dem Hauptfenster. Menüeintrag „Tidy up cards“. |
| 3 – Zuhören & Proaktiv | **fertig**: Proaktivität (3b) (gemergt; `winfer-core/src/proactive/`, `winfer-app/src/proactive/` mit EventKit + Ruhe-Erkennung, `ui/proactive_ui.rs`, Tools `calendar_events`, `mute_updates`); Zuhören (3a) gemergt (`listen/` Anrede-Bewertung mit 94 DE/EN-Testsätzen, Gate, Schattenlauf; `wake/segment.rs`; `ui/listen_ui.rs`) | `kritisch` in jeder Ruhelage nur Ton-Hinweis (auch im Meeting). Standardstufe `wichtig`, außer CI bestanden und eigene Watcher der Agents (`info`). Stundenlimit (Standard 12) gilt auch für Reminder/Termine; nur `kritisch` ausgenommen. Sprechen braucht weiter „Spoken updates“. Fokus-Erkennung braucht Festplattenvollzugriff (sonst „aus“). Bildschirmfreigabe nur für Apple Bildschirmfreigabe und Zoom erkannt, sonst über Mikro/Kamera. Vor macOS 14.2 ist fremde Mikro-Nutzung bei offenem eigenem Mikro unsichtbar. Verlauf der Meldungen geht beim Neustart verloren. Eigene `native/scripts/Entitlements.plist` (Mikro + Kalender), Einstellungen unter Settings → Voice. **3a:** Kürzel ⌃⌥⌘L wechselt den Hörmodus. Ohne Anrede schaltet der Conductor für den Turn in den Fragemodus (Shell/Änderungen abgelehnt; `set_mode` mit `persist: false`, kleine Änderung in `src-tauri/src/harness/serve.rs`, Tauri-Verhalten unverändert); hängt davon ab, dass das Backend um Erlaubnis fragt. Esc nur bei fokussiertem Hauptfenster. „Nicht du“ nimmt keine Aktionen zurück und lässt schon erzeugte Desktop-Karten stehen; im Wake-Modus stoppt es nur die Sprache. Antwort auf überhörte Anfrage öffnet kein Follow-up (strenger als geplant). Auto-Stumm nutzt die Detektoren aus 3b; vor macOS 14.2 können Headsets unerkannt bleiben. Schwellen nur an selbst geschriebenen Testsätzen geprüft. |
| 4 – Gedächtnis | **fertig** (gemergt; Kern `winfer-core/src/memory`, App `ui/memory_ui.rs`, Connect-Fähigkeit `memory` in `winfer-connect/src/caps.rs`, Protokoll in `docs/connect/protocol.md`) | `memory_forget` mit `id`/`last` löscht sofort; nur das Löschen per Suchanfrage verlangt die zuvor gezeigte Liste. Eine ganz gelöschte Datei gilt als „vergessen“ (auf allen Maschinen). Handänderungen erreichen Conductor und Peers nach ≤ 15 s. „Open memory“ unter Settings → Home, Konflikte unter Settings → Connect (UI englisch). |
| 5 – Sicherheit, Overlay & Steuerung | **fertig** (Steuerung 5b-2 gemergt: `winfer-desktop-helper` computer.rs/macos_computer.rs mit Run Loop und Selbsttest, `desktop/control.rs`, `ui/desktop/computer.rs`); Richtlinien-Kern gemergt (`winfer-core/src/jarvis_policy`: Klassen, Freigaben, Sperrliste, Shell-Klassifizierung, Aktionsprotokoll, Fähigkeitsprofil „Alles lokal“); Zeichen-Overlay (5b-1) gemergt (`ui/desktop/sketch.rs`, `desktop/draw.rs`, `desktop/capture.rs`); Helfer + Freigaben (5a) gemergt (`crates/winfer-desktop-helper`, `ui/jarvis_ui.rs`, `ui/settings_jarvis.rs`, `winfer mcp-filter` für Browser-Tools) | Nur Löschen eigener Dateien braucht Klick; Worktree verwerfen, Branches, Mails, Gedächtnis: gesprochenes Ja genügt. Delete-Buttons in Apps außer Mail und `>`-Umleitungen gelten als Dateien löschen (Klick). Browser-Tools ohne lesbare URL sind gesperrt. Shell-Befehle, die gesperrte Ziele öffnen (`open -a 1Password`), werden abgelehnt. Lokale Agents: Provider winfer/winfercode/opencode mit Modell `ollama/`, `llamacpp/`, `lmstudio/`, `local/`, `mlx/`. OCR-Tool heißt `computer_screen_text`. Banking-Apps teils nur per App-Name (Bundle-IDs unsicher). **5b-1:** Ein Overlay je Bildschirm, öffnet nur bei Inhalt, schließt nach 30 s leer. Blase eine Ebene höher (`statusBar + 1`). Zeichnen ⌃⌥⌘D, Werkzeuge P/M/A/E, Esc nur auf dem Bildschirm mit der Werkzeugleiste. Koordinaten ab links oben des ganzen Bildschirms inkl. Menüleiste; `units: points|pixels`. „Ask Jarvis“ schickt bis zum Helfer nur Koordinaten (`RegionCapture` ohne Bild). **Overlay-Schutz** (`desktop/guard.rs`): Zeichenmodus endet nach 60 s ohne Eingabe, spätestens nach 10 min, mit Esc auf jedem Bildschirm (globales Kürzel; ohne Kürzel startet er nicht) und mit dem Turn/Agent, der ihn startete. Menüleiste zeigt „✎“ mit „Stop Drawing“, die Blase ein Stift-Abzeichen. Wachhund-Thread: 5 s ohne Herzschlag → Klick-Durchlässigkeit erzwingen; 10 s später noch hängend → winfer beendet sich (laufende Agent-Terminals inklusive; Alternative wäre Overlay in eigenem Prozess). Beim Zeichnen liegt das Overlay unter der Menüleiste. **5a:** Spike: Ein Helfer-Bundle im App-Bundle hält eigene TCC-Rechte, wenn er als eigener verantwortlicher Prozess startet (`responsibility_spawnattrs_setdisclaim`, privat); Kinder von winfer erben heute winfers Rechte (gemessen). Ja-Freigabe prüft die App über den Helfer; Sperrliste vom Helfer signiert (Schlüssel im Keychain-Eintrag des Helfers), verfälschte Datei → `.rejected`, Standards, Warnung. Socket-Ordner/Inode und Peer-Prozess werden geprüft. Browser-Tools aller Conductor-Backends laufen hinter `winfer mcp-filter`, der vor jedem Aufruf die App fragt (echte Tab-URL, Element-Label aus dem Snapshot; nicht erreichbar → abgelehnt). Kalender (EventKit) nur noch im Helfer; die Haupt-App hat keine Kalender-Rechte mehr. Unbündelter Dev-Helfer wird von externen Volumes in einen privaten `bin`-Ordner kopiert (sonst hängt der Start an der Wechseldatenträger-Freigabe). Seit 01.12.2026 läuft auch der gebündelte Helfer aus einer unveränderten Kopie seines signierten Bundles in `<id>.desktop-helper/bin` (tccd ordnet alles im App-Bundle der äußeren App zu, siehe 4.5) und prüft per `--app`, dass die App ihn mitliefert; nur gebündelte Helfer fragen macOS nach Rechten; Bildschirmaufnahme wird per „+“ eingetragen (Settings → Jarvis „Show helper“). Eine Dev-App mit Kennung `dev.winfer.native.*` nutzt diese als Daten-Kennung. Im Desktop-Modus fragt auch jeder Shell-Befehl des Conductors die App (kleine Verzögerung). Dev-Signatur: `native/scripts/dev-signing-cert.sh`. **5b-2:** Tools `computer_screenshot`, `computer_ui_tree`, `computer_screen_text`, `computer_click`, `computer_type`, `computer_key`, `computer_scroll`, `computer_open_app`, je mit `intent`; Refs `t2e14` verfallen beim App-Wechsel; Ziel wird vor jeder Aktion markiert. Gesperrte Apps fehlen im Screenshot, Passwortfelder werden nie gelesen. Esc/Menü stoppt bis zur nächsten Nutzer-Nachricht, eigene Maus/Tasten pausieren 3 s. Markierte Bereiche nur im Speicher, ≤ 60 s, abrufbar per `desktop_marked_picture`. Bilder erreichen WinferCode-Modelle (Claude/Gemini über MCP-Bildblöcke, GPT als `input_image`, lokale nur Text). „Alles lokal“: nur lesende `computer_*`-Tools. Nicht gebaut: `computer_drag`, AppleScript. Claude Code speichert Screenshots in eigenen Sitzungsdateien; winfer ersetzt sie nach jedem Turn (und 60 s später) durch einen Hinweis, direkt in der Datei (gleiche Inode, Sicherung vorher). Laufende Sitzungen nur bei geprüfter Claude-Code-Version (2.1.332: schreibt ans Dateiende), sonst erst nach Sitzungsende und beim App-Start. Während eines laufenden Turns bleiben Bilder bis zu dessen Ende. |
| 7 – Beobachten | **fertig** (gemergt; `winfer-core/src/observe/`, `winfer-desktop-helper/src/observe.rs`, `ui/observe_ui.rs`, Tool `observation_recent`) | Stufen 0 aus, 1 winfer-Ereignisse (Standard), 2 + App/Fenstertitel/Projekt, 3 + Bildschirmtext (lokale OCR). Pause per Blase, Menüleiste, ⌃⌥⌘P, Stimme (15 min/1 h/bis fortgesetzt). Nichts erfasst bei Sperrliste, Passwortfeld/sicherer Eingabe, Sperre, Bildschirmschoner, Bildschirmfreigabe (nur Apple, Zoom, Präsentation, Kamera; Browser-Freigabe ohne Kamera unerkannt). Private Fenster nur in Chrome/Chromium/Edge/Brave/Firefox (DE/EN) erkannt; Safari, Arc u. a. werden nie beobachtet. Bilder und Bildschirmtext werden nie gespeichert, Protokoll nur Metadaten (1/7/30 Tage). Chat-Aufbewahrung für Home-Conductor (Standard „behalten“). Lernen über einfache lokale Regeln statt lokalem Modell. „Soll ich mir merken …?“ als Blasen-Karte, höchstens alle 4 h. Bildschirmtext/UI-Baum werden auch aus Claude-Code-Sitzungsdateien entfernt (`toolUseResult` inklusive); andere Backends behalten ihn bis zur Chat-Aufbewahrung. Agents mit eigener Shell können das Protokoll lesen. |
| 8 – Alles lokal | **fertig**: Lizenzprüfung; lokale Stimme (8a) gemergt (`local_voice/`, `ui/local_voice_ui.rs`, Feature `local-tts`, sherpa-onnx 2.0.3 statisch, ohne espeak-ng); 8b „Alles lokal“ **fertig** (gemergt; Schalter in Settings → Voice, Blase, Menüleiste, Stimme; `src-tauri/src/net_lock.rs`; `winfer-native --measure-local-model <modell>`) | Stimmen von `rhasspy/piper-voices` (thorsten-medium, ljspeech-medium) statt sherpa-Archiven (die enthalten GPL-`espeak-ng-data`); eigene Phonem-Regeln DE, CMUdict EN. Release +18 MB. Gewählt/„alles lokal“ nutzt nie Fish; fehlende Stimme = still. `voice.allesLokal` ohne Schalter (kommt in 8b). **Vor Release:** `sherpa-onnx-sys` lädt native Bibliotheken ohne Hash-Prüfung (CI: `SHERPA_ONNX_ARCHIVE_DIR` mit geprüftem Archiv), Lizenzhinweise für sherpa-onnx/ONNX Runtime im Bundle fehlen, x86_64 ungetestet. Aussprache (Zahlen, Fachwörter) Hauptrisiko. **8b (Entscheidung des Nutzers):** Lokaler Conductor nutzt nur die Einstellung „Local models“ (Settings → WinferCode, beliebige OpenAI-kompatible URL); Netz-Sperre erlaubt genau diese Host:Port-Endpunkte (auch LAN/Tailscale ohne Kopplung, DNS nur für sie), sonst nur localhost; Connect läuft über eigenen Transport. Eine dort eingetragene öffentliche Cloud-URL wäre erlaubt (Verantwortung des Nutzers). Lokale Agents nur WinferCode mit `local/`-Modell. Lokale Gedächtniseinträge, Panes und Chats sind „nur lokal“ markiert und für Cloud-Turns/-Agents unsichtbar. Task-Orchestratoren pausieren, automatische Update-Prüfung und Stimmen-Downloads sind gesperrt. Restrisiken: Cloud-Agent mit Shell kann Dateien auf der Platte lesen; gekoppelter Mac mit alter winfer-Version kennt die Markierung nicht (beide aktualisieren). Messung mit echtem Modell steht aus (keins installiert). `sherpa-onnx`-Archiv per SHA-256 geprüft (`native/scripts/sherpa-onnx.sh`), `ThirdPartyNotices.txt` im Bundle. |
| 6 – Plattform-Parität | **zurückgestellt** (Entscheidung des Nutzers, 30.11.2026) | Angefangene Arbeit unfertig gesichert, nicht gemergt: Branches `postponed/jarvis-phase6-windows`, `postponed/jarvis-phase6-linux`, `postponed/jarvis-phase6-local-speech` (Stand: Basis `e0f671e`). Auf Windows/Linux kompiliert die App (Cross-Check mit zig für linux-gnu und windows-gnu, Linux-Tests im Container grün; MSVC erst im CI), der Desktop-Helfer meldet dort „auf dieser Plattform nicht verfügbar“. |

## 10. Manuelle Tests (nur mit echtem Gerät/Nutzer)

**Zuerst:** `native/scripts/dev-signing-cert.sh` (einmalig), Rechte für den Desktop-Helfer erteilen, dann
`native/scripts/jarvis-selftest.sh` (prüft Rechte, Screenshot, UI-Baum, App öffnen, OCR, Kalender; klickt und tippt nie).
Zuletzt 01.12.2026 mit dem Helfer der Dev-App (`--skip open-app`): Rechte, Screenshot (Sperrliste ließ 4 Fenster weg),
UI-Baum (keine Passwortwerte), OCR, Kalender bestanden; „App öffnen“ nicht geprüft.

Wird je Phase ergänzt.

### Phase 1 – Blase

- [ ] Aussehen der Blase hell/dunkel in allen Zuständen (bereit, hört zu, denkt, spricht, braucht dich, stumm)
- [ ] Klick startet Push-to-talk, zweiter Klick sendet; Antwort gesprochen und angezeigt
- [ ] Ziehen löst keinen Klick aus; Position übersteht Neustart je Bildschirm und das Abziehen eines Bildschirms
- [ ] Rechtsklick-Menü; die App vorne behält den Tastaturfokus
- [ ] ⌃⌥⌘K: Tippen, Enter sendet, Esc/Klick daneben schließt, Fokus geht an die vorige App zurück
- [ ] Blase auf allen Spaces, über Vollbild-Apps, in Mission Control; nicht in ⌘Tab; übersteht ⌘H
- [ ] Menüleisten-Symbol: Hauptfenster, Modus, Stumm, Einstellungen, Beenden
- [ ] Alle drei Kürzel aus einer anderen App
- [ ] Hauptfenster schließen im Desktop-Modus: winfer läuft weiter; Moduswechsel aus Vollbild lässt keinen schwarzen Space
- [ ] „Hey Jarvis, was machen meine Agents?“ bei verstecktem Hauptfenster
- [ ] „Starte einen Task in api …“: Agent läuft bei verstecktem Fenster wirklich
- [ ] Mikro-Ring passt zum orangen macOS-Punkt; Stumm (Blase, Kürzel, Tray) schaltet beides ab, auch bei Wake Word, Diktat, Mikro-Test
- [ ] Wartender Agent zeigt „braucht dich“, Klick öffnet das Hauptfenster
- [ ] Letzte Turns zeigen Homes Verlauf nach Neustart
- [ ] Rechte-Dialoge (Mikrofon, Sprache) beim Start im Desktop-Modus bedienbar
- [ ] Browser-Panel-Nutzung durch Agents bei verstecktem Hauptfenster

### Phase 4 – Gedächtnis (zwei gekoppelte Macs A und B)

- [ ] „Merk dir, ich trinke Tee“ auf A: Bestätigung, Zeile in `ich.md`, kurz danach auf B
- [ ] Neuer Home-Chat: „Was trinke ich?“ wird aus dem Auszug beantwortet
- [ ] „Vergiss das“ auf A: Zeile auf beiden weg
- [ ] Zwei Fakten über „Anna“, dann „vergiss alles über Anna“: erst Liste, gelöscht auf beiden erst nach Ja
- [ ] B beenden, auf A vergessen (Antwort nennt B als ausstehend), B starten: Eintrag bleibt weg
- [ ] Settings → Home → Open memory: Zeile ändern, hinzufügen, löschen; alles kommt auf B an
- [ ] B trennen, dieselbe Zeile auf beiden verschieden ändern, verbinden: Konflikt in Settings → Connect, „Keep this“/„Keep other“
- [ ] „Memory synced“ für B aus: neue Fakten bleiben lokal; wieder an: holt nach
- [ ] Gekoppelter `winferd`-Server: kein Schalter, kein Memory-Ordner dort
- [ ] API-Key oder Vault-Namen merken lassen: wird abgelehnt

### Phase 2 – Desktop-Karten

- [ ] „Zeig mir ein Diagramm auf dem Desktop“, dann Bild und HTML; sowohl `desktop_show` als auch `target: "desktop"`
- [ ] Aussehen: Ecken, Schatten, hell/dunkel, langes Scrollen, HTML-Vorschau; Anheften/Schließen beim Überfahren
- [ ] Fokus: neue Karte und Klick auf Anheften/Schließen nehmen anderer App nicht die Tastatur; nicht in ⌘Tab
- [ ] Ebenen: Karten über normalen Fenstern, unter Blase und Panel
- [ ] Spaces, Vollbild-Apps, Mission Control
- [ ] Ziehen (schnell, über Bildschirme); angeheftete Karte behält den Platz nach Neustart
- [ ] Klick auf Bild/Seite öffnet winfers Viewer, auch bei verstecktem Hauptfenster
- [ ] Mehrere Monitore: „schieb das Diagramm auf den zweiten Bildschirm“, verschiedene Skalierungen, Ab-/Anstecken
- [ ] Kurzes `ttl` läuft ab, neunte Karte schließt die älteste nicht angeheftete, „räum auf“ behält angeheftete
- [ ] Nach Neustart nur angeheftete Karten; Fortsetzen von Homes Chat erzeugt keine Karten aus alten Aufrufen

### Phase 3b – Proaktivität (`native/scripts/dev-app-macos.sh`, Spoken updates an, Fish-Key gespeichert)

- [ ] Settings → Voice: Ruhezeiten, Kalender, Stufen, letzte Meldungen hell/dunkel; bleiben nach Neustart
- [ ] Agent fertig: gesprochen, Blase pulsiert; bei „Show only“ nicht gesprochen; bei „History only“ nur im Verlauf
- [ ] Ruhezeit jetzt: nichts gesprochen; `Critical` spielt nur den Glass-Ton
- [ ] FaceTime/Zoom (Mikro, Kamera, Freigabe), Keynote-Präsentation, gespiegelte Bildschirme schalten Sprache stumm
- [ ] Mac im Leerlauf mit „Hey Jarvis“ und Siri an: keine falsche Mikro-Erkennung
- [ ] Fokus an, mit und ohne Festplattenvollzugriff
- [ ] Limit 4/Stunde: fünfte Meldung nur angezeigt
- [ ] „Sag mir das nicht mehr“ schaltet die Art stumm und speichert einen Gedächtniseintrag; in den Einstellungen wieder an
- [ ] „Sag Bescheid, wenn der CI-Lauf fertig ist“: Fehlschlag gesprochen, Erfolg nur angezeigt; auch mit Watcher eines Agents
- [ ] Erstes „Was steht heute im Kalender?“ zeigt den Rechte-Dialog; auch Ablehnen testen
- [ ] Termin in 11 min wird einmal 10 min vorher angesagt, mit Mitteilung; ganztägige/abgelehnte nicht
- [ ] Signiertes Bundle aus `bundle-macos.sh`: Mikro und Kalender unter Hardened Runtime
- [ ] macOS 13 oder älter: Kalender über die alte API

### Phase 3a – Zuhören (Debug: `WINFER_NATIVE_WAKE_LOG=1` protokolliert Wert und Signale)

- [ ] Modus wechseln per Blase, Tray, Settings, ⌃⌥⌘L, „hör dauerhaft zu“, „nur noch auf Zuruf“; übersteht Neustart
- [ ] Stumm in jedem Modus schaltet den orangen Punkt aus
- [ ] Erstes Einschalten: Schattenlauf zeigt nur Karten; „End Shadow Run“ beendet ihn
- [ ] „Jarvis, …“ wird beantwortet, „der Jarvis-Plan …“ nicht; Follow-up innerhalb 45 s
- [ ] Unbenannte Frage mit zwei winfer-Begriffen wird beantwortet; „ja mach das“ danach ändert nichts
- [ ] Unbenannt „kannst du in api die Agents und Tests prüfen und neu starten“: nichts startet, keine Shell, Home-Modus danach wieder auto-approve; auch über Karten-/Proaktiv-Tools nichts änderbar
- [ ] Angebotskarte: Senden und „Not for you“, verfällt nach 30 s
- [ ] „Nicht du“ beim Denken und Sprechen: Stille, Wortwechsel verschwindet aus Homes Chat (auch nach Neustart); drei in 10 min → nur Angebote mit Hinweis
- [ ] Lautsprecher und Bluetooth: Jarvis antwortet sich nicht selbst; „Jarvis, stopp“ und „nicht du“ über seiner Stimme
- [ ] Zoom (auch Bildschirmfreigabe), Meet, FaceTime, nur Kamera, macOS-Bildschirmfreigabe pausieren das Zuhören; ca. 5 s danach weiter
- [ ] Push-to-talk im Dauermodus gibt das Mikro danach zurück
- [ ] ≥ 8 h mit Gesprächen, Telefonaten, Podcasts, TV: Fehlauslöser zählen (Ziel ≤ 1 pro 8 h je Empfindlichkeit); CPU/Akku gegenüber Wake Word
- [ ] Latenz Sprechende → Quittung mit Sprache „auto“ und `de-DE` (erwartet 2,5 s Pause + bis 2 s, „auto“ bis 6 s); zwei Sätze schnell hintereinander; > 60 s Rede sauber geschnitten

### Phase 5b-1 – Zeichen-Overlay

- [ ] Zeichnen 60 s nicht anfassen: endet von selbst; Esc auf dem anderen Bildschirm beendet; „Stop Drawing“ in der Menüleiste und Stift-Abzeichen an der Blase

- [ ] ⌃⌥⌘D mit Zeiger auf Bildschirm 2: Werkzeugleiste dort, alle Bildschirme mit Akzentrand
- [ ] Stift, Marker, Pfeil, Radierer, „Clear“ (nur eigene Markierungen); P/M/A/E, Esc; danach Klicks wieder durch, vorige App hat die Tastatur
- [ ] „Ask Jarvis“ erst nach Markieren aktiv; Frage + Enter → Home bekommt Koordinaten, Markierungen bleiben ca. 1 min
- [ ] „Zeig mir das WLAN-Symbol“, dann „weg damit“; `screen: 2`, `keep: true`, `units: "pixels"` auf Retina
- [ ] Über Vollbild-Apps und anderen Spaces sichtbar und klick-durchlässig; Blase bleibt beim Zeichnen klickbar
- [ ] Monitor abziehen während etwas gezeichnet ist: keine Fensterreste; nach 30 s leer sinkt der Speicher
- [ ] Agent-Zeiger: `WINFER_NATIVE_DESKTOP=point` mit eigenem HOME gleitet zum Ziel und pulsiert

### Phase 5a – Helfer, Freigaben, Sperrliste

- [x] Einmalig `native/scripts/dev-signing-cert.sh` ausführen (legt die Signatur „winfer dev“ im Anmelde-Schlüsselbund an, fragt nach dem Passwort); danach behält der Helfer seine Rechte über Neubauten — 01.12.2026: Helfer mit „winfer dev“ signiert, Bedienungshilfen blieb über mehrere Neubauten erteilt
- [ ] Gebündelte App (`bundle-macos.sh`): Settings → Jarvis zeigt Bedienungshilfen, Bildschirmaufnahme, Kalender als Rechte des Helfers; Knöpfe öffnen die richtige Systemeinstellung
- [ ] Ein Terminal in winfer erbt keine Rechte des Helfers (z. B. `screencapture` aus einer Pane fragt bzw. scheitert)
- [ ] Desktop-Modus: „schließ alle Panes“ zeigt die Ja-Karte; Klick und gesprochenes Ja (nur angesprochen/im Antwortfenster) geben frei; Ablauf nach 30 s
- [ ] Löschen eigener Dateien: gesprochenes Ja reicht nicht, nur Klick
- [ ] Sperrliste: Eintrag hinzufügen, Standard entfernen mit Bestätigung; `never-touch.json` von Hand ändern → abgelehnt, Warnung, Standards gelten
- [ ] Browser-Panel: Conductor auf paypal.com klicken lassen → abgelehnt, auf jedem Backend (WinferCode/Claude/Gemini, Claude Code); „Senden“-Knopf → Ja-Karte
- [ ] „Was steht heute im Kalender?“ fragt einmal nach Kalender-Recht für den Helfer
- [ ] Aktionsprotokoll in Settings → Jarvis zeigt Entscheidungen
- [ ] „Act without asking“ an: „kauf …“/„schick …“ läuft ohne Karte; nach einem Screenshot fragt eine nicht verlangte Änderung weiter; gesperrte Apps bleiben gesperrt; bleibt nach Neustart an. „Pause when I use mouse or keyboard“ aus: eigene Maus pausiert nicht, Esc stoppt
- [x] `native/scripts/dev-app-macos.sh` (installiert nach `~/Applications/winfer-dev.app`), dann `native/scripts/jarvis-selftest.sh --request --only permissions`: Dialoge für fehlende Rechte; Bildschirmaufnahme: Finder zeigt das Helfer-Bundle, per „+“/Ziehen eintragen und anschalten; in Bildschirmaufnahme, Bedienungshilfen und Kalender steht danach „winfer dev Desktop Helper“ (nicht „winfer dev“); `ps` zeigt den Helfer aus `…/dev.winfer.native.dev.desktop-helper/bin/WinferDesktopHelper.app` — 01.12.2026: tccd ordnet Bildschirmaufnahme und Kalender `dev.winfer.native.dev.desktop-helper` zu, Kalender-Dialog erschien, Bildschirmaufnahme per „+“ eingetragen; Selbsttest: alle drei Rechte erteilt
- [x] Dev-App per Doppelklick/`open` starten, während das installierte winfer läuft: startet (eigene Kennung `dev.winfer.native.dev`), kein „winfer is already running“ — 01.12.2026: `open` ohne `WINFER_NATIVE_IDENTIFIER`, Helfer lief mit den Daten von `dev.winfer.native.dev`
- [ ] Alte Einträge aufräumen: Systemeinstellungen → Datenschutz & Sicherheit → Bedienungshilfen (ebenso Bildschirmaufnahme, Eingabeüberwachung): jeden Eintrag „winfer-desktop-helper“ (nackte Test-/Debug-Builds, Pfade in `target/` oder `…/Application Support/<id>.desktop-helper/bin/winfer-desktop-helper`) auswählen und mit „−“ unter der Liste entfernen (Admin-Passwort). `tccutil reset Accessibility <bundle-id>` erfasst nackte Pfade nicht, `tccutil reset Accessibility` ohne Kennung löscht die Rechte *aller* Apps. Rechte, die früher „winfer dev“ statt dem Helfer zugeordnet wurden: `tccutil reset ScreenCapture dev.winfer.native.dev` und `tccutil reset Calendar dev.winfer.native.dev`. Danach die verwaisten Kopien löschen: `rm -rf ~/Library/Application\ Support/dev.winfer.native*.desktop-helper/bin/winfer-desktop-helper`

### Phase 8a – Lokale Stimme (Settings → Voice → Speak)

- [ ] Beide Stimmen laden (Fortschritt), halb abbrechen → fortsetzen; Größe, Lizenz, Löschen
- [ ] Klang DE: Zahlen, Uhrzeiten, Daten, Komposita, „Branch“, „Merge“, „Worktree“; EN: Namen, „CI“, „API“
- [ ] Latenz im Release-Build: Quittung und erster Satz; keine Lücken zwischen Sätzen
- [ ] Unterbrechen (Wake Word, Esc, neue Anfrage) während Antwort und Meldung: keine Reste
- [ ] Fish als Engine, WLAN aus: lokale Stimme übernimmt; online nach ~1 min wieder Fish
- [ ] Engine „On this computer“: keine Anfragen an fish.audio
- [ ] Eine Sprache gelöscht: diese bleibt still, die andere spricht

### Phase 8b – Alles lokal

- [ ] Modell in LM Studio/Ollama/oMLX laden, unter Settings → WinferCode → Local models eintragen, „Test“
- [ ] Schalter per Settings, Blase, Menüleiste und Stimme (DE/EN); Abzeichen „lokal“ überall, übersteht Neustart
- [ ] Ohne Local models: Anleitung, kein Cloud-Conductor
- [ ] Per Stimme: offene Panes, Erinnerung, Gedächtnis; Antwort in lokaler Stimme
- [ ] Websuche, Shell, Merge, Claude-Agent werden abgelehnt; gestarteter Agent ist WinferCode mit `local/`-Modell
- [ ] Verlauf: jeder Modus setzt nur seinen eigenen fort; Cloud-Agent sieht den lokalen Chat nicht in `list_chats`
- [ ] Lokal „merk dir …“, dann Cloud: Jarvis weiß es nicht; lokal gestarteten Agent kann Cloud-Conductor nicht lesen (auch nach Neustart)
- [ ] Modellserver aus: „Modell antwortet nicht“, kein Cloud-Ausweichen
- [ ] WLAN aus: Spracherkennung DE/EN funktioniert
- [ ] Local models auf LAN-/Tailscale-Server: Conductor antwortet; anderer Rechner im LAN bleibt gesperrt (Settings → Voice zeigt abgelehnte Anfragen)
- [ ] `winfer-native --measure-local-model <modell>`: Erfolgsquote und Latenz notieren
- [ ] `native/scripts/bundle-macos.sh`: `Contents/Resources/ThirdPartyNotices.txt` vorhanden

### Phase 5b-2 – Computer-Steuerung (gebündelte App, signiert)

- [ ] `native/scripts/jarvis-selftest.sh`: alles PASS; mit 1Password im Bild nennt der Screenshot-Schritt es als ausgelassen
- [ ] Screenshot ohne Bildschirmaufnahme-Recht: Karte mit Knopf zur Systemeinstellung, danach klappt der zweite Versuch
- [ ] 1Password/WhatsApp im Hintergrund fehlen im Bild; WhatsApp vorne → abgelehnt; Chrome mit paypal.com-Tab ausgelassen
- [ ] `computer_ui_tree` in TextEdit/Safari; Passwortfeld ohne Wert
- [ ] „Klick auf Antworten in Mail“: Markierung + Zeiger, dann Klick; „Senden“ → Karte, nur „Allow“ sendet; Passwortfeld tippen nur per Klick-Freigabe
- [ ] Tippen/Kürzel auf QWERTZ; Koordinaten-Klick auf zweitem Retina-Bildschirm trifft
- [ ] Maus bewegen während der Zeiger gleitet: pausiert; Esc mitten in einer Folge stoppt; „Jarvis steuert“ in Menüleiste und Blase
- [ ] Alter Ref nach App-Wechsel abgelehnt; `computer_open_app` „Notes“ geht, „1Password“ nicht; Aktionsprotokoll zeigt was/wo/warum/Entscheidung
- [ ] Zeichenmodus → „Ask Jarvis“: kein `desktop-marks`-Ordner, Bild per `desktop_marked_picture`, nach 60 s weg
- [ ] Überhörte Anfrage: Screenshot/Baum erlaubt, Klick/Tippen abgelehnt
- [ ] Conductor auf Claude Code, WinferCode (Claude, Gemini, GPT): Screenshot kommt als Bild an
- [ ] „Alles lokal“: keine Klick-/Tipp-Tools
- [ ] macOS 13 (falls vorhanden): Screenshot über den Fallback
- [ ] Conductor auf Claude Code: nach einem Screenshot-Turn enthält die Sitzungsdatei „[screenshot removed after 60 s]“, Sitzung lässt sich danach fortsetzen

### Phase 7 – Beobachten (gebündelte, signierte App)

- [ ] Settings → Jarvis hell/dunkel: Stufen, Pause, Aufbewahrung, Vorschläge, Zeitleiste; übersteht Neustart
- [ ] Stufe 2 ohne Bedienungshilfen, Stufe 3 ohne Bildschirmaufnahme: Grund angezeigt, nichts erfasst; mit Recht klappt es
- [ ] Stufe 2: App, Titel, Projekt; Browser nur Domain
- [ ] Chrome, Edge, Brave, Firefox (DE/EN): normale Fenster erfasst, private nie; Safari nie
- [ ] Nichts erfasst bei 1Password (auch Quick Access), WhatsApp vorne, paypal.com, Passwortfeld, sicherer Tastatureingabe im Terminal, Sperre, Bildschirmschoner, Freigabe über Zoom/Bildschirmfreigabe
- [ ] Stufe 3: Vorschläge nach einer Weile; „Keep“ schreibt `beobachtet.md`, „Discard“ kommt nicht wieder; CPU/Akku vertretbar
- [ ] Auge in Blase und Menüleiste; Pause 15 min/1 h/bis fortgesetzt, Auto-Fortsetzen, ⌃⌥⌘P
- [ ] Stimme DE/EN: pausieren, fortsetzen, „vergiss alles, was du gesehen hast“ (auch im Dauerzuhören)
- [ ] „Woran hab ich gerade gearbeitet?“ antwortet mit Blasen-Hinweis; mit „Alles lokal“ sieht Cloud-Jarvis die Einträge nicht
- [ ] Eintrag löschen; „Forget everything“ leert Protokoll und Bildschirm-Vorschläge, bestätigtes Gedächtnis bleibt
- [ ] Chat-Aufbewahrung 7 Tage: fragt erst, löscht alte Home-Chats
- [ ] Nach `computer_screen_text` auf Claude Code: Sitzungsdatei enthält nur den Hinweis, Chat lässt sich fortsetzen
