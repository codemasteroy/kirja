//! The helper program that runs the model.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use base64::Engine;
use serde::Serialize;

use crate::protocol::{Answer, Question, Ready, Start};

const START_TIMEOUT: Duration = Duration::from_secs(180);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);

/// The helper, if it is next to this program.
pub fn helper_path() -> Option<PathBuf> {
    let name = format!("kirja-model{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::current_exe().ok()?.parent()?.join(name);
    path.is_file().then_some(path)
}

/// A running helper. It ends when this is dropped.
pub struct ModelProcess {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    start: Start,
}

impl ModelProcess {
    /// Start `helper` and wait until it has read the model and the instructions.
    pub fn start(helper: &Path, start: Start) -> Result<Self, String> {
        let mut command = Command::new(helper);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("Mallia ei voitu käynnistää: {e}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("Mallia ei voitu käynnistää.".into());
        };
        // Reads in its own thread, because a pipe has no timeout.
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut process = Self {
            child,
            stdin,
            lines,
            start,
        };
        let start = process.start.clone();
        process.send(&start)?;
        match process.receive(START_TIMEOUT)? {
            Ready::Ready => Ok(process),
            Ready::Error(e) => Err(format!("Mallia ei voitu käynnistää: {e}")),
        }
    }

    /// Whether this was started with `start` and still runs.
    pub fn is_for(&mut self, start: &Start) -> bool {
        self.start == *start && matches!(self.child.try_wait(), Ok(None))
    }

    /// The process ID, for measuring it.
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// The choice for `text`, and its confidence in thousandths.
    pub fn choose(&mut self, text: String) -> Result<(String, u16), String> {
        match self.ask(&Question::Choose(text))? {
            // The helper can't give anything else, but the account goes to the ledger.
            Answer::Choice { choice, confidence } if self.start.choices.contains(&choice) => {
                Ok((choice, confidence))
            }
            other => Err(unexpected(other)),
        }
    }

    /// What `request` asks for from a JPEG or PNG.
    pub fn read_photo(&mut self, image: &[u8], request: &str) -> Result<String, String> {
        let question = Question::Read {
            image: base64::engine::general_purpose::STANDARD.encode(image),
            request: request.to_string(),
        };
        match self.ask(&question)? {
            Answer::Text(text) => Ok(text),
            other => Err(unexpected(other)),
        }
    }

    fn ask(&mut self, question: &Question) -> Result<Answer, String> {
        self.send(question)?;
        self.receive(ANSWER_TIMEOUT)
    }

    fn send(&mut self, value: &impl Serialize) -> Result<(), String> {
        let mut line = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        line.push(b'\n');
        self.stdin.write_all(&line).map_err(|_| stopped())
    }

    /// The next line of the helper. After an error the helper is ended: a late answer must not be
    /// taken for that of the next question.
    fn receive<T: serde::de::DeserializeOwned>(&mut self, timeout: Duration) -> Result<T, String> {
        self.lines
            .recv_timeout(timeout)
            .ok()
            .and_then(|line| serde_json::from_str(&line).ok())
            .ok_or_else(|| {
                let _ = self.child.kill();
                stopped()
            })
    }
}

fn stopped() -> String {
    "Malli lakkasi vastaamasta. Muisti saattoi loppua. Sulje muita ohjelmia ja yritä uudelleen."
        .into()
}

fn unexpected(answer: Answer) -> String {
    match answer {
        Answer::Error(e) => format!("Malli ei osannut vastata: {e}"),
        _ => "Malli antoi vastauksen, jota ei kysytty.".into(),
    }
}

impl Drop for ModelProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A helper that gives `answers`, one for each line it gets.
    fn helper(dir: &Path, answers: &[&str]) -> PathBuf {
        let path = dir.join("helper.sh");
        let says: String = answers
            .iter()
            .map(|a| format!("read -r line; echo '{a}'\n"))
            .collect();
        std::fs::write(&path, format!("#!/bin/sh\n{says}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn start() -> Start {
        Start {
            model: "m".into(),
            projector: None,
            instructions: "i".into(),
            choices: vec!["4000".into()],
        }
    }

    #[test]
    fn only_accounts_of_the_ledger_are_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let answers = [
            r#""Ready""#,
            r#"{"Choice":{"choice":"4000","confidence":950}}"#,
            r#"{"Choice":{"choice":"9999","confidence":999}}"#,
            r#"{"Error":"no"}"#,
            "not JSON",
        ];
        let mut p = ModelProcess::start(&helper(dir.path(), &answers), start()).unwrap();
        assert!(p.is_for(&start()));
        assert_eq!(p.choose("a".into()), Ok(("4000".into(), 950)));
        assert!(p.choose("b".into()).is_err());
        assert!(p.choose("c".into()).unwrap_err().ends_with("no"));
        assert_eq!(p.choose("d".into()), Err(stopped()));
        assert_eq!(p.choose("e".into()), Err(stopped()));
        p.child.wait().unwrap();
        assert!(!p.is_for(&start()));
    }

    #[test]
    fn a_failed_start_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let error = |answers: &[&str]| {
            ModelProcess::start(&helper(dir.path(), answers), start())
                .err()
                .unwrap()
        };
        assert!(error(&[r#"{"Error":"no memory"}"#]).contains("no memory"));
        assert_eq!(error(&[]), stopped());
        assert!(ModelProcess::start(&dir.path().join("missing"), start()).is_err());
    }
}
