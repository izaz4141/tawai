use std::path::Path;

#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
use anyhow::Context;
use anyhow::{Result, bail};
use lofty::file::AudioFile;
use serde::{Deserialize, Serialize};
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{TimeBase, Timestamp};
use utoipa::ToSchema;

/// Metadata read from an actual audio file or stream.
///
/// Every field is optional: a probe that cannot determine a value must leave it
/// as `None` instead of guessing. The caller decides how to present partial
/// results.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct AudioProbe {
    /// How the media was read: `file`, `http`, `dash`, or `preview`.
    pub transport: Option<String>,
    /// Short container/format name reported by the probe.
    pub container: Option<String>,
    /// Long container/format name reported by the probe.
    pub container_long: Option<String>,
    /// Short codec name reported by the probe.
    pub codec: Option<String>,
    /// Long codec name reported by the probe.
    pub codec_long: Option<String>,
    /// Audio bitrate in kbps. For VBR files this is an average.
    pub bitrate_kbps: Option<i64>,
    /// Sample rate in Hz.
    pub sample_rate_hz: Option<u32>,
    /// Bit depth in bits, when reported.
    pub bit_depth: Option<u32>,
    /// Channel count.
    pub channels: Option<u32>,
    /// Duration in seconds.
    pub duration_secs: Option<f64>,
    /// Size of the probed source in bytes.
    pub size_bytes: Option<i64>,
}

impl AudioProbe {
    pub fn has_details(&self) -> bool {
        self.container.is_some()
            || self.codec.is_some()
            || self.bitrate_kbps.is_some()
            || self.sample_rate_hz.is_some()
            || self.bit_depth.is_some()
            || self.channels.is_some()
    }
}

/// Probe a local audio file with `lofty` for stream properties and `symphonia`
/// for container/codec identification.
pub fn probe_file(path: &Path) -> Result<AudioProbe> {
    let mut probe = AudioProbe {
        transport: Some("file".to_string()),
        size_bytes: std::fs::metadata(path)
            .ok()
            .map(|metadata| metadata.len() as i64),
        ..AudioProbe::default()
    };

    let mut read_something = false;

    match lofty::read_from_path(path) {
        Ok(tagged_file) => {
            read_something = true;
            let properties = tagged_file.properties();
            let duration = properties.duration().as_secs_f64();
            if duration > 0.0 {
                probe.duration_secs = Some(duration);
            }
            probe.bitrate_kbps = properties
                .audio_bitrate()
                .or_else(|| properties.overall_bitrate())
                .map(|bitrate| bitrate as i64);
            probe.sample_rate_hz = properties.sample_rate();
            probe.bit_depth = properties.bit_depth().map(u32::from);
            probe.channels = properties.channels().map(u32::from);
        }
        Err(_) => {}
    }

    match open_symphonia(path) {
        Ok(format) => {
            read_something = true;
            let info = format.format_info();
            probe.container = Some(info.short_name.to_string());
            probe.container_long = Some(info.long_name.to_string());

            if let Some(track) = format
                .tracks()
                .iter()
                .find(|track| track.codec_params.as_ref().is_some_and(|p| p.is_audio()))
            {
                if let Some(params) = track.codec_params.as_ref().and_then(|p| p.audio()) {
                    if let Some(decoder) =
                        symphonia::default::get_codecs().get_audio_decoder(params.codec)
                    {
                        probe.codec = Some(decoder.codec.info.short_name.to_string());
                        probe.codec_long = Some(decoder.codec.info.long_name.to_string());
                    }
                    probe.sample_rate_hz = probe.sample_rate_hz.or(params.sample_rate);
                    probe.channels = probe
                        .channels
                        .or(params.channels.as_ref().map(|c| c.count() as u32));
                    probe.bit_depth = probe.bit_depth.or(params.bits_per_sample);
                }

                if probe.duration_secs.is_none() {
                    probe.duration_secs =
                        duration_from_ticks(track.time_base, track.duration.map(|d| d.get()));
                }
            }

            if probe.duration_secs.is_none() {
                let media = format.media_info();
                probe.duration_secs =
                    duration_from_ticks(media.time_base, media.duration.map(|d| d.get()));
            }
        }
        Err(_) => {}
    }

    if !read_something {
        bail!("Could not read audio metadata from {}", path.display());
    }

    // Derive an average bitrate from the real byte count when the container/
    // tag reader did not report one.
    if probe.bitrate_kbps.is_none() {
        if let (Some(size), Some(duration)) = (probe.size_bytes, probe.duration_secs) {
            if duration > 0.0 {
                probe.bitrate_kbps = Some(((size as f64 * 8.0 / duration) / 1000.0).round() as i64);
            }
        }
    }

    Ok(probe)
}

fn open_symphonia(path: &Path) -> Result<Box<dyn symphonia::core::formats::FormatReader>> {
    let source = std::fs::File::open(path)?;
    let media_source = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    Ok(symphonia::default::get_probe().probe(
        &hint,
        media_source,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?)
}

fn duration_from_ticks(time_base: Option<TimeBase>, ticks: Option<u64>) -> Option<f64> {
    let time_base = time_base?;
    let ticks = i64::try_from(ticks?).ok()?;
    time_base
        .calc_time(Timestamp::new(ticks))
        .map(|time| time.as_secs_f64())
}

/// Probe a remote URL with ffprobe, routing the request through a temporary
/// loopback relay so the upstream URL and playback headers never appear in
/// process arguments.
///
/// Only builds that can spawn processes probe URLs; other targets return an
/// error.
pub async fn probe_url(url: &str, headers: &[(String, String)]) -> Result<AudioProbe> {
    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    {
        let relay = super::relay::start(url, headers).await?;
        let mut probe = ffprobe::probe(relay.url()).await?;
        probe.transport = Some("http".to_string());
        Ok(probe)
    }

    #[cfg(any(target_os = "android", target_os = "ios", target_arch = "wasm32"))]
    {
        let _ = (url, headers);
        bail!("stream probing is not supported on this platform")
    }
}

/// Probe a generated DASH init segment + media segment pair.
///
/// The two boxes are concatenated into a temporary fMP4 file so the probe can
/// read a complete stream. The reported bitrate comes from the probed audio
/// stream; the media segment byte count and its duration are only used when the
/// probe does not report one.
pub async fn probe_dash_artifacts(
    init_path: &Path,
    segment_path: &Path,
    segment_duration_secs: Option<f64>,
) -> Result<AudioProbe> {
    #[cfg(any(target_os = "android", target_os = "ios", target_arch = "wasm32"))]
    {
        let _ = (init_path, segment_path, segment_duration_secs);
        bail!("stream probing is not supported on this platform")
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    {
        let init = tokio::fs::read(init_path)
            .await
            .with_context(|| format!("reading DASH init segment {}", init_path.display()))?;
        let segment = tokio::fs::read(segment_path)
            .await
            .with_context(|| format!("reading DASH media segment {}", segment_path.display()))?;

        let directory = tempfile::tempdir()?;
        let probe_path = directory.path().join("dash-probe.mp4");
        let mut bytes = Vec::with_capacity(init.len() + segment.len());
        bytes.extend_from_slice(&init);
        bytes.extend_from_slice(&segment);
        tokio::fs::write(&probe_path, &bytes).await?;

        let display = probe_path.display().to_string();
        let mut probe = ffprobe::probe(&display).await?;

        probe.transport = Some("dash".to_string());
        probe.size_bytes = Some(segment.len() as i64);

        let duration = probe
            .duration_secs
            .or(segment_duration_secs)
            .filter(|duration| *duration > 0.0);
        probe.duration_secs = duration;

        if probe.bitrate_kbps.is_none() {
            if let Some(duration) = duration {
                probe.bitrate_kbps =
                    Some(((segment.len() as f64 * 8.0 / duration) / 1000.0).round() as i64);
            }
        }

        Ok(probe)
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
mod ffprobe {
    use std::time::Duration;

    use anyhow::{Context as _, Result};
    use serde::Deserialize;
    use serde_json::Value;

    use super::AudioProbe;
    use nadeko_core::url::redact_urls;

    #[derive(Debug, Default, Deserialize)]
    struct Output {
        #[serde(default)]
        format: Format,
        #[serde(default)]
        streams: Vec<Stream>,
    }

    #[derive(Debug, Default, Deserialize)]
    struct Format {
        format_name: Option<String>,
        format_long_name: Option<String>,
        duration: Option<Value>,
        bit_rate: Option<Value>,
    }

    #[derive(Debug, Default, Deserialize)]
    struct Stream {
        codec_type: Option<String>,
        codec_name: Option<String>,
        codec_long_name: Option<String>,
        sample_rate: Option<Value>,
        channels: Option<Value>,
        bits_per_sample: Option<Value>,
        bits_per_raw_sample: Option<Value>,
        bit_rate: Option<Value>,
        duration: Option<Value>,
    }

    pub(super) async fn probe(input: &str) -> Result<AudioProbe> {
        const TIMEOUT: Duration = Duration::from_secs(20);

        let mut child = tokio::process::Command::new("ffprobe")
            .arg("-v")
            .arg("error")
            .arg("-print_format")
            .arg("json")
            .arg("-show_format")
            .arg("-show_streams")
            .arg("-rw_timeout")
            .arg("15000000")
            .arg(input)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                anyhow::anyhow!("failed to run ffprobe (is ffmpeg installed?): {error}")
            })?;

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("failed to capture ffprobe stdout"))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow::anyhow!("failed to capture ffprobe stderr"))?;
        let mut stdout_buf = Vec::new();
        let mut stderr_buf = Vec::new();

        let result = tokio::time::timeout(TIMEOUT, async {
            let stdout_read = tokio::io::AsyncReadExt::read_to_end(&mut stdout, &mut stdout_buf);
            let stderr_read = tokio::io::AsyncReadExt::read_to_end(&mut stderr, &mut stderr_buf);
            let wait = child.wait();
            let (_, _, status) = tokio::try_join!(stdout_read, stderr_read, wait)?;
            Ok::<_, std::io::Error>(status)
        })
        .await;

        let status = match result {
            Ok(status) => status?,
            Err(_) => {
                let _ = child.kill().await;
                anyhow::bail!("ffprobe timed out for {}", redact_urls(input));
            }
        };

        if !status.success() {
            let stderr_text = String::from_utf8_lossy(&stderr_buf);
            let detail = stderr_text.trim();
            let detail = if detail.is_empty() {
                status.to_string()
            } else {
                detail.to_string()
            };
            anyhow::bail!(
                "ffprobe failed for {}: {}",
                redact_urls(input),
                redact_urls(&detail)
            );
        }

        let stdout_text = String::from_utf8_lossy(&stdout_buf);
        parse_output(&stdout_text)
            .with_context(|| format!("invalid ffprobe output for {}", redact_urls(input)))
    }

    pub(crate) fn parse_output(json: &str) -> Result<AudioProbe> {
        let output: Output = serde_json::from_str(json)?;
        let mut probe = AudioProbe::default();
        probe.container = output.format.format_name.filter(|value| !value.is_empty());
        probe.container_long = output
            .format
            .format_long_name
            .filter(|value| !value.is_empty());

        let mut duration = positive_f64(output.format.duration.as_ref());
        let mut bitrate = bitrate_kbps(output.format.bit_rate.as_ref());

        if let Some(stream) = output
            .streams
            .iter()
            .find(|stream| stream.codec_type.as_deref() == Some("audio"))
        {
            probe.codec = stream.codec_name.clone().filter(|value| !value.is_empty());
            probe.codec_long = stream
                .codec_long_name
                .clone()
                .filter(|value| !value.is_empty());
            probe.sample_rate_hz = positive_u32(stream.sample_rate.as_ref());
            probe.channels = positive_u32(stream.channels.as_ref());
            probe.bit_depth = positive_u32(stream.bits_per_raw_sample.as_ref())
                .or_else(|| positive_u32(stream.bits_per_sample.as_ref()));

            if let Some(value) = positive_f64(stream.duration.as_ref()) {
                duration = Some(value);
            }
            if let Some(value) = bitrate_kbps(stream.bit_rate.as_ref()) {
                bitrate = Some(value);
            }
        }

        probe.duration_secs = duration;
        probe.bitrate_kbps = bitrate;
        Ok(probe)
    }

    fn positive_f64(value: Option<&Value>) -> Option<f64> {
        let value = match value? {
            Value::Number(number) => number.as_f64()?,
            Value::String(text) => text.trim().parse::<f64>().ok()?,
            _ => return None,
        };
        (value.is_finite() && value > 0.0).then_some(value)
    }

    fn positive_u32(value: Option<&Value>) -> Option<u32> {
        let value = match value? {
            Value::Number(number) => number.as_u64()?,
            Value::String(text) => text.trim().parse::<u64>().ok()?,
            _ => return None,
        };
        if value == 0 {
            return None;
        }
        u32::try_from(value).ok()
    }

    fn bitrate_kbps(value: Option<&Value>) -> Option<i64> {
        let bits_per_second = positive_f64(value)?;
        Some((bits_per_second / 1000.0).round() as i64).filter(|value| *value > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_pcm_wav(path: &Path, sample_rate: u32, channels: u16, bits: u16, seconds: u32) {
        let block_align = channels * (bits / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let data_len = byte_rate * seconds;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn probes_pcm_wav_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.wav");
        write_pcm_wav(&path, 44_100, 1, 16, 1);

        let probe = probe_file(&path).unwrap();

        assert_eq!(probe.container.as_deref(), Some("wave"));
        assert_eq!(probe.sample_rate_hz, Some(44_100));
        assert_eq!(probe.channels, Some(1));
        assert_eq!(probe.bit_depth, Some(16));
        assert_eq!(probe.duration_secs, Some(1.0));
        assert_eq!(probe.bitrate_kbps, Some(706));
        assert_eq!(probe.size_bytes, Some(44 + 44_100 * 2));
        assert!(probe.has_details());
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    fn ffprobe_available() -> bool {
        std::process::Command::new("ffprobe")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    #[tokio::test]
    async fn probes_pcm_wav_with_ffprobe() {
        if !ffprobe_available() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.wav");
        write_pcm_wav(&path, 48_000, 2, 16, 2);

        let probe = ffprobe::probe(&path.display().to_string()).await.unwrap();

        assert_eq!(probe.container.as_deref(), Some("wav"));
        assert_eq!(probe.codec.as_deref(), Some("pcm_s16le"));
        assert_eq!(probe.sample_rate_hz, Some(48_000));
        assert_eq!(probe.channels, Some(2));
        assert_eq!(probe.bit_depth, Some(16));
        assert_eq!(probe.duration_secs, Some(2.0));
        assert_eq!(probe.bitrate_kbps, Some(1536));
        assert!(probe.has_details());
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    #[tokio::test]
    async fn ffprobe_probe_error_redacts_url() {
        if !ffprobe_available() {
            return;
        }
        let error = ffprobe::probe("http://127.0.0.1:1/stream?token=secret")
            .await
            .unwrap_err();

        assert!(!error.to_string().contains("secret"));
        assert!(!format!("{error:#}").contains("secret"));
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    #[test]
    fn parses_ffprobe_json_with_string_and_numeric_fields() {
        let json = r#"{
            "streams": [
                {
                    "codec_type": "video",
                    "codec_name": "mjpeg",
                    "codec_long_name": "Motion JPEG"
                },
                {
                    "codec_type": "audio",
                    "codec_name": "mp3",
                    "codec_long_name": "MP3 (MPEG audio layer 3)",
                    "sample_rate": "44100",
                    "channels": 2,
                    "bits_per_raw_sample": "16",
                    "bit_rate": "128000",
                    "duration": "123.500000"
                }
            ],
            "format": {
                "format_name": "mp3",
                "format_long_name": "MP3 (MPEG audio layer 3)",
                "duration": "123.456000",
                "bit_rate": "128000"
            }
        }"#;

        let probe = ffprobe::parse_output(json).unwrap();

        assert_eq!(probe.container.as_deref(), Some("mp3"));
        assert_eq!(
            probe.container_long.as_deref(),
            Some("MP3 (MPEG audio layer 3)")
        );
        assert_eq!(probe.codec.as_deref(), Some("mp3"));
        assert_eq!(
            probe.codec_long.as_deref(),
            Some("MP3 (MPEG audio layer 3)")
        );
        assert_eq!(probe.sample_rate_hz, Some(44_100));
        assert_eq!(probe.channels, Some(2));
        assert_eq!(probe.bit_depth, Some(16));
        assert_eq!(probe.duration_secs, Some(123.5));
        assert_eq!(probe.bitrate_kbps, Some(128));
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    #[test]
    fn parses_ffprobe_json_with_missing_and_na_fields() {
        let json = r#"{
            "streams": [
                {
                    "codec_type": "audio",
                    "codec_name": "aac",
                    "sample_rate": "48000",
                    "channels": 2,
                    "duration": "N/A",
                    "bit_rate": "N/A"
                }
            ],
            "format": {
                "format_name": "mp4",
                "duration": "N/A",
                "bit_rate": "N/A"
            }
        }"#;

        let probe = ffprobe::parse_output(json).unwrap();

        assert_eq!(probe.container.as_deref(), Some("mp4"));
        assert_eq!(probe.codec.as_deref(), Some("aac"));
        assert_eq!(probe.sample_rate_hz, Some(48_000));
        assert_eq!(probe.channels, Some(2));
        assert_eq!(probe.bit_depth, None);
        assert_eq!(probe.duration_secs, None);
        assert_eq!(probe.bitrate_kbps, None);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    #[tokio::test]
    async fn probe_url_uses_relay_and_forwarded_headers() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        if !ffprobe_available() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.wav");
        write_pcm_wav(&path, 44_100, 1, 16, 1);
        let body = Arc::new(std::fs::read(&path).unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_body = Arc::clone(&body);
        let server_requests = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let body = Arc::clone(&server_body);
                let requests = Arc::clone(&server_requests);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    let header_end = loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    requests.lock().unwrap().push(head);
                    let response_head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(response_head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let probe = probe_url(
            &format!("http://127.0.0.1:{port}/tone.wav?token=upstream-secret"),
            &[(
                "Authorization".to_string(),
                "Bearer probe-secret".to_string(),
            )],
        )
        .await
        .unwrap();
        server.abort();

        assert_eq!(probe.transport.as_deref(), Some("http"));
        assert_eq!(probe.container.as_deref(), Some("wav"));
        assert_eq!(probe.codec.as_deref(), Some("pcm_s16le"));
        assert_eq!(probe.sample_rate_hz, Some(44_100));
        assert_eq!(probe.channels, Some(1));
        assert_eq!(probe.bit_depth, Some(16));

        let requests = requests.lock().unwrap();
        assert!(!requests.is_empty());
        let head = requests[0].to_ascii_lowercase();
        assert!(
            head.contains("authorization: bearer probe-secret"),
            "{head}"
        );
    }
}
