use anyhow::{bail, Result};
use std::{future::Future, time::Duration};
use tokio::time::{sleep_until, timeout_at, Instant};

/// Poll a read until it returns a value. Never retry a broadcast here.
pub async fn until<T, F, Fut>(what: &str, timeout: Duration, every: Duration, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut + Send,
    Fut: Future<Output = Result<Option<T>>> + Send,
{
    let start = Instant::now();
    let end = start + timeout;
    let mut last = String::from("no value");
    while Instant::now() < end {
        match timeout_at(end, f()).await {
            Ok(Ok(Some(value))) => return Ok(value),
            Ok(Ok(None)) => {}
            Ok(Err(err)) => last = format!("{err:#}"),
            Err(_) => break,
        }
        sleep_until(end.min(Instant::now() + every)).await;
    }
    bail!(
        "Timed out waiting for {what} after {:?} ({last})",
        start.elapsed()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use std::future::ready;
    const SECOND: Duration = Duration::from_secs(1);
    #[tokio::test(start_paused = true)]
    async fn should_stop_on_first_value() {
        let mut i = 0;
        assert_eq!(
            until("value", SECOND * 4, SECOND, || {
                i += 1;
                ready(Ok((i == 2).then_some(i)))
            })
            .await
            .unwrap(),
            2
        );
        assert_eq!(i, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn should_stop_at_deadline_and_report_observation() {
        for fail in [true, false] {
            let mut calls = 0;
            let err = until::<(), _, _>("height", SECOND * 2, SECOND, || {
                calls += 1;
                ready(if fail {
                    Err(anyhow!("offline"))
                } else {
                    Ok(None)
                })
            })
            .await
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("height") && err.contains(if fail { "offline" } else { "no value" })
            );
            assert_eq!(calls, 2);
        }
    }
}
