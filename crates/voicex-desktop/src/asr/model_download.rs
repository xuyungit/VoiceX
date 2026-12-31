//! Resumable, checksum-verified downloads. A source is transport, not identity:
//! the bundled file size and SHA-256 are authoritative across both mirrors.

use futures_util::StreamExt;
use ring::digest;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::model_manager::{ModelFile, Phase};

// Use the same accelerated SHA-256 during extraction and each cold start.
// The caller only publishes the temporary file after verification succeeds.
pub(crate) fn copy_verified(
    spec: &ModelFile,
    mut input: impl Read,
    mut output: impl Write,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0; 256 * 1024];
    let mut bytes = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let n = input.read(&mut buffer).map_err(archive_error)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > spec.bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected extracted file size",
            ));
        }
        hash.update(&buffer[..n]);
        output.write_all(&buffer[..n])?;
    }
    if bytes != spec.bytes || hex::encode(hash.finish()) != spec.sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: SHA-256 mismatch", spec.name),
        ));
    }
    Ok(())
}

pub(crate) fn verify_files(
    files: &[ModelFile],
    dir: &Path,
    cancel: &CancellationToken,
) -> io::Result<()> {
    for file in files {
        let path = dir.join(&file.name);
        if !path.symlink_metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: expected a regular file", file.name),
            ));
        }
        copy_verified(file, File::open(path)?, io::sink(), cancel)?;
    }
    Ok(())
}

pub(crate) fn unpack_runtime(
    stage: &Path,
    spec: &ModelFile,
    files: &[ModelFile],
    worker: &str,
    cancel: &CancellationToken,
) -> Result<(), String> {
    use std::fs;
    (|| -> io::Result<()> {
        let archive = stage.join(&spec.name);
        let input = flate2::read::GzDecoder::new(io::BufReader::new(fs::File::open(&archive)?));
        let mut pending: Vec<_> = files.iter().collect();
        extract_files(input, stage, &mut pending, cancel)?;
        if !pending.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Incomplete MLX runtime",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(stage.join(worker), fs::Permissions::from_mode(0o700))?;
        }
        fs::remove_file(archive)
    })()
    .map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => corrupt(e),
        _ => e.to_string(),
    })
}

// Only publish verified regular files under catalogue names. Ignore archive
// paths, permissions, links and ancillary samples.
pub(super) fn extract_files(
    reader: impl Read,
    stage: &Path,
    pending: &mut Vec<&ModelFile>,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let mut tar = tar::Archive::new(reader);
    for entry in tar.entries()? {
        if cancel.is_cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let entry = entry.map_err(archive_error)?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(archive_error)?;
        let Some(index) = pending
            .iter()
            .position(|spec| path.file_name() == Some(spec.name.as_ref()))
        else {
            continue;
        };
        let spec = pending.swap_remove(index);
        if entry.size() != spec.bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: unexpected size", spec.name),
            ));
        }
        let mut output = tempfile::NamedTempFile::new_in(stage)?;
        copy_verified(spec, entry, &mut output, cancel)?;
        output.persist(stage.join(&spec.name))?;
    }
    Ok(())
}

// tar reports malformed headers as Other, bzip2 reports invalid streams as
// InvalidInput or UnexpectedEof. Preserve actual filesystem errors.
pub(crate) fn archive_error(error: io::Error) -> io::Error {
    if error.raw_os_error().is_none()
        && matches!(
            error.kind(),
            io::ErrorKind::Other | io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof
        )
    {
        io::Error::new(io::ErrorKind::InvalidData, error)
    } else {
        error
    }
}

pub(crate) fn corrupt(reason: impl std::fmt::Display) -> String {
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
        // Only the embedded catalogue supplies paths. The Japanese dictionary
        // must retain its subdirectory relative to the text frontend.
        if let Some((folder, _)) = file.name.rsplit_once('/') {
            let dir = staging.join(folder);
            match tokio::fs::create_dir(&dir).await {
                Ok(()) => (),
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists
                        && tokio::fs::symlink_metadata(&dir)
                            .await
                            .is_ok_and(|m| m.is_dir()) =>
                {
                    ()
                }
                Err(e) => return Err(e.to_string()),
            }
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
        // A resumed archive member starts at the member's offset plus
        // the verified prefix, and must stop at that member's last byte.
        let mut request = client.get(url);
        let (start, end, total) = if let Some(range) = &spec.range {
            let start = range.start + offset;
            let end = range.start + spec.bytes - 1;
            request = request
                .header("Range", format!("bytes={start}-{end}"))
                .header("Accept-Encoding", "identity");
            (start, end, range.total)
        } else {
            if offset > 0 {
                request = request.header("Range", format!("bytes={offset}-"));
            }
            (offset, spec.bytes - 1, spec.bytes)
        };
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            result = request.send() => result.map_err(|e| e.without_url().to_string())?,
        };
        let status = response.status();
        if offset > 0 || spec.range.is_some() {
            let expected = format!("bytes {start}-{end}/{total}");
            let range = response
                .headers()
                .get("content-range")
                .and_then(|h| h.to_str().ok());
            if status != 206 || range != Some(expected.as_str()) {
                if spec.range.is_some() {
                    return Err(format!("Archive range rejected (HTTP {status})"));
                }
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
