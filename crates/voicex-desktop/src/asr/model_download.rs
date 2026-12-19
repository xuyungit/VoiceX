//! Resumable, checksum-verified downloads. A source is transport, not identity:
//! the bundled file size and SHA-256 are authoritative across both mirrors.

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::model_manager::{ModelFile, Phase};

pub(super) fn corrupt(reason: impl std::fmt::Display) -> String {
    log::warn!("Local model verification failed: {reason}");
    "staged_model_corrupt".into()
}

fn client() -> Result<reqwest::Client, String> {
    crate::network::with_rustls(reqwest::Client::builder())
        .user_agent("VoiceX-Models")
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|err| err.to_string())
}

pub(super) async fn download_files(
    staging: &Path,
    files: &[ModelFile],
    url: impl Fn(&ModelFile) -> String,
    cancel: &CancellationToken,
    mut progress: impl FnMut(Phase, u64, u64),
) -> Result<(), String> {
    let client = client()?;
    let mut completed = 0;
    for file in files {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let mut last = Instant::now();
        let mut last_received = 0;
        download_file(
            &client,
            &url(file),
            &staging.join(&file.name),
            file,
            cancel,
            |phase, bytes, received| {
                let elapsed = last.elapsed();
                if elapsed >= Duration::from_millis(200) {
                    let speed = ((received - last_received) as f64 / elapsed.as_secs_f64()) as u64;
                    progress(phase, speed, completed + bytes);
                    last = Instant::now();
                    last_received = received;
                }
            },
        )
        .await?;
        completed += file.bytes;
    }
    Ok(())
}

async fn download_file(
    client: &reqwest::Client,
    url: &str,
    path: &Path,
    spec: &ModelFile,
    cancel: &CancellationToken,
    mut progress: impl FnMut(Phase, u64, u64),
) -> Result<(), String> {
    let offset = match tokio::fs::metadata(path).await {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.to_string()),
    };
    if offset > spec.bytes {
        return Err(corrupt(format_args!(
            "{}: partial file is too large",
            spec.name
        )));
    }
    let mut hash = Sha256::new();
    if offset > 0 {
        let mut file = tokio::fs::File::open(path)
            .await
            .map_err(|e| e.to_string())?;
        let mut buffer = vec![0; 1024 * 1024];
        let mut read = 0;
        while read < offset {
            let count = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                result = file.read(&mut buffer) => result.map_err(|e| e.to_string())?,
            };
            if count == 0 {
                return Err("Partial file changed while verifying".into());
            }
            hash.update(&buffer[..count]);
            read += count as u64;
            // Rehashing keeps all staged bytes visible but adds no network traffic.
            progress(Phase::Verifying, offset, 0);
        }
    }
    if offset < spec.bytes {
        let mut request = client.get(url);
        if offset > 0 {
            request = request.header("Range", format!("bytes={offset}-"));
        }
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            result = request.send() => result.map_err(|e| e.without_url().to_string())?,
        };
        let status = response.status();
        if offset > 0 {
            let expected = format!("bytes {offset}-{}", spec.bytes - 1);
            let range = response
                .headers()
                .get("content-range")
                .and_then(|h| h.to_str().ok());
            if status != 206 || range != Some(format!("{expected}/{}", spec.bytes).as_str()) {
                return Err(format!(
                    "Resume rejected (HTTP {status}); choose another source or download again"
                ));
            }
        } else if status != 200 {
            return Err(format!("Download failed (HTTP {status})"));
        }
        if response
            .content_length()
            .is_some_and(|length| length != spec.bytes - offset)
        {
            return Err(format!("{}: unexpected download size", spec.name));
        }
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await
            .map_err(|e| e.to_string())?;
        let mut received = offset;
        let mut stream = response.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => { file.flush().await.map_err(|e| e.to_string())?; return Err("cancelled".into()); },
                result = tokio::time::timeout(Duration::from_secs(30), stream.next()) => result.map_err(|_| "Download stalled for 30 seconds")?,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| e.without_url().to_string())?;
            if received + chunk.len() as u64 > spec.bytes {
                return Err("Server sent more bytes than expected".into());
            }
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
            hash.update(&chunk);
            received += chunk.len() as u64;
            progress(Phase::Downloading, received, received - offset);
        }
        file.flush().await.map_err(|e| e.to_string())?;
        file.sync_all().await.map_err(|e| e.to_string())?;
        if received != spec.bytes {
            return Err(format!(
                "{}: download ended early; resume to continue",
                spec.name
            ));
        }
    }
    if hex::encode(hash.finalize()) != spec.sha256 {
        return Err(corrupt(format_args!("{}: SHA-256 mismatch", spec.name)));
    }
    Ok(())
}

#[cfg(all(test, feature = "download-integration-tests"))]
mod download_integration;
