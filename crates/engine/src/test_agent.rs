//! A fake guest agent for tests: answers each command from a closure.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::time::Duration;

use qmp::ga::{GuestAgent, Timed};
use serde_json::{Value, json};

type Answer = Box<dyn FnMut(&str, &Value) -> Value>;

/// A fake guest agent: answers each request line with `answer(command, arguments)`,
/// a whole reply (`{"return": ...}` or `{"error": ...}`).
pub(crate) struct Stream {
    answer: Answer,
    written: Vec<u8>,
    replies: VecDeque<u8>,
}

impl Write for Stream {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.written.extend_from_slice(data);
        while let Some(at) = self.written.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.written.drain(..=at).collect();
            let delimited = line.first() == Some(&0xFF);
            let text = if delimited { &line[1..] } else { &line[..] };
            let request: Value = serde_json::from_slice(text).unwrap();
            let name = request["execute"].as_str().unwrap().to_owned();
            let reply = if name == "guest-sync-delimited" {
                json!({"return": request["arguments"]["id"]})
            } else {
                (self.answer)(&name, &request["arguments"])
            };
            if delimited {
                self.replies.push_back(0xFF);
            }
            self.replies.extend(serde_json::to_vec(&reply).unwrap());
            self.replies.push_back(b'\n');
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = buffer.len().min(self.replies.len());
        for (to, from) in buffer.iter_mut().zip(self.replies.drain(..n)) {
            *to = from;
        }
        Ok(n)
    }
}

impl Timed for Stream {
    fn set_read_deadline(&mut self, _left: Duration) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn agent(answer: impl FnMut(&str, &Value) -> Value + 'static) -> GuestAgent<Stream> {
    let stream = Stream {
        answer: Box::new(answer),
        written: Vec::new(),
        replies: VecDeque::new(),
    };
    GuestAgent::sync(stream, Duration::from_secs(1), 7).unwrap()
}
