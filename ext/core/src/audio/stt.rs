//! Whisper-compatible speech-to-text upload (`legacy/src/lib/api/stt.ts`).

use std::time::Duration;

use thiserror::Error;

use super::capture::TARGET_RATE;
use crate::diag::{HttpTrace, lean_http_message, log_http_error};
use crate::state::config::Settings;

/// Whole-request timeout for STT uploads.
const STT_TIMEOUT: Duration = Duration::from_secs(60);

/// Why an utterance was not transcribed.
#[derive(Debug, Error)]
pub enum SttError {
    /// The provider returned a non-success HTTP status.
    #[error("http error {status}: {message}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Provider error message (or a body snippet).
        message: String,
    },
    /// Transport failure (DNS, connect, TLS, timeout, broken body).
    #[error("transport error: {0}")]
    Transport(#[from] reqwest::Error),
    /// The response body did not match the Whisper JSON response shape.
    #[error("invalid STT response: {0}")]
    InvalidResponse(String),
}

/// A Whisper-compatible `/audio/transcriptions` client for one endpoint.
#[derive(Debug, Clone)]
pub struct SttClient {
    http: reqwest::Client,
    url: String,
    /// Sent as both `Authorization: Bearer` and `api-key`; empty sends none.
    api_key: String,
    /// Omitted from the request when empty.
    model: String,
    /// ISO-639-1 code the player speaks.
    language: String,
}

impl SttClient {
    /// Client for the configured endpoint; `None` without a base URL.
    ///
    /// # Errors
    ///
    /// Returns [`SttError::Transport`] when the TLS backend cannot be
    /// initialised.
    pub fn from_settings(settings: &Settings) -> Result<Option<Self>, SttError> {
        let stt = &settings.stt;
        let base = stt.base_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            http: reqwest::Client::builder()
                .timeout(STT_TIMEOUT)
                .connect_timeout(Duration::from_secs(30))
                .build()?,
            url: format!("{base}/audio/transcriptions"),
            api_key: stt.api_key.trim().to_owned(),
            model: stt.model.trim().to_owned(),
            // The player speaks the UI language (legacy `Langs.ui()`);
            // `voice.lang` is the language of Ryza's recorded clips.
            language: settings.app.lang.trim().to_owned(),
        }))
    }

    /// Uploads mono [`TARGET_RATE`] samples and returns the trimmed transcript.
    ///
    /// # Errors
    ///
    /// Returns [`SttError::Http`] for non-success statuses,
    /// [`SttError::Transport`] for wire failures, and
    /// [`SttError::InvalidResponse`] when the body is not the expected
    /// `{"text": "..."}` JSON.
    pub async fn transcribe(&self, samples: &[f32]) -> Result<String, SttError> {
        #[derive(serde::Deserialize)]
        struct Transcript {
            #[serde(default)]
            text: Option<String>,
        }

        let wav = encode_wav(samples);
        let summary = format!(
            "multipart: model={}, language={}, response_format=json, file=speech.wav (audio/wav, {} bytes)",
            self.model,
            self.language,
            wav.len()
        );
        let file = reqwest::multipart::Part::bytes(wav)
            .file_name("speech.wav")
            .mime_str("audio/wav")?;
        let mut form = reqwest::multipart::Form::new()
            .text("response_format", "json")
            .part("file", file);
        for (name, value) in [("model", &self.model), ("language", &self.language)] {
            if !value.is_empty() {
                form = form.text(name, value.clone());
            }
        }

        let bearer = format!("Bearer {}", self.api_key);
        let auth: &[(&str, &str)] = if self.api_key.is_empty() {
            &[]
        } else {
            &[("Authorization", &bearer), ("api-key", &self.api_key)]
        };
        let mut request = self.http.post(&self.url).multipart(form);
        for &(name, value) in auth {
            request = request.header(name, value);
        }
        let trace = HttpTrace::start("stt", "POST", &self.url, auth, Some(&summary));
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                trace.finish_error(&error.to_string());
                return Err(error.into());
            }
        };
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let raw = response.text().await?;
        trace.finish_text(status.as_u16(), &content_type, &raw);
        if !status.is_success() {
            let context = format!("model={}", self.model);
            log_http_error("stt", "POST", &self.url, status.as_u16(), &context, &raw);
            return Err(SttError::Http {
                status: status.as_u16(),
                message: lean_http_message(&raw),
            });
        }
        let transcript: Transcript = serde_json::from_str(&raw)
            .map_err(|error| SttError::InvalidResponse(format!("{error}: {}", raw.trim())))?;
        Ok(transcript.text.unwrap_or_default().trim().to_owned())
    }
}

/// Encodes mono samples at [`TARGET_RATE`] as a 16-bit PCM WAV file in memory.
#[expect(
    clippy::cast_possible_truncation,
    reason = "utterances are capped far below 4 GB and samples are clamped to i16"
)]
fn encode_wav(samples: &[f32]) -> Vec<u8> {
    let data_len = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&TARGET_RATE.to_le_bytes());
    out.extend_from_slice(&(TARGET_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        let pcm = (sample.clamp(-1.0, 1.0) * 32_767.0) as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;

    fn client(base_url: &str, api_key: &str) -> SttClient {
        let mut settings = Settings::default();
        settings.stt.base_url = base_url.to_owned();
        settings.stt.api_key = api_key.to_owned();
        settings.app.lang = "ja".to_owned();
        settings.voice.lang = "en".to_owned();
        SttClient::from_settings(&settings)
            .expect("client")
            .expect("endpoint")
    }

    #[test]
    fn no_client_without_a_base_url() {
        let settings = Settings::default();
        assert!(
            SttClient::from_settings(&settings)
                .expect("client")
                .is_none()
        );
    }

    #[test]
    fn wav_encoder_writes_16khz_mono_pcm_header_and_clamped_payload() {
        let wav = encode_wav(&[0.0, 1.0, -1.0, 2.0, -2.0, 0.5]);
        let u32_at = |at: usize| u32::from_le_bytes(wav[at..at + 4].try_into().expect("u32"));
        let u16_at = |at: usize| u16::from_le_bytes(wav[at..at + 2].try_into().expect("u16"));
        assert_eq!(wav.len(), 44 + 12);
        assert_eq!((&wav[0..4], u32_at(4)), (&b"RIFF"[..], 36 + 12));
        assert_eq!((&wav[8..16], u32_at(16)), (&b"WAVEfmt "[..], 16));
        assert_eq!((u16_at(20), u16_at(22)), (1, 1), "PCM, mono");
        assert_eq!((u32_at(24), u32_at(28)), (16_000, 32_000));
        assert_eq!((u16_at(32), u16_at(34)), (2, 16));
        assert_eq!((&wav[36..40], u32_at(40)), (&b"data"[..], 12));
        let payload: Vec<i16> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        assert_eq!(payload, [0, 32_767, -32_767, 32_767, -32_767, 16_383]);
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    async fn read_http_request(socket: &mut TcpStream) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(0);
            if read == 0 {
                return buf;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(position) = find_subslice(&buf, b"\r\n\r\n") {
                break position + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
        let content_length = headers.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        });
        if let Some(length) = content_length {
            while buf.len() < header_end + length {
                let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(0);
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
            }
        } else if headers.contains("transfer-encoding: chunked") {
            while !buf[header_end..]
                .windows(7)
                .any(|window| window == b"\r\n0\r\n\r\n")
            {
                let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(0);
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
            }
        }
        buf
    }

    async fn write_json_response(socket: &mut TcpStream, status: u16, body: &str) {
        let reason = if status == 200 { "OK" } else { "Error" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        let _ = socket.shutdown().await;
    }

    async fn mock_stt_server(
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let request = read_http_request(&mut socket).await;
            write_json_response(&mut socket, status, body).await;
            request
        });
        (format!("http://{addr}"), server)
    }

    #[tokio::test]
    async fn uploads_multipart_wav_with_auth_and_parses_text() {
        let (base_url, server) = mock_stt_server(200, r#"{"text":"  hello world  "}"#).await;
        let text = client(&base_url, "secret-key")
            .transcribe(&[0.0, 0.5, -0.5, 0.25])
            .await
            .expect("transcribe");
        let request = server.await.expect("mock server");
        assert_eq!(text, "hello world");

        let raw = String::from_utf8_lossy(&request).to_ascii_lowercase();
        for part in [
            "post /audio/transcriptions http/1.1",
            "authorization: bearer secret-key",
            "api-key: secret-key",
            "content-type: multipart/form-data; boundary=",
            "name=\"model\"",
            "whisper-1",
            "name=\"language\"\r\n\r\nja\r\n",
            "name=\"response_format\"",
            "name=\"file\"; filename=\"speech.wav\"",
            "content-type: audio/wav",
            "wavefmt ",
        ] {
            assert!(raw.contains(part), "{part:?} missing in {raw}");
        }
    }

    #[tokio::test]
    async fn surfaces_the_provider_http_error_message() {
        let body = r#"{"error":{"message":"bad audio","type":"invalid_request_error"}}"#;
        let (base_url, server) = mock_stt_server(400, body).await;
        let result = client(&base_url, "").transcribe(&[0.0]).await;
        let request = server.await.expect("mock server");
        assert!(
            matches!(&result, Err(SttError::Http { status: 400, message }) if message == "bad audio"),
            "{result:?}"
        );
        let raw = String::from_utf8_lossy(&request).to_ascii_lowercase();
        assert!(!raw.contains("authorization:"), "no key, no auth: {raw}");
    }

    #[tokio::test]
    async fn rejects_an_invalid_json_response() {
        let (base_url, server) = mock_stt_server(200, "not json").await;
        let result = client(&base_url, "").transcribe(&[0.0]).await;
        let _ = server.await.expect("mock server");
        assert!(matches!(result, Err(SttError::InvalidResponse(_))));
    }
}
