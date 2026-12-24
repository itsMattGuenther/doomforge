//! Just enough HTTP to talk to the engine on this computer.
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    time::Duration,
};

/// One request to the model.
pub struct Question<'a> {
    pub prompt: &'a str,
    pub tokens: u32,
    pub seed: u32,
    pub temperature: f64,
    /// Always write the full number of tokens, so every test does the same amount of work.
    pub fill: bool,
    /// It may remember what it read before, so only the writing counts.
    pub remember: bool,
}

#[derive(Default)]
pub struct Answer {
    pub text: String,
    pub write_n: f64,
    pub write_ms: f64,
    pub read_n: f64,
    pub read_ms: f64,
    pub guessed: u64,
    pub right: u64, // how many of those guesses were right
}

fn send(port: u16, method: &str, path: &str, body: &str, wait: Duration) -> io::Result<(bool, Box<dyn BufRead>)> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2))?;
    s.set_read_timeout(Some(wait))?;
    write!(s, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())?;
    let mut reply = BufReader::new(s);
    let (mut status, mut chunked) = (String::new(), false);
    reply.read_line(&mut status)?;
    loop {
        let mut line = String::new();
        if reply.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        chunked |= line.to_lowercase().starts_with("transfer-encoding: chunked");
    }
    let body: Box<dyn BufRead> = if chunked { Box::new(BufReader::new(Chunked { inner: reply, left: 0 })) } else { Box::new(reply) };
    Ok((status.contains(" 200 "), body))
}

/// A whole reply as JSON, or None when anything goes wrong.
pub fn post(port: u16, path: &str, body: &Value) -> Option<Value> {
    let (ok, mut reply) = send(port, "POST", path, &body.to_string(), Duration::from_secs(20)).ok()?;
    let mut text = String::new();
    reply.read_to_string(&mut text).ok()?;
    serde_json::from_str(&text).ok().filter(|_| ok)
}

/// Has it loaded the model?
pub fn healthy(port: u16) -> bool {
    send(port, "GET", "/health", "", Duration::from_secs(2)).is_ok_and(|r| r.0)
}

/// Puts a message the way this model expects it in a chat. Plain text if the engine can't.
pub fn as_chat(port: u16, message: &str) -> String {
    let reply = post(port, "/apply-template", &json!({ "messages": [{ "role": "user", "content": message }] }));
    reply.and_then(|r| r["prompt"].as_str().map(String::from)).unwrap_or(format!("{message}\n\n"))
}

/// Asks, and streams the answer so the screen can show the real speed while it runs.
pub fn ask(port: u16, q: &Question, live: &mut dyn FnMut(f64)) -> Result<Answer, String> {
    let body = json!({
        "prompt": q.prompt, "n_predict": q.tokens, "ignore_eos": q.fill, "cache_prompt": q.remember,
        "temperature": q.temperature, "seed": q.seed, "stream": true, "timings_per_token": true,
    });
    let (ok, reply) = send(port, "POST", "/completion", &body.to_string(), Duration::from_secs(900)).map_err(|e| e.to_string())?;
    if !ok {
        return Err("llama-server refused the question".into());
    }
    let mut text = String::new();
    for line in reply.lines() {
        let line = line.map_err(|e| e.to_string())?;
        let Some(event) = line.strip_prefix("data: ").and_then(|d| serde_json::from_str::<Value>(d).ok()) else { continue };
        text += event["content"].as_str().unwrap_or("");
        let n = |key: &str| event["timings"][key].as_f64().unwrap_or(0.0);
        if event["stop"] == true {
            return Ok(Answer {
                text,
                write_n: n("predicted_n"),
                write_ms: n("predicted_ms"),
                read_n: n("prompt_n"),
                read_ms: n("prompt_ms"),
                guessed: n("draft_n") as u64,
                right: n("draft_n_accepted") as u64,
            });
        }
        if n("predicted_n") > 8.0 {
            live(n("predicted_per_second"));
        }
    }
    Err("llama-server stopped in the middle of an answer".into())
}

/// Undoes HTTP chunked transfer encoding.
struct Chunked<R> {
    inner: R,
    left: usize,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.left == 0 {
            let mut line = String::new();
            if self.inner.read_line(&mut line)? == 0 {
                return Ok(0);
            }
            let size = line.trim().split(';').next().unwrap_or("");
            if size.is_empty() {
                continue; // the line break after a chunk
            }
            self.left = usize::from_str_radix(size, 16).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            if self.left == 0 {
                return Ok(0);
            }
        }
        let want = buf.len().min(self.left);
        let n = self.inner.read(&mut buf[..want])?;
        self.left -= n;
        if n == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(n) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_replies_are_joined() {
        let raw = b"5\r\nhello\r\n7;x=1\r\n, world\r\n0\r\n\r\n";
        let mut out = String::new();
        Chunked { inner: BufReader::with_capacity(3, &raw[..]), left: 0 }.read_to_string(&mut out).unwrap();
        assert_eq!(out, "hello, world");
    }
}
