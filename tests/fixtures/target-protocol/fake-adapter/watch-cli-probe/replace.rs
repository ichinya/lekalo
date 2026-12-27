use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

const RETRY_LIMIT: Duration = Duration::from_secs(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(1);

pub fn replace(staged: &Path, source: &Path, deadline: Instant) -> io::Result<usize> {
    retry(
        deadline,
        cfg!(windows),
        || std::fs::rename(staged, source),
        Instant::now,
        std::thread::sleep,
    )
}

fn retry(
    deadline: Instant,
    windows: bool,
    mut rename: impl FnMut() -> io::Result<()>,
    now: impl Fn() -> Instant,
    mut sleep: impl FnMut(Duration),
) -> io::Result<usize> {
    let until = deadline.min(now() + RETRY_LIMIT);
    let mut retries = 0;
    loop {
        match rename() {
            Ok(()) => return Ok(retries),
            Err(error) => {
                let remaining = until.saturating_duration_since(now());
                // Access denied, sharing violation, lock violation, busy.
                let sharing_error = matches!(error.raw_os_error(), Some(5 | 32 | 33 | 170));
                if !windows || !sharing_error || remaining.is_zero() {
                    return Err(error);
                }
                sleep(remaining.min(RETRY_INTERVAL));
                retries += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn windows_sharing_errors_retry_without_skipping_the_replacement() {
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let mut errors = [5, 32, 33, 170].into_iter();
        let mut calls = 0;
        let retries = retry(
            start + Duration::from_secs(120),
            true,
            || {
                calls += 1;
                errors
                    .next()
                    .map_or(Ok(()), |code| Err(io::Error::from_raw_os_error(code)))
            },
            || start + elapsed.get(),
            |delay| elapsed.set(elapsed.get() + delay),
        )
        .unwrap();
        assert_eq!(calls, 5);
        assert_eq!(retries, 4);
        assert_eq!(elapsed.get(), Duration::from_millis(4));
    }

    #[test]
    fn unrelated_errors_and_unix_errors_fail_immediately() {
        for (windows, code) in [(true, 2), (true, 112), (false, 5), (false, 32)] {
            let error = retry(
                Instant::now() + RETRY_LIMIT,
                windows,
                || Err(io::Error::from_raw_os_error(code)),
                Instant::now,
                |_| panic!("unexpected retry"),
            )
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
        }
    }

    fn permanent_error(budget: Duration) -> Duration {
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let error = retry(
            start + budget,
            true,
            || Err(io::Error::from_raw_os_error(5)),
            || start + elapsed.get(),
            |delay| elapsed.set(elapsed.get() + delay),
        )
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(5));
        elapsed.get()
    }

    #[test]
    fn permanent_sharing_error_retains_its_error_and_five_second_bound() {
        assert_eq!(permanent_error(Duration::from_secs(120)), RETRY_LIMIT);
    }

    #[test]
    fn sharing_retries_respect_the_enclosing_deadline() {
        assert_eq!(
            permanent_error(Duration::from_millis(1)),
            Duration::from_millis(1)
        );
    }
}
