//! The capture's HAR file: written privately and atomically, and kept current while recording.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::record::Recorder;

/// A temp file beside `path` (created 0600 on unix, so never wider), written, synced and
/// renamed over `path`; a bare file name is written into the current folder.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::Builder::new().tempfile_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Every `every`, when something was recorded since the last write, rewrites `path`.
/// A failed write marks the recorder dirty again so the next round retries.
pub(crate) async fn autosave(recorder: Arc<Recorder>, path: PathBuf, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        if recorder.take_dirty() && write_private(&path, recorder.har().as_bytes()).is_err() {
            recorder.mark_dirty();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::CaptureEvent;
    use crate::export::HarExchange;

    async fn record_one(recorder: &Arc<Recorder>, url: &str) {
        let slot = recorder.begin(10).unwrap();
        slot.finish(HarExchange::new("GET", url), None, None, None)
            .await;
    }

    fn entries(path: &Path) -> usize {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        v["log"]["entries"].as_array().unwrap().len()
    }

    #[tokio::test(start_paused = true)]
    async fn autosave_rewrites_only_after_a_change_at_most_every_five_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.har");
        let recorder = Arc::new(Recorder::new(
            1024,
            10,
            1 << 20,
            Arc::new(|_: CaptureEvent| {}),
        ));
        tokio::spawn(autosave(
            Arc::clone(&recorder),
            path.clone(),
            Duration::from_secs(5),
        ));
        record_one(&recorder, "http://a.test/1").await;
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!path.exists(), "nothing before the interval");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(entries(&path), 1, "written at five seconds");
        std::fs::remove_file(&path).unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!path.exists(), "no change, no rewrite");
        record_one(&recorder, "http://a.test/2").await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(entries(&path), 2, "rewritten after the change");
    }
}
