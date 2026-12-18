use std::num::NonZeroU64;
use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use reqwest::{Client, Response, Url, redirect::Policy};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};
use tokio_util::sync::CancellationToken;

use super::release_attestation::{self, MAX_BUNDLE_BYTES, VerifiedRelease};
use super::upgrade_task::{UpgradeHandle, UpgradeLogLevel, UpgradePhase, cancelled_error};
use super::version::RELEASE_BINARY_URL;
use crate::error::AppError;

pub mod settings;
#[cfg(test)]
mod tests;

const MAX_BYTES_PER_SECOND: u64 = (1_u64 << 53) - 1;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);
const NETWORK_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const PACE_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpgradeDownloadOptions {
    max_download_bytes_per_second: Option<u64>,
    github_proxy_base_url: Option<String>,
    /// Install only after no AI request has run for this many minutes.
    idle_minutes: Option<u32>,
}

pub struct ReleaseDownload {
    client: Client,
    binary: Url,
    pub proxy_host: Option<String>,
    pub rate: Option<NonZeroU64>,
}

fn valid_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.port() != Some(0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn proxy_prefix(raw: &str) -> Result<Url, AppError> {
    let raw = raw.trim();
    let invalid = || {
        AppError::BadRequest(
            "expected an HTTPS download prefix without credentials, query or fragment".into(),
        )
    };
    let (scheme, rest) = raw.split_once("://").ok_or_else(invalid)?;
    let authority = rest.split('/').next().unwrap_or_default();
    let url = Url::parse(raw).map_err(|_| invalid())?;
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || raw.len() > 2048
        || url.as_str().trim_end_matches('/').len() > 2048
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        || !valid_https(&url)
        || url.query().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

fn allowed_redirect(start: &Url, next: &Url) -> bool {
    valid_https(next)
        && (start.origin() == next.origin()
            || (next.port_or_known_default() == Some(443)
                && matches!(
                    next.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    )
                )))
}

impl UpgradeDownloadOptions {
    /// The quiet window this upgrade waits for before installing.
    pub fn idle_minutes(&self) -> Result<Option<u32>, AppError> {
        match self.idle_minutes {
            Some(minutes) if !(1..=settings::MAX_IDLE_MINUTES).contains(&minutes) => {
                Err(AppError::BadRequest(format!(
                    "upgrade idle wait must be 1 to {} minutes",
                    settings::MAX_IDLE_MINUTES
                )))
            }
            minutes => Ok(minutes),
        }
    }

    pub fn prepare(self) -> Result<ReleaseDownload, AppError> {
        let rate = self
            .max_download_bytes_per_second
            .map(|n| {
                NonZeroU64::new(n)
                    .filter(|n| n.get() <= MAX_BYTES_PER_SECOND)
                    .ok_or_else(|| {
                        AppError::BadRequest(
                            "download speed limit must be a positive safe integer in bytes/s"
                                .into(),
                        )
                    })
            })
            .transpose()?;
        let prefix = self
            .github_proxy_base_url
            .as_deref()
            .map(proxy_prefix)
            .transpose()?;
        let proxy_host = prefix
            .as_ref()
            .map(|url| url[url::Position::BeforeHost..url::Position::AfterPort].to_owned());
        let binary = match prefix {
            Some(prefix) => Url::parse(&format!(
                "{}/{RELEASE_BINARY_URL}",
                prefix.as_str().trim_end_matches('/')
            )),
            None => Url::parse(RELEASE_BINARY_URL),
        }
        .map_err(|_| AppError::BadRequest("invalid release download URL".into()))?;
        let client = Client::builder()
            .user_agent("tokenswitch-router/0.1 upgrade")
            .https_only(true)
            .referer(false)
            .connect_timeout(Duration::from_secs(10))
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() <= 5
                    && attempt
                        .previous()
                        .first()
                        .is_some_and(|start| allowed_redirect(start, attempt.url()))
                {
                    attempt.follow()
                } else {
                    attempt.error("release download redirect refused")
                }
            }))
            .build()
            .map_err(download_error)?;
        Ok(ReleaseDownload {
            client,
            binary,
            proxy_host,
            rate,
        })
    }
}

fn download_error(error: reqwest::Error) -> AppError {
    AppError::Internal(format!("release download failed: {}", error.without_url()))
}

fn io_error(error: std::io::Error) -> AppError {
    AppError::Internal(format!("staged download I/O failed: {error}"))
}

fn byte_size(bytes: f64) -> String {
    if bytes >= 1048576.0 {
        format!("{:.1} MiB", bytes / 1048576.0)
    } else if bytes >= 1024.0 {
        format!("{:.1} KiB", bytes / 1024.0)
    } else {
        format!("{bytes:.0} B")
    }
}

fn format_download_rate(bytes_per_second: u64) -> String {
    const BYTES_PER_MB: u64 = 1_000_000;
    let whole = bytes_per_second / BYTES_PER_MB;
    let remainder = bytes_per_second % BYTES_PER_MB;
    if remainder == 0 {
        return format!("{whole} MB/s");
    }
    let fraction = format!("{remainder:06}");
    format!("{whole}.{} MB/s", fraction.trim_end_matches('0'))
}

impl ReleaseDownload {
    async fn response(&self, url: Url) -> Result<Response, AppError> {
        let response = timeout(
            NETWORK_IDLE_TIMEOUT,
            self.client
                .get(url)
                .header("Accept-Encoding", "identity")
                .send(),
        )
        .await
        .map_err(|_| AppError::Internal("timed out waiting for release response headers".into()))?
        .map_err(download_error)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(AppError::Internal(format!(
                "release download HTTP {}",
                response.status()
            )));
        }
        Ok(response)
    }

    async fn proof(&self, cancel: &CancellationToken) -> Result<VerifiedRelease, AppError> {
        let mut url = self.binary.clone();
        url.set_path(&format!("{}.sigstore.json", url.path()));
        let started = Instant::now();
        let response = self.response(url).await?;
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BUNDLE_BYTES as u64)
        {
            return Err(AppError::Internal("release proof exceeds 256 KiB".into()));
        }
        let mut body =
            DownloadBody::new(response, self.rate, started, Some(MAX_BUNDLE_BYTES as u64));
        let mut bytes = Vec::new();
        while let Some(part) = body.next(cancel).await? {
            bytes.extend_from_slice(&part);
        }
        tokio::task::spawn_blocking(move || release_attestation::verify(&bytes))
            .await
            .map_err(|_| AppError::Internal("release proof verifier did not complete".into()))?
            .map_err(|error| AppError::Internal(format!("invalid release proof: {error}")))
    }

    pub async fn download(
        &self,
        path: &Path,
        handle: &UpgradeHandle,
    ) -> Result<Option<VerifiedRelease>, AppError> {
        let limit = self.rate.map_or_else(
            || "unlimited".to_owned(),
            |rate| format_download_rate(rate.get()),
        );
        let proof = if let Some(host) = &self.proxy_host {
            handle
                .phase(
                    UpgradePhase::Preparing,
                    &format!(
                        "verifying the signed Router release from {host}, speed limit {limit}"
                    ),
                )
                .await?;
            Some(
                handle
                    .cancel
                    .run_until_cancelled(self.proof(&handle.cancel))
                    .await
                    .ok_or_else(cancelled_error)?
                    .map_err(|error| {
                        AppError::Internal(format!("release proof failed: {error}"))
                    })?,
            )
        } else {
            None
        };
        let source = self.proxy_host.as_deref().unwrap_or("GitHub (direct)");
        handle
            .phase(
                UpgradePhase::Downloading,
                &format!("downloading Router from {source}, speed limit {limit}"),
            )
            .await?;
        let started = Instant::now();
        let response = handle
            .cancel
            .run_until_cancelled(self.response(self.binary.clone()))
            .await
            .ok_or_else(cancelled_error)??;
        let length = response.content_length();
        let signed_size = proof.as_ref().map(|proof| proof.size);
        if length
            .zip(signed_size)
            .is_some_and(|(reported, signed)| reported != signed)
        {
            return Err(AppError::Internal(
                "release Content-Length differs from the signed size".into(),
            ));
        }
        let mut progress = DownloadProgress {
            bytes: 0,
            total: signed_size.or(length),
            last_tick: started,
        };
        progress.publish(handle, None).await?;
        let result = self
            .transfer(response, path, handle, &mut progress, started)
            .await;
        if let Err(error) = result {
            // Include bytes written since the last tick in the terminal state.
            if !handle
                .storage_fault
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                progress.publish(handle, None).await?;
            }
            return Err(error);
        }
        handle.check_cancelled()?;
        let seconds = started.elapsed().as_secs_f64();
        let bytes = progress.bytes as f64;
        let average_bytes_per_second = (bytes / seconds.max(0.001)).round() as u64;
        progress
            .publish(
                handle,
                Some(format!(
                    "download complete: {} in {seconds:.1}s ({})",
                    byte_size(bytes),
                    format_download_rate(average_bytes_per_second)
                )),
            )
            .await?;
        Ok(proof)
    }

    async fn transfer(
        &self,
        response: Response,
        path: &Path,
        handle: &UpgradeHandle,
        progress: &mut DownloadProgress,
        started: Instant,
    ) -> Result<(), AppError> {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .await
            .map_err(io_error)?;
        let mut body = DownloadBody::new(response, self.rate, started, progress.total);
        let mut magic = Vec::with_capacity(4);
        while let Some(mut part) = body.next(&handle.cancel).await? {
            if magic.len() < 4 {
                magic.extend(part.iter().take(4 - magic.len()));
                if !b"\x7fELF".starts_with(&magic) {
                    return Err(AppError::Internal(
                        "release response is not a Linux ELF binary".into(),
                    ));
                }
            }
            let size = part.len();
            let written = handle
                .cancel
                .run_until_cancelled(file.write_all_buf(&mut part))
                .await;
            // The buffer advances for each write, including a partial write before cancellation.
            progress.bytes += (size - part.len()) as u64;
            written.ok_or_else(cancelled_error)?.map_err(io_error)?;
            if progress.last_tick.elapsed() >= Duration::from_secs(1) {
                progress.publish(handle, None).await?;
            }
        }
        if magic.len() != 4 || progress.total.is_some_and(|total| total != progress.bytes) {
            return Err(AppError::Internal(
                "release file is empty or truncated".into(),
            ));
        }
        handle
            .cancel
            .run_until_cancelled(async {
                file.flush().await?;
                file.sync_all().await
            })
            .await
            .ok_or_else(cancelled_error)?
            .map_err(io_error)
    }
}

struct DownloadProgress {
    bytes: u64,
    total: Option<u64>,
    last_tick: Instant,
}

impl DownloadProgress {
    async fn publish(
        &mut self,
        handle: &UpgradeHandle,
        completion: Option<String>,
    ) -> Result<(), AppError> {
        handle
            .update(|next| {
                next.downloaded_bytes = self.bytes;
                next.total_bytes = self.total;
                next.progress = self
                    .total
                    .filter(|total| *total > 0)
                    .map(|total| ((self.bytes as u128 * 100) / total as u128) as u8);
                if let Some(message) = completion {
                    if next.status == super::upgrade_task::UpgradeStatus::Cancelling {
                        return Err(cancelled_error());
                    }
                    next.append_log(UpgradeLogLevel::Progress, message);
                }
                Ok(())
            })
            .await?;
        self.last_tick = Instant::now();
        Ok(())
    }
}

/// Both the proof and executable use the same bounded reads, deadlines and rate.
struct DownloadBody {
    response: Response,
    pending: Bytes,
    remaining: Option<u64>,
    base_deadline: Instant,
    paced_time: Duration,
    scheduled_time: Duration,
    pacer: Pacer,
}

impl DownloadBody {
    fn new(
        response: Response,
        rate: Option<NonZeroU64>,
        started: Instant,
        limit: Option<u64>,
    ) -> Self {
        Self {
            response,
            pending: Bytes::new(),
            remaining: limit,
            base_deadline: started + DOWNLOAD_TIMEOUT,
            paced_time: Duration::ZERO,
            scheduled_time: Duration::ZERO,
            pacer: Pacer::new(rate),
        }
    }

    async fn next(&mut self, cancel: &CancellationToken) -> Result<Option<Bytes>, AppError> {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        // A link already arriving at the requested rate needs the same allowance as a
        // fast link we slow ourselves. Count the greater allowance once for this body.
        let deadline = self.base_deadline + self.scheduled_time.max(self.paced_time);
        if Instant::now() >= deadline {
            return Err(AppError::Internal(
                "release download exceeded the network time budget".into(),
            ));
        }
        while self.pending.is_empty() {
            // Time spent receiving this frame already paid for its bytes. Reset
            // at the next read so a long network stall cannot fund later frames.
            self.pacer.due = self.pacer.due.max(Instant::now());
            let read_deadline = deadline.min(Instant::now() + NETWORK_IDLE_TIMEOUT);
            let chunk = cancel
                .run_until_cancelled(timeout_at(read_deadline, self.response.chunk()))
                .await
                .ok_or_else(cancelled_error)?
                .map_err(|_| {
                    AppError::Internal("release download timed out waiting for data".into())
                })?
                .map_err(download_error)?;
            let Some(chunk) = chunk else {
                self.pacer.wait(Duration::ZERO, cancel, true).await?;
                return Ok(None);
            };
            if let Some(remaining) = &mut self.remaining {
                *remaining = remaining.checked_sub(chunk.len() as u64).ok_or_else(|| {
                    AppError::Internal("release download exceeds expected size".into())
                })?;
            }
            self.pending = chunk;
        }
        let part = self
            .pending
            .split_to(self.pending.len().min(self.pacer.quantum));
        let allowance = self.pacer.duration_for(part.len());
        self.scheduled_time += allowance;
        self.paced_time += self.pacer.wait(allowance, cancel, false).await?;
        Ok(Some(part))
    }
}

// At most one short interval of credit. A slow server never accrues credit for a later burst.
struct Pacer {
    rate: Option<NonZeroU64>,
    due: Instant,
    quantum: usize,
}

impl Pacer {
    fn duration_for(&self, bytes: usize) -> Duration {
        self.rate.map_or(Duration::ZERO, |rate| {
            Duration::from_secs_f64(bytes as f64 / rate.get() as f64)
        })
    }
    fn new(rate: Option<NonZeroU64>) -> Self {
        Self {
            rate,
            due: Instant::now(),
            quantum: rate.map_or(usize::MAX, |r| (r.get() / 10).clamp(1, 64 * 1024) as usize),
        }
    }

    async fn wait(
        &mut self,
        allowance: Duration,
        cancel: &CancellationToken,
        flush: bool,
    ) -> Result<Duration, AppError> {
        if self.rate.is_none() {
            return Ok(Duration::ZERO);
        }
        let now = Instant::now();
        self.due += allowance;
        let remaining = self.due.saturating_duration_since(now);
        if remaining >= PACE_INTERVAL || (flush && !remaining.is_zero()) {
            cancel
                .run_until_cancelled(sleep_until(self.due))
                .await
                .ok_or_else(cancelled_error)?;
            return Ok(now.elapsed());
        }
        Ok(Duration::ZERO)
    }
}
