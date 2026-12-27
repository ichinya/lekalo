use lekalo_contract_gates::{checkout_binary, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

const FRAME_LIMIT: u64 = 4 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(15);

pub(super) fn binary() -> Result<PathBuf> {
    if let Some(binary) = std::env::var_os("LEKALO_MCP_BIN") {
        return Ok(std::path::absolute(binary)?);
    }
    checkout_binary()
}

pub(super) struct Session {
    child: Child,
    input: Option<ChildStdin>,
    inbox: Receiver<std::result::Result<Value, String>>,
    stderr: Receiver<std::io::Result<String>>,
    frames: Vec<Value>,
    next_id: u64,
}

impl Session {
    pub(super) fn spawn(command: &mut Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (sender, inbox) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut bytes = Vec::new();
            loop {
                bytes.clear();
                let frame = match reader
                    .by_ref()
                    .take(FRAME_LIMIT + 1)
                    .read_until(b'\n', &mut bytes)
                {
                    Ok(0) => break,
                    Ok(_) if bytes.len() as u64 > FRAME_LIMIT => {
                        Err("MCP response exceeded the frame limit".into())
                    }
                    Ok(_) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                let invalid = frame.is_err();
                if sender.send(frame).is_err() || invalid {
                    break;
                }
            }
        });
        let (stderr_sender, stderr_result) = mpsc::channel();
        thread::spawn(move || {
            let capture = || -> std::io::Result<String> {
                let mut bytes = Vec::new();
                stderr.take(FRAME_LIMIT + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 > FRAME_LIMIT {
                    return Err(std::io::Error::other("MCP stderr exceeded the frame limit"));
                }
                Ok(String::from_utf8_lossy(&bytes).into_owned())
            };
            let _ = stderr_sender.send(capture());
        });
        Ok(Self {
            child,
            input,
            inbox,
            stderr: stderr_result,
            frames: Vec::new(),
            next_id: 0,
        })
    }

    pub(super) fn frames(&self) -> &[Value] {
        &self.frames
    }

    pub(super) fn send(&mut self, frame: &Value) -> Result<()> {
        let input = self.input.as_mut().ok_or("MCP input is closed")?;
        serde_json::to_writer(&mut *input, frame)?;
        input.write_all(b"\n")?;
        input.flush()?;
        Ok(())
    }

    pub(super) fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        self.wait_for(self.frames.len(), |frame| frame["id"] == id)
    }

    pub(super) fn wait_for(
        &mut self,
        start: usize,
        accept: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        let deadline = Instant::now() + WAIT;
        if let Some(frame) = self.frames[start..].iter().find(|frame| accept(frame)) {
            return Ok(frame.clone());
        }
        loop {
            let frame = self
                .inbox
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|error| format!("MCP notification/response deadline: {error}"))??;
            let matched = accept(&frame);
            self.frames.push(frame);
            if matched {
                return Ok(self.frames.last().unwrap().clone());
            }
        }
    }

    pub(super) fn finish(mut self) -> Result<Vec<Value>> {
        self.input.take();
        let status = self
            .child
            .wait_timeout(WAIT)?
            .ok_or("MCP server did not exit after EOF")?;
        let deadline = Instant::now() + WAIT;
        loop {
            match self
                .inbox
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(frame) => self.frames.push(frame?),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => return Err("MCP stdout did not close".into()),
            }
        }
        let stderr = self
            .stderr
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
        if !status.success() {
            return Err(format!("MCP server exited with {status}: {stderr}").into());
        }
        Ok(std::mem::take(&mut self.frames))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.input.take();
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
