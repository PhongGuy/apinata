//! The capture's HAR file: written privately and atomically, and kept current while recording.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::CaptureEvent;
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

/// Writes the recorder's HAR to `path` in its write turn, built only once the turn is held.
pub(crate) fn save(recorder: &Recorder, path: &Path) -> std::io::Result<()> {
    let _turn = recorder.write_turn();
    write_private(path, recorder.har().as_bytes())
}

/// `cannot write <path>: <why>`, the text both the final write and the autosave report.
pub(crate) fn write_reason(path: &Path, e: &std::io::Error) -> String {
    format!(
        "cannot write {}: {}",
        path.display(),
        crate::export::save_reason(e.kind(), path)
    )
}

/// Every `every`, when something was recorded since the last write, rewrites `path`.
/// A failed write marks the recorder dirty again so the next round retries, and is reported
/// once until a later write succeeds.
pub(crate) async fn autosave(recorder: Arc<Recorder>, path: PathBuf, every: Duration) {
    let mut reported = false;
    loop {
        tokio::time::sleep(every).await;
        if !recorder.take_dirty() {
            continue;
        }
        match save(&recorder, &path) {
            Ok(()) => reported = false,
            Err(e) => {
                recorder.mark_dirty();
                if !reported {
                    reported = true;
                    recorder.emit(CaptureEvent::SaveFailed {
                        reason: write_reason(&path, &e),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn a_write_waits_its_turn_and_builds_the_newest_record() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("final.har");
        let recorder = Arc::new(Recorder::new(
            1024,
            10,
            1 << 20,
            Arc::new(|_: CaptureEvent| {}),
        ));
        rt.block_on(record_one(&recorder, "http://a.test/1"));
        // Another write holds the turn while a newer exchange is recorded.
        let turn = recorder.write_turn();
        let writer = {
            let (recorder, path) = (Arc::clone(&recorder), path.clone());
            std::thread::spawn(move || save(&recorder, &path))
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!path.exists(), "the write waits for its turn");
        rt.block_on(record_one(&recorder, "http://a.test/2"));
        drop(turn);
        writer.join().unwrap().unwrap();
        assert_eq!(entries(&path), 2, "built once the turn came");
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

    #[tokio::test(start_paused = true)]
    async fn a_failed_autosave_is_reported_once_until_a_save_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        let path = sub.join("live.har");
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&seen);
        let recorder = Arc::new(Recorder::new(
            1024,
            10,
            1 << 20,
            Arc::new(move |e: CaptureEvent| {
                if let CaptureEvent::SaveFailed { reason } = e {
                    sink.lock().unwrap().push(reason);
                }
            }),
        ));
        tokio::spawn(autosave(
            Arc::clone(&recorder),
            path.clone(),
            Duration::from_secs(5),
        ));
        record_one(&recorder, "http://a.test/1").await;
        tokio::time::sleep(Duration::from_secs(6)).await;
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1, "the first failure is reported");
            assert!(seen[0].starts_with("cannot write "), "{seen:?}");
            assert!(seen[0].contains("live.har"), "{seen:?}");
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(seen.lock().unwrap().len(), 1, "failing again stays quiet");
        std::fs::create_dir(&sub).unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(
            entries(&path),
            1,
            "the retry succeeds once the folder exists"
        );
        std::fs::remove_dir_all(&sub).unwrap();
        record_one(&recorder, "http://a.test/2").await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "a failure after a success is reported"
        );
    }
}
