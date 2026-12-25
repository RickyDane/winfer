//! The microphone for live voice, through cpal (its replies are spoken by `spoken`). The streams live on a thread of their
//! own (CoreAudio's aren't `Send`) until [`Audio`] is dropped.

/// The capture's rate: mono at 24 kHz.
pub const RATE: u32 = 24_000;
use super::resample::{Resampler, downmix};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;

pub struct Audio {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts capturing (mono 24 kHz chunks into `capture`).
pub fn start(input_device: Option<String>, capture: mpsc::UnboundedSender<Vec<f32>>) -> Result<Audio, String> {
    let open = crate::voice::mic::capture()?;
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let stop_t = stop.clone();
    let thread = std::thread::Builder::new()
        .name("winfer-voice-audio".into())
        .spawn(move || match build(input_device, capture) {
            Ok(streams) => {
                let _ = ready_tx.send(Ok(()));
                // Muted: closed here, whoever still holds the `Audio`.
                while !stop_t.load(Ordering::Relaxed) && !crate::voice::mic::muted() {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                drop(streams);
                crate::playback::reset_input();
                drop(open);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(Ok(())) => Ok(Audio { stop, thread: Some(thread) }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("The audio devices didn't start in time.".into()),
    }
}

fn build(input_device: Option<String>, capture: mpsc::UnboundedSender<Vec<f32>>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let mic = input_device
        .and_then(|name| host.input_devices().ok()?.find(|d| d.name().is_ok_and(|n| n == name)))
        .or_else(|| host.default_input_device())
        .ok_or(if cfg!(target_os = "macos") { "No microphone found. Check System Settings → Privacy → Microphone." } else { "No microphone found. Connect one, and check that apps may use it in the system's settings." })?;

    let in_config = mic.default_input_config().map_err(|e| e.to_string())?;
    let (in_rate, in_channels) = (in_config.sample_rate().0, in_config.channels() as usize);
    let in_stream_config = in_config.config();
    let mut up = Resampler::new(in_rate, RATE);
    let mut feed = move |mono: Vec<f32>| {
        crate::playback::meter_input(mono.iter().copied(), in_rate);
        let out = up.process(&mono);
        if !out.is_empty() {
            let _ = capture.send(out);
        }
    };
    let on_error = |e| eprintln!("voice input: {e}");
    let input = match in_config.sample_format() {
        SampleFormat::F32 => mic.build_input_stream(&in_stream_config, move |d: &[f32], _: &_| feed(downmix(d, in_channels)), on_error, None),
        SampleFormat::I16 => mic.build_input_stream(&in_stream_config, move |d: &[i16], _: &_| feed(downmix(&d.iter().map(|s| s.to_float_sample()).collect::<Vec<f32>>(), in_channels)), on_error, None),
        SampleFormat::U16 => mic.build_input_stream(&in_stream_config, move |d: &[u16], _: &_| feed(downmix(&d.iter().map(|s| s.to_float_sample()).collect::<Vec<f32>>(), in_channels)), on_error, None),
        other => return Err(format!("Unsupported microphone format {other}")),
    }
    .map_err(|e| format!("Couldn't open the microphone: {e}"))?;

    input.play().map_err(|e| e.to_string())?;
    Ok(input)
}
