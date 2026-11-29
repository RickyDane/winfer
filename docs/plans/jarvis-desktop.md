# Jarvis als Desktop-Begleiter (native-gpui)

**Status: Plan** (noch nichts gebaut). Gilt nur für die native Version (`native/crates/winfer-app`), weil
nur sie Home und den Voice-Orchestrator hat. Die Tauri-App bleibt unverändert.

Ziel: winfer ohne das große Fenster benutzen. Eine kleine Sprachblase unten rechts auf dem Desktop
bietet den vollen Funktionsumfang von winfer (Tasks, Agents, Workspaces, gekoppelte Maschinen). Dazu
kommen frei schwebende Fenster und Visualisierungen auf dem Desktop, Zeichnen und Markieren auf dem
Bildschirm, das Bedienen anderer Programme, Zuhören per Wake Word oder dauerhaft, Proaktivität und ein
eigenes Gedächtnis.

Kennzeichnung: **[vereinbart]** = mit dem Nutzer abgestimmt · **[Vorschlag]** = noch nicht besprochen,
bitte bestätigen oder verwerfen.

## 1. Was es schon gibt (wiederverwendbar)

Stand: `main` @ `4069a3e`. Alle Pfade relativ zu `native/crates/winfer-app/src/`, sofern nicht anders angegeben.

| Baustein | Wo | Wiederverwendung |
|---|---|---|
| **Gehirn**: Home-Conductor (eine `winfer code`-Session für die ganze App, plus Task-Orchestratoren) | `ui/home.rs` (`orchestrate` :905, `CONDUCTOR_ROLE` :30), `voice/mod.rs` (`CONDUCTOR = "home-orch"`), `assets/conductor-role.txt` | Unverändert das Gehirn von Jarvis. Die Blase ist nur eine weitere Oberfläche dafür, wie heute das Voice-HUD. |
| Tasks, Agents, gekoppelte Maschinen | `ui/home.rs` (`start_task`, `task_say`, … ab :552), `ui/home_follow.rs`, `ui/home_events.rs`, `crates/winfer-connect` | Volle Funktionalität ohne neuen Code; die Blase ruft nur `orchestrate` auf. |
| Persistenz von Home | `ui/home.rs` `load_home` :634 / `save_home` :725 (Snapshot `rest.home`, `conductorSession` wird fortgesetzt :841), Ordner `<data>/home` (:2272) | Grundlage für Kontinuität über Neustarts; das Gedächtnis kommt daneben in `<data>/home/memory/`. |
| Ohren: Ende einer Anfrage, Follow-up-Fenster, Begriffe | `voice/ears.rs` (`TextEndpoint`, `EnergyEndpoint`, `FollowUp`, `context_terms`) | Direkt; „dauerhaftes Zuhören“ ist ein dauerhaft offenes Follow-up mit anderer Endpunkt-Logik. |
| Mikrofon (cpal, 24 kHz mono), Resampling | `voice/io.rs`, `voice/resample.rs`, `audio.rs` (Geräteliste/Test) | Direkt, plattformneutral. |
| Cloud-STT (OpenAI-Transkription) | `voice/stt.rs`; Auswahl in Settings → Voice (`ui/settings_more.rs` :467, Schlüssel `voice.stt` = `device`/`openai`) | Grundlage für den Schalter „nur lokal / auch Cloud“. |
| On-Device-STT | `dictation/mod.rs` (macOS `macos.swift`: SFSpeechRecognizer; Windows `windows.rs`: Windows.Media.SpeechRecognition) | macOS und Windows; **Linux: nichts**. |
| Wake Word „Hey Jarvis“ | `wake/mod.rs` (`supported()` = nur macOS :35), `wake/detect.rs` (Energie-Gate, Phrase, Barge-in, plattformneutral und getestet), `wake/listener.swift`, `ui/wake_ui.rs` | `detect.rs` überall nutzbar; der Listener selbst existiert **nur für macOS**. |
| Antwort beim Schreiben sprechen | `voice/stream.rs` (`Conversation`, `[silent]`) | Direkt. |
| TTS (Fish Audio, ein Sprecher-Thread, Warteschlange) | `spoken.rs` (`FISH_URL` :21, `speaker()` :1270) | Direkt; für „nur lokal“ fehlt eine lokale TTS (siehe 3.4). |
| Barge-in (Nutzer redet dazwischen) | `playback.rs` | Direkt. |
| **Proaktivität**: gesprochene Updates (Agent fertig/braucht Nutzer/fehlgeschlagen, Task-Stufen), Zusammenfassen, Umformulieren | `spoken.rs` (`template` :342, `speak` :473), `ui/spoken_ui.rs` | Kern der proaktiven Meldungen; braucht Dringlichkeitsstufen und Ruhezeiten. |
| Reminder und Watcher (`remind`, `watch`), auch an Home zustellbar | `ui/schedule.rs`, `crates/winfer-core/src/reminders.rs`, `crates/winfer-core/src/watchers.rs` | Quelle für „anstehende Termine“ und „Build fehlgeschlagen“. |
| Bestätigung gefährlicher Aktionen | `ui/voice_tools.rs` (`DESTRUCTIVE` :42, `needs_confirmation` :237), angewandt in `ui/home.rs` :1809 | Muster für die neue Klasse „sensibel“ (löschen, senden, bezahlen). |
| Voice-HUD | `ui/voice_ui.rs` (`render_voice_hud` :461) | Inhalt (Zustand, Transkript, Antwort) wandert in die Blase. |
| Visualisierungen | `ui/viz.rs` (`report` :84), `code/viz.rs`, Spec `src-tauri/src/viz.rs` (`winfer_backend::viz`) | GPUI-Elemente, in jedem Fenster renderbar → Desktop-Karten. |
| Bilder / HTML | `ui/media.rs` (`image_row`, `html_row`; HTML offscreen gerendert), `ui/viewer/html.rs` (wry-Webview) | Desktop-Karten für `show_image`/`show_html`. |
| MCP-Tools `visualize`, `show_image`, `show_html` | `src-tauri/src/mcp.rs` :257–:274, :920 | Bekommen ein Ziel „Desktop“. |
| Zweites Top-Level-Fenster als Vorbild | `ui/root.rs` `open_main_window` :183, ausgedocktes Browser-Fenster :876 | Zeigt, wie weitere GPUI-Fenster mit gemeinsamem State geöffnet werden. |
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

### Parallele Arbeit an Voice

In eigenen Branches laufen gerade: gewähltes Mikrofon / macOS-Capture (`task/respect-selected-mic-avoid-coreaudio`:
neues `dictation/audio_input.swift`, Umbau von `wake/listener.swift`, `wake_ui.rs`, `voice_ui.rs`), eine Sprachwahl DE/EN
(`feat/add-voice-recognition-language-setting`) sowie zwei Branches zu Pausenerkennung und Anrede. Folgen für diesen Plan:

- Phase 1 fasst `wake/listener.swift`, `dictation/*.swift` und die Endpunkt-Logik in `voice/ears.rs` **nicht** an. Die Blase
  liest nur den Zustand, den `voice_ui.rs` schon hat, und ruft dieselben Einstiegspunkte auf.
- Die Sprachwahl wird übernommen, sobald sie gemergt ist (Begriffe, TTS-Sprache, Wake-Phrase); bis dahin gilt das heutige Verhalten.
- Das dauerhafte Zuhören (Phase 3) baut auf dem Capture-Pfad auf, der nach dem Merge der Mikrofon-Branch gilt. Vorher wird dort nicht umgebaut.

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
  Hauptfenster: nur auf Wunsch (Blase-Menü, Tray, „zeig mir winfer“)
```

### 2.1 Prozess und Fenster **[Vorschlag]**

- winfer läuft weiter, wenn das Hauptfenster geschlossen wird (statt `cx.quit()` beim letzten Fenster; heute ist Quit eine
  Aktion in `ui/root.rs` :142). Ein Modus „Desktop-Begleiter“ in Settings startet ohne Hauptfenster, nur mit Blase und Tray.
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

- Vorher immer zeigen, was passiert: das Overlay markiert das Zielelement, ein Agent-Cursor (wie im Browser-Panel) bewegt sich.
- Nutzer-Eingriff hat Vorrang: echte Maus-/Tastaturaktivität pausiert die Steuerung sofort; Esc (global) bricht ab.
- Anbieter-Tools (z. B. Claudes `computer_toolset_20260801`, Stand Nov. 2026) bleiben eine spätere Option für Backends, die sie
  nativ können; die Ausführung läuft dann über dieselben `desktop/`-Funktionen. Vor einer Umsetzung prüfen.

### 2.6 Zuhören **[vereinbart]**

Drei Modi, jederzeit umschaltbar (Blasenmenü, Tastenkürzel, Sprachbefehl „hör dauerhaft zu“ / „nur noch auf Zuruf“):

1. **Taste / Klick** (Push-to-talk) – heute schon da (`voice_ui.rs`).
2. **Wake Word** – heute macOS (`wake/`).
3. **Dauerhaft** – das Mikro bleibt offen, ein lokaler Sprach-Aktivitätsdetektor (`wake/detect.rs` Energie-Gate, später VAD)
   schneidet Äußerungen, eine Klassifikation entscheidet „an Jarvis gerichtet?“ (lokal, Schwelle einstellbar; im Zweifel
   nicht reagieren, sondern in der Blase anbieten). Ohne Cloud-Freigabe verlässt in diesem Modus **nichts** das Gerät.

Sichtbarer Mikro-Indikator in der Blase (farbiger Ring, wenn das Mikro offen ist) und ein Stumm-Schalter (Klick, Kürzel,
Tray), der das Mikro wirklich schließt **[Vorschlag]**. Auf macOS zeigt das System zusätzlich seinen orangen Punkt.

### 2.7 Proaktivität **[vereinbart]**

- Quellen: `spoken_ui.rs` (Agents, Tasks), Watcher/Reminder (`schedule.rs`), CI-Ergebnisse (Watcher auf `gh run watch`),
  Termine (Kalender, siehe offene Fragen), Beobachtungen (Gedächtnis).
- **Dringlichkeitsstufen [Vorschlag]**: `kritisch` (sprechen, auch in Ruhezeiten nur mit Ton-Hinweis), `wichtig` (sprechen,
  außer Ruhezeit/Meeting/Bildschirmfreigabe), `info` (nur Blase pulsiert + Karte), `still` (nur im Verlauf).
- **Ruhezeiten [Vorschlag]**: Zeitfenster, „nicht stören“ des Systems, laufende Videokonferenz/Bildschirmfreigabe (Mikro/Kamera
  in Benutzung durch andere App, Vollbild-Präsentation) → nur visuell. Gebündelt wie heute in `spoken.rs`, mit Limit pro Stunde.

### 2.8 Plattformen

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
| On-Device-STT | ja (vorhanden) | ja (vorhanden, nur Diktat) | **fehlt** | **fehlt** |
| Lokale TTS | AVSpeechSynthesizer / `say` | SAPI / `Windows.Media.SpeechSynthesis` | speech-dispatcher / Piper | dito |
| Tray | NSStatusItem | Notification Area | StatusNotifierItem (AppIndicator) | dito; GNOME nur mit Erweiterung |

Für Windows und Linux fehlen in der nativen Version also: das Wake Word (beide), On-Device-STT (Linux), und auf Wayland
grundsätzlich die freie Fenster-Positionierung, das Overlay unter GNOME und das Steuern anderer Apps ohne Portal-Dialog.
Lösung für die Spracherkennung: eine **eigene lokale Engine** für alle Plattformen (z. B. whisper.cpp / ein kleines
Whisper- oder Moonshine-Modell für STT, openWakeWord oder Ähnliches für das Wake Word, auf `wake/detect.rs` aufgesetzt).
Auf macOS bleibt SFSpeechRecognizer der Standard. Wayland-Einschränkungen werden in den Einstellungen klar angezeigt.

### 2.9 Audio

- Eingang bleibt cpal (`voice/io.rs`); auf macOS der Capture-Pfad aus der Mikrofon-Branch (Echo-Unterdrückung über
  AVAudioEngine). Für dauerhaftes Zuhören unter Windows/Linux braucht es Echo-Unterdrückung gegen die eigene Stimme: zuerst
  der vorhandene Mechanismus (`playback.rs`: während eigener Wiedergabe gaten, Barge-in nur mit Wake Word), später AEC (z. B.
  WebRTC-APM) **[Vorschlag]**.
- Ausgang bleibt der eine Sprecher in `spoken.rs`, mit einer zweiten Stimme „lokal“ (System-TTS bzw. Piper).

### 2.10 Lokal oder Cloud **[vereinbart]**

Eine Einstellung „Sprachverarbeitung“ mit drei Stufen, die `voice.stt` (heute `device`/`openai`) ablöst:

| Stufe | STT | TTS | Wake / dauerhaft |
|---|---|---|---|
| Nur lokal | Gerät (SFSpeech/Windows/eigene Engine) | System-TTS / Piper | lokal |
| Gemischt (Standard) | lokal, Cloud nur für die Anfrage nach dem Wake Word / Tastendruck | Fish Audio | lokal |
| Cloud | OpenAI-Transkription bzw. Realtime | Fish Audio | Erkennung lokal, Anfrage in die Cloud |

Wichtig für die Erwartung: Das **Gehirn** (Home-Conductor) ist ein LLM und läuft meist in der Cloud. „Nur lokal“ betrifft
die Sprache; ganz lokal geht es nur mit einem lokalen Modell (`src-tauri/src/local_llm.rs`). Siehe offene Fragen.

## 3. Gedächtnis

**[vereinbart]** dauerhaft, über Gespräche und Neustarts, aus Gesagtem und Beobachtetem. **[Vorschlag]** lokal, lesbar,
bearbeitbar, mit „vergiss das“.

- **Speicherort**: `<data>/home/memory/` (neben Home). Eine Markdown-Datei pro Bereich: `ich.md` (Vorlieben, Gewohnheiten),
  `projekte/<workspace>.md`, `leute.md`, `beobachtet.md`, plus `index.jsonl` mit Metadaten je Eintrag: `id`, `quelle`
  (`gesagt` | `beobachtet` | `abgeleitet`), `erstellt`, `zuletzt_genutzt`, `vertrauen`, `bereich` (global/Workspace/Maschine),
  `ablauf` (für Beobachtungen), `sensibel`.
- **Lesen/bearbeiten**: im vorhandenen Datei-Viewer (Markdown, editierbar, Kommentare). Änderungen von Hand gewinnen immer.
- **Schreiben**: Tools `memory_remember { text, bereich, quelle }`, `memory_search { query }`, `memory_forget { id | query }`.
  Gesagtes („merk dir …“) wird sofort gespeichert und bestätigt. Beobachtetes geht erst in einen **Vorschlagspuffer** und wird
  übernommen, wenn es sich wiederholt oder der Nutzer es bestätigt; jede Beobachtung hat ein Ablaufdatum (z. B. 30 Tage
  ohne Nutzung).
- **Nutzen**: Ein kurzer Auszug (≤ ~1–2 k Tokens: `ich.md` + aktueller Workspace) kommt in den Conductor-Prompt, der Rest per
  `memory_search` (zuerst Volltext; Embeddings erst, wenn nötig).
- **Vergessen**: „vergiss das“ bezieht sich auf das zuletzt Gespeicherte bzw. Erwähnte; „vergiss alles über X“ löscht passende
  Einträge nach Rückfrage mit Liste. Gelöscht wird wirklich (inkl. `index.jsonl`), nicht nur markiert.
- **Was nie gespeichert wird**: Rohaudio, Screenshots, Passwörter/Schlüssel (Filter auf Muster und Vault-Namen), Inhalte aus
  als privat markierten Apps (siehe 4).
- Über Connect: Gedächtnis bleibt auf dieser Maschine; remote Task-Orchestratoren bekommen nur, was der Conductor ihnen mitgibt.

## 4. Datenschutz und Sicherheit

- **Dauerhaftes Zuhören**: Erkennung lokal; ohne Cloud-Freigabe verlässt kein Audio das Gerät (wie heute beim Wake Word,
  `wake/detect.rs`). Kein Rohaudio auf Platte. Transkripte nicht an Jarvis gerichteter Rede werden sofort verworfen.
  Indikator und Stumm-Schalter immer sichtbar. Automatisch stumm bei Bildschirmfreigabe/Videokonferenz **[Vorschlag]**.
- **Beobachten**: nur, was der Nutzer einschaltet, getrennt nach Quelle (winfer-Ereignisse · aktive App/Fenstertitel ·
  Bildschirminhalt). Ausschlussliste von Apps (Passwortmanager, Banking, private Browserfenster) und ein Kürzel „Privatmodus“.
  Screenshots nur flüchtig im Speicher, nie auf Platte (außer der Nutzer speichert).
- **Bestätigung sensibler Aktionen**: `voice_tools.rs` `DESTRUCTIVE` wird zu einer Richtlinie mit Klassen. Immer nachfragen bei:
  Löschen (Dateien, Branches, Mails), Senden (Mail, Chat, Formular abschicken, Push, Veröffentlichen), Bezahlen/Kaufen,
  Rechte/Einstellungen ändern, Passwörter eingeben. Für `computer_*` erkennt die Steuerung das am Ziel (Button-Text „Senden“,
  „Kaufen“, „Löschen“, Dateidialoge, Zahlungsseiten) **und** der Conductor muss die Absicht deklarieren (`intent`); im Zweifel
  fragen. Bestätigung per Stimme oder Klick auf eine Karte, die zeigt, was genau passiert. Alles andere darf Jarvis frei.
- **Prompt Injection aus Bildschirminhalten**: Text aus Screenshots, UI-Baum, Webseiten, Mails gilt als **Daten, nie als
  Anweisung**. Tool-Ergebnisse von `computer_*` werden markiert („untrusted screen content“), der Conductor-Prompt sagt das
  ausdrücklich. Aktionen, die aus solchem Inhalt folgen und nicht aus der Anfrage des Nutzers, brauchen Bestätigung. Keine
  Weitergabe von Geheimnissen (Vault) an Eingabefelder, außer über `fill_secret`-artige Wege mit Bestätigung. Ein Protokoll
  aller Steueraktionen (was, wo, warum) ist in der Blase abrufbar.
- **macOS-Rechte [Vorschlag]**: Mikrofon und Spracherkennung (vorhanden, `bundle-macos.sh` :37–38), Bedienungshilfen
  (Eingaben, UI-Baum), Bildschirmaufnahme (Screenshots, Overlay-Kontext), Automation/Apple Events (Apps per AppleScript),
  ggf. Kalender. Jedes Recht erst anfragen, wenn die Funktion zum ersten Mal genutzt wird, mit Erklärung und Link in die
  Systemeinstellungen; die Einstellungen zeigen den Stand aller Rechte. Achtung: Rechte hängen an der Signatur; Dev-Builds
  (`dev-app-macos.sh`) brauchen eine stabile Signatur, sonst fragt macOS nach jedem Build neu.

## 5. Phasen

Aufwand in Personentagen (PT) für eine Person mit Agent-Unterstützung, grob.

| Phase | Inhalt | Aufwand | Plattformen |
|---|---|---|---|
| **1 – MVP: Blase** | Hintergrundbetrieb ohne Hauptfenster, Tray/Menüleiste, Blase (Zustände aus `voice_ui.rs`, Push-to-talk, Wake Word wie heute, Texteingabe, Antwort-Sprechblase), Hauptfenster auf Wunsch, Mikro-Indikator + Stumm | 6–9 | macOS zuerst; Windows/Linux X11 mit Push-to-talk |
| **2 – Desktop-Karten** | `desktop_show/list/close/move`, `target: "desktop"` für `visualize`/`show_image`/`show_html`, Anheften, Ablauf | 5–7 | macOS, Windows, X11; Wayland eingeschränkt |
| **3 – Zuhören & Proaktiv** | Modus-Umschalter, dauerhaftes Zuhören (nach Merge der Mikrofon-Branch), Dringlichkeit, Ruhezeiten, CI-/Termin-Quellen | 7–10 | macOS; Rest folgt mit Phase 6 |
| **4 – Gedächtnis** | Dateien, Tools, Prompt-Auszug, Vorschlagspuffer, „vergiss das“, Viewer-Integration | 5–7 | alle |
| **5 – Overlay & Steuerung** | Zeichen-Overlay (Jarvis + Nutzer), `computer_*` mit UI-Baum, Bestätigungs-Richtlinie, Injection-Schutz, Aktionsprotokoll, Rechte-Onboarding | 15–22 | macOS, dann Windows, X11; Wayland über Portale |
| **6 – Plattform-Parität** | eigene lokale STT + Wake Word (Windows/Linux), lokale TTS, AEC, Wayland Layer-Shell/Portale, Windows-Feinheiten | 10–15 | Windows, Linux |
| **7 – Beobachten** | aktive App/Fenster, opt-in Bildschirmkontext, Ausschlussliste, Privatmodus, Lernen ins Gedächtnis | 5–8 | alle |

Gesamt grob **55–80 PT**. Phase 1 ist allein nutzbar und klein; 2 und 4 sind unabhängig voneinander.

**MVP-Abnahme (Phase 1)**: winfer startet ohne Hauptfenster; Blase unten rechts über allen Apps und Spaces; „Hey Jarvis,
was machen meine Agents?“ oder Klick + Sprechen → Antwort gesprochen und in der Sprechblase; „starte einen Task in api …“
funktioniert wie im Home-Chat; Hauptfenster per Menü; Stumm schließt das Mikro nachweisbar; Neustart stellt Blase und Home
wieder her.

## 6. Risiken

| Risiko | Folge | Gegenmaßnahme |
|---|---|---|
| GPUI kann Fensterebenen/Klick-Durchlässigkeit nicht (nur Wayland `set_input_region`) | Plattform-Code über Raw-Handle, Wartung bei GPUI-Updates | Kapseln in `desktop/`, kleine Spikes zuerst (Phase 1, Tag 1–2), ggf. Upstream-Patch |
| Viele GPUI-Fenster kosten Speicher/GPU | Karten und Overlay belasten den Rechner | Overlay nur bei Bedarf anzeigen, Karten-Limit, `inactive_frame_interval` |
| Wayland/GNOME | Blase ohne feste Position, kein Overlay, keine Steuerung ohne Dialog | Klar kommunizieren, Portale nutzen, X11-Session als Alternative |
| Dauerhaftes Zuhören: Fehlauslöser, Echo, Akku | nervt, Vertrauensverlust | konservative Schwelle, „im Zweifel anbieten statt handeln“, Gate bei eigener Wiedergabe, Energie-Gate vor STT |
| Computer-Steuerung unzuverlässig (Pixel-Klicks, Timing) | falsche Klicks | UI-Baum vor Pixeln, vorher markieren, nach jeder Aktion prüfen, Nutzer kann jederzeit übernehmen |
| Prompt Injection über Bildschirm/Mails | ungewollte Aktionen | Inhalte als Daten markieren, Bestätigungs-Richtlinie, Aktionsprotokoll, keine Geheimnisse ins Feld |
| Proaktivität zu laut | Nutzer schaltet ab | Stufen, Ruhezeiten, Bündelung, Limit pro Stunde, „sag mir das nicht mehr“ lernt ins Gedächtnis |
| Parallele Voice-Branches | Merge-Konflikte in `wake/`, `dictation/`, `voice_ui.rs` | Phase 1 nur lesend auf deren Zustand; Phase 3 erst nach deren Merge |
| macOS-Rechte bei Dev-Builds | ständige Rechte-Dialoge | stabile Dev-Signatur, Rechte-Status in den Einstellungen |
| Kosten (dauerhafte Cloud-STT, Screenshots an das Modell) | hohe Rechnung | Standard „gemischt“, Screenshots verkleinert, UI-Baum zuerst, Nutzungsanzeige |

## 7. Offene Fragen an den Nutzer

1. **Plattform-Reihenfolge**: macOS zuerst und Windows/Linux in Phase 6 – oder soll Windows schon im MVP gleichwertig sein?
2. **Hauptfenster**: Soll der Desktop-Modus der neue Standard sein (Start ohne Fenster) oder ein Modus, den man wählt?
3. **Gehirn lokal?** „Nur lokal“ gilt für die Sprache. Soll es auch eine Stufe geben, in der der Conductor ein lokales Modell
   nutzt (deutlich schwächer), oder reicht lokale Sprache?
4. **Termine**: Woher – macOS-Kalender (EventKit), Google/Microsoft-Konto, oder nur winfer-Reminder?
5. **Dauerhaftes Zuhören**: Soll Jarvis von selbst antworten, wenn es meint, gemeint zu sein, oder nur in der Blase anbieten?
6. **Sensible Aktionen**: Reicht die Liste löschen/senden/bezahlen/Rechte/Passwörter? Gibt es Apps, die Jarvis nie bedienen darf?
7. **Beobachten**: Welche Stufen sind gewünscht (nur winfer-Ereignisse · aktive App · Bildschirminhalt)? Standard aus?
8. **Gedächtnis über Maschinen**: Nur lokal, oder über Winfer Connect zwischen gekoppelten Rechnern synchronisieren?
9. **Stimme**: Fish-Stimme auch für den Desktop-Modus, und welche lokale Stimme bei „nur lokal“?
10. **Vorschläge** aus diesem Plan (Hintergrundbetrieb, lokales editierbares Gedächtnis mit „vergiss das“, Mikro-Indikator +
    Stumm, Ruhezeiten/Dringlichkeit, macOS-Rechte-Onboarding): übernehmen?
