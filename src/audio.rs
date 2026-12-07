//! Microphone capture.
//!
//! Rather than linking against ALSA/PulseAudio directly, we spawn a standard
//! recorder (`arecord`, or `pw-record` on PipeWire-only systems) that writes
//! raw 16 kHz mono signed 16-bit PCM to stdout, and read from its pipe. This
//! keeps the build free of audio dev headers and works with whatever audio
//! stack the desktop uses.

use std::io::{self, Read};
use std::process::{Child, ChildStdout, Command, Stdio};

pub const SAMPLE_RATE: u32 = 16_000;

pub struct Microphone {
    child: Child,
    stdout: ChildStdout,
    byte_buf: Vec<u8>,
}

impl Microphone {
    /// Starts recording from `device` (or the system default).
    pub fn open(device: Option<&str>) -> io::Result<Self> {
        let rate = SAMPLE_RATE.to_string();
        let candidates: Vec<Command> = vec![
            {
                let mut c = Command::new("arecord");
                c.args(["-q", "-f", "S16_LE", "-c", "1", "-t", "raw", "-r", &rate]);
                if let Some(d) = device {
                    c.args(["-D", d]);
                }
                c
            },
            {
                let mut c = Command::new("pw-record");
                c.args(["--rate", &rate, "--channels", "1", "--format", "s16"]);
                if let Some(d) = device {
                    c.args(["--target", d]);
                }
                c.arg("-");
                c
            },
        ];

        let mut last_err = io::Error::new(io::ErrorKind::NotFound, "no recorder found");
        for mut cmd in candidates {
            match cmd.stdout(Stdio::piped()).stdin(Stdio::null()).spawn() {
                Ok(mut child) => {
                    let stdout = child.stdout.take().expect("stdout is piped");
                    return Ok(Self {
                        child,
                        stdout,
                        byte_buf: Vec::new(),
                    });
                }
                Err(e) => last_err = e,
            }
        }
        Err(io::Error::new(
            last_err.kind(),
            format!("could not start `arecord` or `pw-record` ({last_err}); install alsa-utils or pipewire-utils"),
        ))
    }

    /// Fills `samples` completely with audio. Blocks until enough audio is available.
    pub fn read(&mut self, samples: &mut [i16]) -> io::Result<()> {
        self.byte_buf.resize(samples.len() * 2, 0);
        self.stdout.read_exact(&mut self.byte_buf).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                io::Error::new(
                    e.kind(),
                    "the recorder process stopped (is a microphone connected?)",
                )
            } else {
                e
            }
        })?;
        let (pairs, _) = self.byte_buf.as_chunks::<2>();
        for (s, b) in samples.iter_mut().zip(pairs) {
            *s = i16::from_le_bytes(*b);
        }
        Ok(())
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
