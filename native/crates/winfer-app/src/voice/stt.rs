//! OpenAI transcription, the optional speech-to-text (Settings → Voice → Think): a recorded request
//! as WAV to `/v1/audio/transcriptions`, primed with winfer's words. Only after the user started
//! a request (shortcut, wave button, wake phrase or the follow-up window); never the key in a log.

const URL: &str = "https://api.openai.com/v1/audio/transcriptions";
pub const MODEL: &str = "gpt-4o-mini-transcribe";

/// 16-bit mono PCM WAV of `samples` at `rate`.
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}

/// The multipart form: `fields`, then the audio as `file`.
fn form(boundary: &str, fields: &[(&str, &str)], audio: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(audio.len() + 512);
    for (name, value) in fields {
        out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"request.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    out.extend_from_slice(audio);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

/// The words to expect, as the transcription's prompt.
pub fn prompt(terms: &[String]) -> String {
    format!("winfer, coding agents. {}", terms.join(", ")).chars().take(800).collect()
}

/// The speech language setting as the transcription's `language`: none for "auto" and "system",
/// where the model tells German from English itself.
pub fn language_code(setting: &str) -> Option<&'static str> {
    match setting {
        "en-US" => Some("en"),
        "de-DE" => Some("de"),
        _ => None,
    }
}

/// The form's text fields.
fn fields<'a>(prompt: &'a str, language: Option<&'a str>) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![("model", MODEL), ("response_format", "json"), ("prompt", prompt)];
    fields.extend(language.map(|l| ("language", l)));
    fields
}

/// Transcribes `samples` (mono, `rate`) with `key`, in `language` (ISO 639-1) if given. Blocks.
pub fn transcribe(key: &str, samples: &[f32], rate: u32, terms: &[String], language: Option<&str>) -> Result<String, String> {
    let boundary = format!("winfer{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    let prompt = prompt(terms);
    let body = form(&boundary, &fields(&prompt, language), &wav(samples, rate));
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(30))).http_status_as_error(false).build().into();
    winfer_backend::net_lock::check(URL, "OpenAI transcription")?;
    let mut res = agent
        .post(URL)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send(&body[..])
        .map_err(|e| format!("couldn't reach OpenAI: {e}"))?;
    let status = res.status().as_u16();
    let json: serde_json::Value = res.body_mut().read_json().map_err(|e| format!("OpenAI's answer couldn't be read: {e}"))?;
    if status >= 400 {
        let msg = json["error"]["message"].as_str().unwrap_or("transcription failed").replace(key, "…");
        return Err(format!("OpenAI transcription: {msg}"));
    }
    Ok(json["text"].as_str().unwrap_or_default().trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_has_its_header_and_samples() {
        let w = wav(&[0.0, 1.0, -1.0], 24_000);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 24_000);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 6);
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes([w[46], w[47]]), i16::MAX);
    }

    #[test]
    fn the_form_carries_fields_and_the_file() {
        let body = String::from_utf8_lossy(&form("B", &[("model", MODEL)], b"AUDIO")).to_string();
        assert!(body.starts_with("--B\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngpt-4o-mini-transcribe\r\n"));
        assert!(body.contains("filename=\"request.wav\"\r\nContent-Type: audio/wav\r\n\r\nAUDIO\r\n--B--\r\n"));
        assert!(prompt(&["Jarvis".into(), "worktree".into()]).ends_with("Jarvis, worktree"));
    }

    #[test]
    fn without_a_language_the_form_leaves_it_to_the_model() {
        for setting in ["", "auto", "system"] {
            let body = String::from_utf8_lossy(&form("B", &fields("p", language_code(setting)), b"A")).to_string();
            assert!(body.contains("name=\"prompt\"") && !body.contains("name=\"language\""), "{setting:?}");
        }
    }

    #[test]
    fn a_chosen_language_is_sent() {
        for (setting, code) in [("en-US", "en"), ("de-DE", "de")] {
            let body = String::from_utf8_lossy(&form("B", &fields("p", language_code(setting)), b"A")).to_string();
            assert!(body.contains(&format!("--B\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{code}\r\n")), "{setting}");
        }
    }
}
