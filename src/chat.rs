use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crate::config::{timestamp, Config};
use crate::roster::Frame;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{decode, say, Incoming};

    #[test]
    fn chat_packets() {
        assert_eq!(say("hi"), b"\x22\0hi\0");
        assert_eq!(
            decode(b"\x06\0\x40hi\0"),
            Some(Incoming::Chat {
                id: -1,
                team: 0,
                text: "hi".into()
            })
        );
        assert_eq!(decode(b"\x06\0\x40hi"), None);
    }

    #[test]
    fn chat_output() {
        let event = Event::message(None, 7, 0, "merhaba\n\x1b".into());
        assert!(event.line(false).ends_with("#7: merhaba"));
        let json: serde_json::Value = serde_json::from_str(&event.line(true)).unwrap();
        assert_eq!(json["id"], 7);
        assert_eq!(json["text"], "merhaba");
    }
}

#[derive(Debug)]
pub struct Event {
    kind: &'static str,
    id: i32,
    name: Option<String>,
    team: i32,
    text: String,
}

fn clean(mut s: String) -> String {
    s.retain(|c| !c.is_control());
    s
}

impl Event {
    pub fn message(frame: Option<&Frame>, id: i32, team: i32, text: String) -> Self {
        Self {
            kind: if id == -1 { "server" } else { "chat" },
            name: frame.and_then(|f| f.name(id)).map(clean),
            id,
            team,
            text: clean(text),
        }
    }

    pub fn presence(frame: &Frame, id: i32, kind: &'static str) -> Self {
        Self {
            kind,
            ..Self::message(Some(frame), id, 0, String::new())
        }
    }

    fn line(&self, json: bool) -> String {
        let time = timestamp();
        if json {
            return serde_json::json!({
                "time": time, "type": self.kind, "id": self.id,
                "name": self.name, "team": self.team, "text": self.text
            })
            .to_string();
        }
        let name = self.name.clone().unwrap_or_else(|| format!("#{}", self.id));
        let text = match self.kind {
            "join" => format!("*** {name} joined"),
            "leave" => format!("*** {name} left"),
            "server" => format!("*** {}", self.text),
            _ => {
                let channel = match self.team {
                    0 => "",
                    1 => "[team] ",
                    2 => "[to] ",
                    3 => "[from] ",
                    _ => "[other] ",
                };
                format!("{channel}{name}: {}", self.text)
            }
        };
        format!("[{time}] {text}")
    }
}

pub struct Chat {
    input: Receiver<String>,
    log: Option<File>,
    json: bool,
}

impl Chat {
    pub fn open(cfg: &Config) -> io::Result<Self> {
        let log = cfg
            .log
            .as_ref()
            .map(|path| OpenOptions::new().create(true).append(true).open(path))
            .transpose()?;
        let (tx, input) = mpsc::sync_channel(8);
        thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            input,
            log,
            json: cfg.json,
        })
    }

    pub fn read_line(&self) -> Option<String> {
        let line = self.input.try_recv().ok()?;
        if line.contains('\0') || line.chars().count() > 256 || line.len() > 512 {
            error!("Invalid chat line or message too long");
            return None;
        }
        (!line.trim().is_empty()).then_some(line)
    }

    pub fn write(&mut self, events: &[Event]) -> io::Result<()> {
        for event in events {
            let line = event.line(self.json);
            writeln!(io::stdout().lock(), "{line}")?;
            if let Some(log) = &mut self.log {
                writeln!(log, "{line}")?;
            }
        }
        Ok(())
    }
}
