# Lizenzprüfung: Lokale TTS für Jarvis

**Bezug:** [`docs/plans/jarvis-desktop.md`](jarvis-desktop.md) (Abschnitte 2.9 und 2.10)  
**Stand:** 29. November 2026  
**Vorgabe:** Kein GPL-Code im App-Bundle; bevorzugt `sherpa-onnx` (Apache-2.0) mit Piper-VITS-Stimmen (DE + EN), deren Lizenzen eine Weitergabe erlauben oder die bei Bedarf nachgeladen werden.

---

## Kurzfazit & Empfehlung

1. **Engine (`sherpa-onnx` v2.0.3, Apache-2.0): GPL-Problem gelöst.** Mit Release **2.0.0** (PR [#4055](https://github.com/k2-fsa/sherpa-onnx/pull/4055), Issue [#3731](https://github.com/k2-fsa/sherpa-onnx/issues/3731)) hat `sherpa-onnx` sowohl `espeak-ng` als auch `piper-phonemize` **vollständig entfernt**. Die Runtime ist ab v2.0+ rein **Apache-2.0** und GPL-frei.
2. **Phonemizer ohne GPL:** `sherpa-onnx` v2.0+ unterstützt eingebaute `lexicon.txt`-Dateien sowie externe Vor-Phonemisierung (`tokens` / `phoneme_codepoints` in `SherpaOnnxGenerationConfig`). Für EN liefert `sherpa-onnx` bereits `lexicon-en-us.txt`; für DE wird ein MIT-Lexikon (z. B. aus [`open-dict-data/ipa-dict`](https://github.com/open-dict-data/ipa-dict)) plus ein einfacher regelbasierter G2P-Fallback für unbekannte Wörter (OOV) benötigt.
3. **Rust-Anbindung:** Offizielles Crate [`sherpa-onnx`](https://crates.io/crates/sherpa-onnx) (`2.0.3`, Apache-2.0) mit Feature `shared` nutzen (`sherpa-rs` ist deprecated).
4. **Empfohlene Stimmen (saubere Lizenzkette, ohne Lessac/Ryan-Abstammung):**
   - **Deutsch:** `de_DE-thorsten-medium` (**100 % CC0**, inkl. Basis-Modell `nl_BE-rdh-medium`, 60,3 MB fp32 / 20,0 MB int8). *Nicht* `thorsten-high` (feingetunt von `lessac`!) und *nicht* `thorsten-low` (feingetunt von `ryan`!).
   - **Englisch:** `en_US-ljspeech-medium` (**Public Domain**, *from scratch*, 60,6 MB fp32 / 20,1 MB int8) – oder als männliche Stimme `en_US-joe-medium` (**100 % CC0**, inkl. Basis-Modell `rdh`, 60,3 MB). *Nicht* `lessac` und *nicht* `libritts_r-medium` (feingetunt von `lessac`!).
5. **Auslieferung: Download on Demand.** Nur die `sherpa-onnx`-Runtime (~15–25 MB) im App-Bundle mitliefern (oder erst bei Bedarf laden), die Sprachmodelle + Lexika (~45–135 MB für DE + EN) erst beim Aktivieren der Stufen *„Nur Sprache lokal“* / *„Alles lokal“* mit Fortschrittsanzeige und SHA-256-Prüfung in `<data>/tts/` herunterladen.

---

## Umsetzung (Phase 8a, `native/crates/winfer-app/src/local_voice/`)

Wo die Umsetzung von der Prüfung unten abweicht, gilt dieser Abschnitt.

- **Engine:** `sherpa-onnx` `=2.0.3`, **statisch** gelinkt (Standard-Feature des Crates; nichts zusätzlich ins Bundle zu legen),
  hinter dem Cargo-Feature `local-tts` (Standard an, nur unter macOS). Release-Binary arm64: 60,4 → 78,5 MB (+18,1 MB).
- **Kein GPL-Code geprüft:** `cargo tree` ohne `espeak`/`piper-phonemize` (das `piper` im Baum ist das Pipe-Crate von
  smol), `nm` auf dem Release-Binary ohne `espeak_*`-Symbole; die einzige Erwähnung von `espeak-ng` ist eine
  Deprecation-Meldung von sherpa-onnx.
- **Stimmen:** direkt aus `rhasspy/piper-voices` (fp32, Revision fest), **nicht** die `tts-models`-Archive von
  sherpa-onnx: Diese enthalten `espeak-ng-data` (GPL), und ihr `thorsten-medium` ist laut MODEL_CARD noch das alte, von
  `lessac` feingetunte. sherpa-onnx braucht Metadaten im ONNX; winfer hängt sie nach der Hash-Prüfung an und erzeugt
  `tokens.txt` aus der `.onnx.json`.
- **Aussprache:** eigenes Frontend (`phonemes.rs`, `numbers.rs`), Phoneme gehen als Codepoints an sherpa-onnx.
  DE: `ipa-dict` (MIT), EN: **CMUdict** (BSD) statt `lexicon-en-us.txt`, dessen Kopf `en_list` als Quelle nennt (so
  heißt eine Wörterbuchdatei von espeak-ng). Zusammengesetzte Wörter, Zahlen, Abkürzungen und unbekannte Wörter per
  Regeln.
- **Ablage:** `<data>/voices/<stimme>/` mit `LICENSE.txt`; Download aus *Settings → Voice*, URLs und SHA-256 in
  `voices.rs`. DE ca. 94 MB, EN ca. 67 MB.
- **Offen:** Das Build-Skript von `sherpa-onnx-sys` lädt die vorkompilierten Bibliotheken ohne Hash-Prüfung von GitHub
  (`SHERPA_ONNX_ARCHIVE_DIR` erlaubt ein selbst geprüftes Archiv). Dem App-Bundle fehlen noch die Lizenzhinweise der
  statisch gelinkten Bibliotheken (sherpa-onnx, ONNX Runtime, Kaldi-Teile, OpenFst, KissFFT, SentencePiece, utf8proc).
- **Erledigt (Phase 8b):** `native/scripts/sherpa-onnx.sh` prüft das Archiv gegen den fest eingetragenen SHA-256 (bricht bei
  Abweichung ab) und linkt über `SHERPA_ONNX_LIB_DIR`; `bundle-macos.sh` legt `native/ThirdPartyNotices.txt` nach
  `Contents/Resources/`. Bei einem Versionswechsel Hashes und Hinweise mitziehen.

---

## 1. `sherpa-onnx`, `espeak-ng` und GPL-freie Phonemizer

| Komponente | Lizenz | Status in `sherpa-onnx` v2.0+ (Nov. 2026) |
|---|---|---|
| [`k2-fsa/sherpa-onnx`](https://github.com/k2-fsa/sherpa-onnx) (aktuell [v2.0.3](https://github.com/k2-fsa/sherpa-onnx/releases/tag/v2.0.3), 22.11.2026) | **Apache-2.0** | Vollständig GPL-frei |
| [`espeak-ng`](https://github.com/espeak-ng/espeak-ng) (C-Bibliothek **und** `espeak-ng-data`) | **GPL-3.0-or-later** | **Entfernt** in v2.0.0 ([PR #4055](https://github.com/k2-fsa/sherpa-onnx/pull/4055)) |
| `piper-phonemize` / [`OHF-Voice/piper1-gpl`](https://github.com/OHF-Voice/piper1-gpl) | Wrapper MIT, linkt GPL-3 (`espeak-ng`); `piper1-gpl` ist **GPL-3.0-or-later** | **Entfernt** aus `sherpa-onnx`; nur noch optional extern |

### Details zur `espeak-ng`-Entfernung
- Bis `sherpa-onnx` v1.x wurde `espeak-ng` (über `piper-phonemize`) statisch in `sherpa-onnx` gelinkt. Da sowohl der `espeak-ng`-Code als auch die zugehörigen Daten (`espeak-ng-data`: Wörterbücher, Phonemtabellen, Intonationsregeln) unter **GPL-3.0-or-later** stehen, war ein solches Bundle mit geschlossener oder rein permissiver Software nicht vereinbar.
- Mit [Issue #3731](https://github.com/k2-fsa/sherpa-onnx/issues/3731) und [PR #4055](https://github.com/k2-fsa/sherpa-onnx/pull/4055) wurden `espeak-ng` und `piper-phonemize` komplett entfernt. Das Feld `data_dir` in den TTS-Konfigurationen ist deprecated und wird ignoriert.

### GPL-freie Phonemizer-Optionen für Piper-VITS
1. **Eingebaute `lexicon.txt` in `sherpa-onnx` v2.0+:** Format `wort || p1 p2 ...`. Für Englisch stellt `sherpa-onnx` bereits `lexicon-en-us.txt` (6,0 MB) im [`tts-models`-Release](https://github.com/k2-fsa/sherpa-onnx/releases/tag/tts-models) bereit. Für Deutsch lässt sich eine `lexicon-de.txt` aus [`open-dict-data/ipa-dict`](https://github.com/open-dict-data/ipa-dict) (**MIT-Lizenz**, basierend auf Wiktionary/DWDS/FreeDict) erzeugen.
2. **Externes GPL-freies Frontend in Rust:** `SherpaOnnxGenerationConfig` akzeptiert in v2.0+ direkt vorab berechnete `tokens` oder `phoneme_codepoints`. Damit können wir eine kleine Rust-Pipeline (Lexikon-Lookup + regelbasierter G2P-Fallback für deutsche Komposita, Zahlen, Abkürzungen und englische OOV-Wörter) vorschalten, sodass unbekannte Wörter nicht verschluckt werden.
3. **Alternative TTS-Modelle ohne eSpeak:**
   - **Kokoro-82M** (Apache-2.0): sehr gute Qualität, nutzt für EN `misaki` (MIT), aber **offiziell kein Deutsch** (nur Community-Finetunes) und als Multi-Lang-Paket ~334–348 MB groß.
   - **Matcha-TTS** (`matcha-icefall-en_US-ljspeech`, ~73 MB) und **KittenTTS**: ebenfalls ohne offizielles Deutsch.
   - Fazit: Für DE + EN bleibt **Piper-VITS auf `sherpa-onnx` v2.0+** die beste Option.

### Praxis anderer kommerzieller / geschlossener Apps
- **Sauberer Weg (empfohlen):** Permissives Aussprache-Lexikon (MIT/BSD) + eigener G2P-Fallback (regel- oder WFST-basiert) vor `sherpa-onnx` v2.0+ bzw. ONNX Runtime; kein `espeak-ng` im Produkt.
- **Prozess-Isolation (Grauzone, für winfer nicht empfohlen):** Manche Apps rufen eine separate, vom Nutzer austauschbare `espeak-ng`- oder `piper`-CLI über `stdin`/`stdout` auf („mere aggregation“). Rechtlich je nach Auslegung umstritten und verstößt gegen die Vorgabe, kein GPL-Binary mitzuliefern.

---

## 2. Rust-Bindings für `sherpa-onnx`

| Crate | Status | Version / Datum | Lizenz | Plattformen |
|---|---|---|---|---|
| [`sherpa-onnx`](https://crates.io/crates/sherpa-onnx) (offiziell, im Repo [`k2-fsa/sherpa-onnx`](https://github.com/k2-fsa/sherpa-onnx/tree/master/sherpa-onnx/rust)) | **Aktiv gepflegt** (First-Party, ~971k Downloads) | `2.0.3` (22.11.2026) | Apache-2.0 | macOS (`arm64`, `x86_64`), Windows (`x86_64`, `aarch64`), Linux (`x86_64`, `aarch64`), iOS, Android |
| [`sherpa-rs`](https://crates.io/crates/sherpa-rs) ([`thewh1teagle/sherpa-rs`](https://github.com/thewh1teagle/sherpa-rs)) | **Deprecated** | `0.6.8` (05.10.2025) | MIT | veraltet, verweist auf offizielles `sherpa-onnx`-Crate |

- **Build & Linking:** Standardmäßig linkt `sherpa-onnx` statisch und lädt passende vorkompilierte `-lib`-Archive automatisch aus den GitHub Releases (über `SHERPA_ONNX_LIB_DIR` überschreibbar). Mit `default-features = false, features = ["shared"]` linkt es dynamisch, setzt rpaths (macOS/Linux) und kopiert `.dylib`/`.so`/`.dll` automatisch neben das Binary.
- **Größe der vorkompilierten v2.0.3-Archive (`.tar.bz2`):**
  - `shared-lib`: macOS arm64 **8,6 MB**, macOS x64 **9,8 MB**, macOS universal2 **18,4 MB**, Linux x64 **9,6 MB**, Windows x64 MD-Release **7,5 MB** (MinSizeRel **6,3 MB**).
  - `static-lib`: macOS arm64 **21,1 MB**, macOS x64 **20,6 MB**, Linux x64 **23,2 MB**, Windows x64 MT-Release **121,7 MB** (MD-Release **95,0 MB**).
  - Entpackt entspricht `shared` typischerweise **~15–25 MB** im App-Bundle (inkl. ONNX Runtime) und ist besonders unter Windows deutlich schlanker als `static`.

---

## 3. Stimmen-Lizenzprüfung (Deutsch & Englisch)

> **Wichtige Lizenzfalle (Fine-Tuning-Abstammung):** Bei [`rhasspy/piper-voices`](https://huggingface.co/rhasspy/piper-voices) gelten nicht nur die Datensatz-Lizenzen, sondern auch die Lizenz des Basis-Modells, von dem feingetunt wurde. Das alte US-Basismodell **`en_US-lessac`** basiert auf dem [Blizzard-2013-Korpus](https://www.cstr.ed.ac.uk/projects/blizzard/2013/lessac_blizzard2013/license.html) (**nur Forschung, nicht-kommerziell**), **`en_US-ryan`** auf **CC-BY-NC-SA 4.0**. Erst die neueren Piper-1.5-Stimmen (MRD+SDP) nutzen saubere Basismodelle: [`nl_BE-rdh-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/nl/nl_BE/rdh/medium/MODEL_CARD) (**CC0**, *from scratch*) und [`en_US-hifi_tts_92-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/hifi_tts_92/medium/MODEL_CARD) (**CC-BY 4.0**, *from scratch*).

| Stimme | Sprache | Größe (`.onnx`) | Datensatz-Lizenz | Basis / Training | Weitergabe erlaubt? |
|---|---|---|---|---|---|
| [`de_DE-thorsten-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/de/de_DE/thorsten/medium/MODEL_CARD) | DE | 60,3 MB *(int8: 20,0 MB)* | **CC0** ([Thorsten-Voice](https://github.com/thorstenMueller/Thorsten-Voice)) | Finetune von `rdh` (**CC0**, Piper 1.5) | **Ja (Empfehlung DE)** |
| [`de_DE-thorsten-high`](https://huggingface.co/rhasspy/piper-voices/raw/main/de/de_DE/thorsten/high/MODEL_CARD) | DE | 108,6 MB | CC0 | Finetune von **`en_US-lessac`** | **Nein** (Lessac-Risiko) |
| [`de_DE-thorsten-low`](https://huggingface.co/rhasspy/piper-voices/raw/main/de/de_DE/thorsten/low/MODEL_CARD) | DE | 60,2 MB | CC0 | Finetune von **`en_US-ryan`** (NC) | **Nein** (NC-Basis) |
| [`de_DE-kerstin-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/de/de_DE/kerstin/medium/MODEL_CARD) | DE | 60,3 MB | **CC0** (OHF) | Finetune von `hifi_tts_92` (**CC-BY 4.0**) | **Ja** (mit Attribution) |
| [`de_DE-mls-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/de/de_DE/mls/medium/MODEL_CARD) | DE (236 Spr.) | 73,4 MB | **CC-BY 4.0** (OpenSLR 94) | *Trained from scratch* | **Ja** (mit Attribution) |
| [`de_DE-pavoque-low`](https://huggingface.co/rhasspy/piper-voices/raw/main/de/de_DE/pavoque/low/MODEL_CARD) | DE | 60,2 MB | **CC-BY-NC-SA 4.0** | Finetune von `en_US-ryan` | **Nein** (NC-SA) |
| [`en_US-ljspeech-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/ljspeech/medium/MODEL_CARD) | EN (US, w) | 60,6 MB *(int8: 20,1 MB)* | **Public Domain** (LJ Speech) | *Trained from scratch* | **Ja (Empfehlung EN)** |
| [`en_US-joe-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/joe/medium/MODEL_CARD) | EN (US, m) | 60,3 MB | **CC0** (OHF) | Finetune von `rdh` (**CC0**, Piper 1.5) | **Ja (Alt. EN, m)** |
| [`en_US-mike-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/mike/medium/MODEL_CARD) | EN (US, m) | 60,3 MB | **CC0** (OHF) | Finetune von `rdh` (**CC0**, Piper 1.5) | **Ja** |
| [`en_US-kathleen-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/kathleen/medium/MODEL_CARD) | EN (US, w) | 60,3 MB | **CC0** (OHF) | Finetune von `hifi_tts_92` (**CC-BY 4.0**) | **Ja** (mit Attribution) |
| [`en_US-sam-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/sam/medium/MODEL_CARD) | EN (US) | 60,3 MB | **Apache-2.0** | Finetune von `rdh` (**CC0**, Piper 1.5) | **Ja** (mit Notice) |
| [`en_GB-cori-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_GB/cori/medium/MODEL_CARD) | EN (GB, w) | 60,3 MB | **CC-BY 4.0** (Hi-Fi TTS) | *Trained from scratch* (Piper 1.5) | **Ja** (mit Attribution) |
| [`en_US-libritts-high`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/libritts/high/MODEL_CARD) | EN (904 Spr.) | 130,3 MB | **CC-BY 4.0** (OpenSLR 60) | *Trained from scratch* | **Ja** (sehr groß) |
| [`en_US-libritts_r-medium`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/libritts_r/medium/MODEL_CARD) | EN (904 Spr.) | 74,9 MB | CC-BY 4.0 (OpenSLR 141) | Finetune von **`en_US-lessac`** | **Nein** (Lessac-Risiko) |
| [`en_US-lessac-*`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/lessac/medium/MODEL_CARD) | EN (US) | 60,3–108,6 MB | Blizzard 2013 (**nur Forschung**) | *Trained from scratch* | **Nein** |
| [`en_US-ryan-*`](https://huggingface.co/rhasspy/piper-voices/raw/main/en/en_US/ryan/medium/MODEL_CARD) | EN (US) | 60,2–115,2 MB | **CC-BY-NC-SA 4.0** | *from scratch* / `rdh` | **Nein** (NC-SA) |

> **Technischer Hinweis zu Piper-1.5-Stimmen (`de_DE-thorsten-medium`, `en_US-joe-medium`):** Deren `.onnx.json` enthält `vowel_clusters` (zusammengefasste Diphthong-Tokens). Beim Mapping von IPA-Phonemen auf `tokens.txt` im eigenen Frontend muss das berücksichtigt werden; bei `en_US-ljspeech-medium` (klassisches Piper-Format) entfällt das.

---

## 4. Größenabschätzung & Empfehlung: Bundle vs. Download on Demand

| Bestandteil | Größe (fp32) | Größe (int8) | Im App-Bundle? |
|---|---|---|---|
| `sherpa-onnx` v2.0.3 Runtime (`shared` + ONNX Runtime) | ~15–25 MB | ~15–25 MB | **Ja** (GPL-frei, Apache-2.0) |
| Aussprache-Lexika (EN `lexicon-en-us.txt` 6 MB + DE-Lexikon ~5–8 MB) | ~11–14 MB | ~11–14 MB | **On Demand** (mit Stimme) |
| Deutsche Stimme (`de_DE-thorsten-medium`) | 60,3 MB | 20,0 MB | **On Demand** |
| Englische Stimme (`en_US-ljspeech-medium` oder `en_US-joe-medium`) | 60,6 MB | 20,1 MB | **On Demand** |
| **Gesamt (Runtime + 2 Stimmen + Lexika)** | **~147–160 MB** | **~66–79 MB** | — |

### Empfehlung: **Download on Demand** für Stimmen & Lexika
- **Standardstufe ist „Gemischt“ (2.10)** mit Fish Audio – ein Großteil der Nutzer braucht die lokale TTS anfangs gar nicht. Ein um 120–140 MB größerer App-Download und entsprechend größere Auto-Updates belasten alle Nutzer unnötig.
- **Konkreter Ablauf:**
  1. Die App liefert nur die `sherpa-onnx`-v2.0+-Shared-Library (~15–25 MB) mit.
  2. Beim ersten Wechsel auf *„Nur Sprache lokal“* oder *„Alles lokal“* (oder über *Settings → Voice*) lädt winfer die gewählten Stimmen (`de_DE-thorsten-medium` + `en_US-ljspeech-medium` oder `en_US-joe-medium`) samt Lexika mit Fortschrittsanzeige und SHA-256-Prüfung nach `<data>/tts/` herunter (einmalig ~50–135 MB je nach `int8` vs. `fp32`).
  3. **Vor dem Bau kurz testen:** Hörvergleich `int8` (~20 MB/Stimme) vs. `fp32` (~60 MB/Stimme) und Prüfung der OOV-Aussprache deutscher Komposita/Fachbegriffe mit `ipa-dict` + G2P-Fallback.
