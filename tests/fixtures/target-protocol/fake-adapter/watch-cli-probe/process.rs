use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(10);

enum ReadEvent {
    Line(Vec<u8>),
    StdoutEnd,
    StderrEnd(Vec<u8>),
    Error(io::Error),
}

enum Line {
    Data(Vec<u8>),
    Alarm,
    End,
}

/// Keep reading both pipes while the main thread applies edits at stream barriers.
/// One deadline covers output collection and wait, even when a pipe stays open.
struct Process {
    child: Child,
    messages: Receiver<ReadEvent>,
    deadline: Instant,
    stderr: Option<Vec<u8>>,
    stdout_ended: bool,
}

impl Process {
    fn start(command: &mut Command, deadline: Instant, stderr_limit: usize) -> io::Result<Self> {
        remaining(deadline)?;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (sender, messages) = mpsc::sync_channel(4);
        let stdout_sender = sender.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                let next = match (&mut reader)
                    .take((OUTPUT_LIMIT + 1) as u64)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) => ReadEvent::StdoutEnd,
                    Ok(n) if n <= OUTPUT_LIMIT => {
                        if stdout_sender.send(ReadEvent::Line(line)).is_err() {
                            return;
                        }
                        continue;
                    }
                    Ok(_) => ReadEvent::Error(io::Error::other("stdout line limit")),
                    Err(error) => ReadEvent::Error(error),
                };
                let _ = stdout_sender.send(next);
                break;
            }
        });
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = match stderr
                .take((stderr_limit + 1) as u64)
                .read_to_end(&mut bytes)
            {
                Ok(n) if n <= stderr_limit => ReadEvent::StderrEnd(bytes),
                Ok(_) => ReadEvent::Error(io::Error::other("stderr limit")),
                Err(error) => ReadEvent::Error(error),
            };
            let _ = sender.send(result);
        });
        Ok(Self {
            child,
            messages,
            deadline,
            stderr: None,
            stdout_ended: false,
        })
    }

    fn next_line(&mut self, alarm: Option<Instant>) -> io::Result<Line> {
        while !self.stdout_ended || self.stderr.is_none() {
            let budget = remaining(self.deadline)?;
            let timeout = alarm.map_or(budget, |alarm| {
                budget.min(alarm.saturating_duration_since(Instant::now()))
            });
            let event = match self.messages.recv_timeout(timeout) {
                Err(RecvTimeoutError::Timeout)
                    if alarm.is_some_and(|alarm| alarm < self.deadline) =>
                {
                    return Ok(Line::Alarm)
                }
                Err(error) => return Err(io::Error::other(format!("CLI output: {error}"))),
                Ok(event) => event,
            };
            match event {
                ReadEvent::Line(line) => return Ok(Line::Data(line)),
                ReadEvent::StdoutEnd => self.stdout_ended = true,
                ReadEvent::StderrEnd(bytes) => self.stderr = Some(bytes),
                ReadEvent::Error(error) => return Err(error),
            }
        }
        Ok(Line::End)
    }

    fn finish(mut self) -> io::Result<(ExitStatus, Vec<u8>)> {
        let status = wait(&mut self.child, self.deadline)?;
        Ok((status, self.stderr.take().unwrap()))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // The CLI owns its adapter process groups. Reap the direct child on
        // every assertion, error, and timeout in this driver.
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "watch CLI deadline elapsed"))
}

fn wait(child: &mut Child, deadline: Instant) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        thread::sleep(remaining(deadline)?.min(POLL));
    }
}

pub fn consumer_failure(
    command: &mut Command,
    deadline: Instant,
    broken_reader: bool,
) -> io::Result<Duration> {
    const STDERR_LIMIT: u64 = 1024 * 1024;
    let start = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take();
    if broken_reader {
        drop(stdout.take());
    }
    let stderr = child.stderr.take().expect("piped stderr");
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.take(STDERR_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > STDERR_LIMIT {
            return Err(io::Error::other("stderr limit"));
        }
        Ok(bytes)
    });

    let status = wait(&mut child, deadline);
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    drop(stdout);
    let stderr = reader.join().expect("watch stderr reader")?;
    assert_eq!(
        status?.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    Ok(start.elapsed())
}

pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn assert_success(&self) {
        assert!(
            self.status.success(),
            "CLI {}\n{}\n{}",
            self.status,
            String::from_utf8_lossy(&self.stdout),
            String::from_utf8_lossy(&self.stderr)
        );
    }

    pub fn completed(&self) -> serde_json::Result<Option<Value>> {
        let mut completed = None;
        for line in self
            .stdout
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let event: Value = serde_json::from_slice(line)?;
            if event["event"] == "run-completed" && completed.is_none() {
                completed = Some(event);
            }
        }
        Ok(completed)
    }
}

pub fn capture(command: &mut Command, deadline: Instant) -> io::Result<Output> {
    let mut process = Process::start(command, deadline, OUTPUT_LIMIT)?;
    let mut stdout = Vec::new();
    while let Line::Data(line) = process.next_line(None)? {
        if stdout.len() + line.len() > OUTPUT_LIMIT {
            return Err(io::Error::other("stdout limit"));
        }
        stdout.extend(line);
    }
    let (status, stderr) = process.finish()?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

pub fn stream(
    command: &mut Command,
    deadline: Instant,
    stderr_limit: usize,
    on_event: impl FnMut(&Value) -> io::Result<()>,
) -> io::Result<usize> {
    let output = stream_with_status(command, deadline, stderr_limit, on_event)?;
    output.assert_exit(0);
    Ok(output.cancelled)
}

pub struct StreamResult {
    status: ExitStatus,
    stderr: Vec<u8>,
    cancelled: usize,
}

impl StreamResult {
    pub fn assert_exit(&self, code: i32) {
        assert_eq!(
            self.status.code(),
            Some(code),
            "watch {}: {}",
            self.status,
            String::from_utf8_lossy(&self.stderr)
        );
    }
}

pub fn stream_with_status(
    command: &mut Command,
    deadline: Instant,
    stderr_limit: usize,
    mut on_event: impl FnMut(&Value) -> io::Result<()>,
) -> io::Result<StreamResult> {
    stream_with_alarms(
        command,
        deadline,
        stderr_limit,
        |observation, _| match observation {
            Observation::Event(event) => on_event(event),
            Observation::Alarm => unreachable!("no alarm registered"),
        },
    )
}

pub enum Observation<'a> {
    Event(&'a Value),
    Alarm,
}

pub fn stream_with_alarms(
    command: &mut Command,
    deadline: Instant,
    stderr_limit: usize,
    mut observe: impl FnMut(Observation<'_>, &mut Option<Instant>) -> io::Result<()>,
) -> io::Result<StreamResult> {
    let mut process = Process::start(command, deadline, stderr_limit)?;
    let mut alarm = None;
    let mut sequence = 0;
    let mut runs = BTreeMap::new();
    let mut cancelled = 0;
    loop {
        let line = match process.next_line(alarm)? {
            Line::Data(line) => line,
            Line::Alarm => {
                alarm = None;
                observe(Observation::Alarm, &mut alarm)?;
                continue;
            }
            Line::End => break,
        };
        assert!(line.ends_with(b"\n"), "unterminated watch event");
        let event: Value = serde_json::from_slice(&line)?;
        sequence += 1;
        assert_eq!(event["sequence"], sequence);
        match event["event"].as_str() {
            Some("run-started") => assert!(runs
                .insert(event["runId"].as_u64().unwrap(), false)
                .is_none()),
            Some("run-completed" | "run-cancelled") => {
                let run = runs
                    .get_mut(&event["runId"].as_u64().unwrap())
                    .expect("run started");
                assert!(!*run, "repeated terminal event");
                *run = true;
                cancelled += usize::from(event["event"] == "run-cancelled");
            }
            _ => {}
        }
        observe(Observation::Event(&event), &mut alarm)?;
    }
    let (status, stderr) = process.finish()?;
    assert!(
        runs.values().all(|ended| *ended),
        "runs without a terminal event: {runs:?}"
    );
    Ok(StreamResult {
        status,
        stderr,
        cancelled,
    })
}
