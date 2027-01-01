//! Downloads the model files. Each is one fixed revision, and is used only if its SHA-256 is right.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Left free on the disk after the download.
const SPARE_BYTES: u64 = 1_000_000_000;
/// One request may take this long. After that the download goes on with a new one, so a connection
/// that has died doesn't stop it for good.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// The connection has died if nothing comes in this time.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(90);
const PART_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    pub name: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// A model the user can choose.
#[derive(Debug, Clone, Copy)]
pub struct Model {
    pub id: &'static str,
    pub file: ModelFile,
    /// The least confidence, in thousandths, of an answer that is shown. The model never says that it
    /// doesn't know. `examples/evaluate.rs` measures it with a real ledger.
    pub min_confidence: u16,
    /// The least memory of a computer that the model is offered on.
    pub min_memory_bytes: u64,
}

/// The models, the best first. `training/README.md` has their results.
pub const MODELS: [Model; 2] = [
    Model {
        id: "large",
        file: LARGE_MODEL,
        min_confidence: 900,
        // A computer sold with 8 GB shows less, because a part is kept for the graphics.
        min_memory_bytes: 7_000_000_000,
    },
    Model {
        id: "small",
        file: SMALL_MODEL,
        // With 900 it made more mistakes than the large model.
        min_confidence: 950,
        min_memory_bytes: 0,
    },
];

/// Gemma 4 E2B by Google, Apache 2.0, fine-tuned by us to choose accounts. Its page on
/// Hugging Face tells how.
const LARGE_MODEL: ModelFile = ModelFile {
    name: "kirja-gemma-4-E2B-Q4_0.gguf",
    url: "https://huggingface.co/kirjanpito/kirja-gemma-4-E2B-GGUF/resolve/7cb5b80f27b3495fd4a428dc9a08054aeb7b90f6/kirja-gemma-4-E2B-Q4_0.gguf",
    bytes: 2_620_370_464,
    sha256: "30a43bf4a7d8beee08a04ae433d6d891c27ee93a457d78476dfc0456a1820859",
};

/// FunctionGemma 270M by Google, under the Gemma Terms of Use, fine-tuned by us with the same examples.
const SMALL_MODEL: ModelFile = ModelFile {
    name: "kirja-functiongemma-270m-Q8_0.gguf",
    url: "https://huggingface.co/kirjanpito/kirja-functiongemma-270m-GGUF/resolve/734e587cff187594b43704b185100fad311e653b/kirja-functiongemma-270m-Q8_0.gguf",
    bytes: 291_557_920,
    sha256: "14b4c7b0a40f76b7b6bee86ca988a17d5bb9c88b24526ece58d7c6950da03d2c",
};

/// The models that read the text of photos: one finds the lines, and the other reads them. By
/// PaddleOCR, Apache 2.0. All language models use the same ones.
pub const PHOTO_READERS: [ModelFile; 2] = [
    ModelFile {
        name: "PP-OCRv5_mobile_det.onnx",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/resolve/e6f4fa85f00e168c862bc462aebca69eef9b3d3d/inference.onnx",
        bytes: 4_826_518,
        sha256: "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
    },
    ModelFile {
        name: "latin_PP-OCRv5_mobile_rec.onnx",
        url: "https://huggingface.co/PaddlePaddle/latin_PP-OCRv5_mobile_rec_onnx/resolve/89d3a50e2c27e2e7cceeab0e944c25c807d5db4f/inference.onnx",
        bytes: 8_042_023,
        sha256: "7888113072263cb471b93f66dd5e2ad70548dc526fa1ace760d0d973dd121498",
    },
];

/// The model of kirja 0.29, which isn't used any more.
const OLD_MODEL: &str = "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf";
/// What read photos before kirja 0.31.
const OLD_PHOTO_MODEL: &str = "mmproj-gemma-4-E2B-it-Q8_0.gguf";

/// The file and an unfinished download of it.
fn paths(dir: &Path, name: &str) -> [PathBuf; 2] {
    [dir.join(name), dir.join(format!("{name}.part"))]
}

/// Whether there is something of a model that kirja doesn't use any more.
pub fn has_old_model(dir: &Path) -> bool {
    paths(dir, OLD_MODEL).iter().any(|p| p.is_file())
}

/// Whether there is any file that kirja doesn't use any more.
pub fn has_old_files(dir: &Path) -> bool {
    has_old_model(dir) || paths(dir, OLD_PHOTO_MODEL).iter().any(|p| p.is_file())
}

/// Delete what kirja doesn't use any more.
pub fn delete_old_files(dir: &Path) -> Result<(), String> {
    [OLD_MODEL, OLD_PHOTO_MODEL]
        .iter()
        .flat_map(|name| paths(dir, name))
        .try_for_each(|p| remove_if_there(&p))
}

fn remove_if_there(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Mallia ei voitu poistaa: {e}"))
        }
        _ => Ok(()),
    }
}

impl ModelFile {
    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(self.name)
    }

    fn part_path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.part", self.name))
    }

    /// Whether the whole file is there. Its SHA-256 was checked when it got its name.
    pub fn is_installed(&self, dir: &Path) -> bool {
        fs::metadata(self.path(dir)).is_ok_and(|m| m.is_file() && m.len() == self.bytes)
    }

    /// How much of an unfinished download there is.
    pub fn downloaded_bytes(&self, dir: &Path) -> u64 {
        fs::metadata(self.part_path(dir)).map_or(0, |m| m.len())
    }

    /// Delete the file and an unfinished download of it.
    pub fn delete(&self, dir: &Path) -> Result<(), String> {
        remove_if_there(&self.path(dir))?;
        remove_if_there(&self.part_path(dir))
    }

    /// Download the file to `dir`, from where an earlier download ended. `progress` gets the bytes
    /// there are, and setting `cancel` ends the download.
    pub fn download(
        &self,
        dir: &Path,
        progress: &AtomicU64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if self.is_installed(dir) {
            return Ok(());
        }
        fs::create_dir_all(dir).map_err(write_error)?;
        let path = self.part_path(dir);
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(write_error)?;
        let mut hash = Sha256::new();
        let mut done = 0;
        let mut buffer = vec![0; PART_BYTES];
        if file.metadata().map_err(write_error)?.len() <= self.bytes {
            loop {
                let read = file.read(&mut buffer).map_err(write_error)?;
                if read == 0 {
                    break;
                }
                hash.update(&buffer[..read]);
                done += read as u64;
                check_cancel(cancel)?;
            }
        } else {
            restart(&mut file)?;
        }
        progress.store(done, Relaxed);
        if let Some(free) = crate::computer::free_disk_bytes(dir) {
            let needed = self.bytes - done + SPARE_BYTES;
            if free < needed {
                return Err(format!(
                    "Levyllä ei ole tarpeeksi tilaa. Vapauta vähintään {} Mt.",
                    (needed - free).div_ceil(1_000_000)
                ));
            }
        }

        let mut has_restarted = false;
        while done < self.bytes {
            let mut before = done;
            let received = self.receive(done);
            let mut last_received = Instant::now();
            let problem = loop {
                check_cancel(cancel)?;
                match received.recv_timeout(Duration::from_millis(200)) {
                    Ok(Received::Start { is_rest: true }) => {}
                    Ok(Received::Start { is_rest: false }) => {
                        restart(&mut file)?;
                        hash = Sha256::new();
                        done = 0;
                        progress.store(0, Relaxed);
                        // Only once, or a server that always starts again could go on forever.
                        if !has_restarted {
                            has_restarted = true;
                            before = 0;
                        }
                    }
                    Ok(Received::Part(part)) => {
                        done += part.len() as u64;
                        if done > self.bytes {
                            break "palvelin lähetti väärän tiedoston".into();
                        }
                        hash.update(&part);
                        file.write_all(&part).map_err(write_error)?;
                        progress.store(done, Relaxed);
                    }
                    Ok(Received::Refused(error)) => return Err(error),
                    Ok(Received::Broken(error)) => break error,
                    Err(RecvTimeoutError::Timeout) if last_received.elapsed() < SILENCE_TIMEOUT => {
                        continue;
                    }
                    Err(_) => break "yhteys katkesi".to_string(),
                }
                last_received = Instant::now();
            };
            if done > self.bytes || (done < self.bytes && done <= before) {
                return Err(download_error(problem));
            }
        }
        if hex::encode(hash.finalize()) != self.sha256 {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(
                "Ladattu malli ei ole oikea, joten se poistettiin. Yritä uudelleen.".into(),
            );
        }
        file.sync_all().map_err(write_error)?;
        drop(file);
        fs::rename(&path, self.path(dir)).map_err(write_error)
    }

    /// The file from byte `from`, received in another thread: a connection that has died can't be
    /// cancelled. The thread ends when the receiver is dropped or the connection times out.
    fn receive(&self, from: u64) -> Receiver<Received> {
        let (sender, receiver) = sync_channel(4);
        let file = *self;
        std::thread::spawn(move || {
            let mut body = match file.request(from) {
                Ok(body) => body,
                Err(error) => return sender.send(Received::Refused(error)),
            };
            let is_rest = body.is_rest;
            sender.send(Received::Start { is_rest })?;
            let mut buffer = vec![0; PART_BYTES];
            loop {
                match body.reader.read(&mut buffer) {
                    Ok(0) => return sender.send(Received::Broken("yhteys katkesi".into())),
                    Ok(read) => sender.send(Received::Part(buffer[..read].to_vec()))?,
                    Err(e) => return sender.send(Received::Broken(e.to_string())),
                }
            }
        });
        receiver
    }

    /// Ask for the file from byte `from`.
    fn request(&self, from: u64) -> Result<Body, String> {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_global(Some(REQUEST_TIMEOUT))
            .https_only(self.url.starts_with("https://"))
            // The file itself is on another server.
            .max_redirects(5)
            .http_status_as_error(false)
            .user_agent("kirja-desktop")
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into();
        let mut request = agent.get(self.url);
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request.call().map_err(|e| download_error(e.to_string()))?;
        let status = response.status().as_u16();
        let is_rest = match status {
            200 => from == 0,
            206 => {
                let range = response.headers().get("Content-Range");
                let starts = range
                    .and_then(|r| r.to_str().ok())
                    .is_some_and(|r| r.starts_with(&format!("bytes {from}-")));
                if !starts {
                    return Err(download_error("palvelin lähetti väärän osan".into()));
                }
                true
            }
            _ => return Err(download_error(format!("palvelin vastasi {status}"))),
        };
        Ok(Body {
            reader: Box::new(response.into_body().into_reader()),
            is_rest,
        })
    }
}

enum Received {
    /// Whether it continues from the byte that was asked for, and not from the beginning.
    Start {
        is_rest: bool,
    },
    Part(Vec<u8>),
    /// The server didn't give the file.
    Refused(String),
    /// The connection ended, maybe because all was received.
    Broken(String),
}

struct Body {
    reader: Box<dyn Read>,
    /// Continues from the byte that was asked for, and doesn't start from the beginning.
    is_rest: bool,
}

fn restart(file: &mut File) -> Result<(), String> {
    use std::io::Seek;
    file.set_len(0)
        .and_then(|()| file.rewind())
        .map_err(write_error)
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Relaxed) {
        return Err(CANCELLED.into());
    }
    Ok(())
}

/// The error of a download that the user stopped.
pub const CANCELLED: &str = "Lataus keskeytettiin.";

fn write_error(e: std::io::Error) -> String {
    format!("Mallia ei voitu tallentaa: {e}")
}

fn download_error(e: String) -> String {
    format!("Lataus ei onnistunut: {e}. Jo ladattu osa on tallessa.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    const CONTENT: &[u8] = b"0123456789abcdefghij";

    fn sha(content: &[u8]) -> &'static str {
        hex::encode(Sha256::digest(content)).leak()
    }

    /// Serves `CONTENT`. Each request gets at most `part` bytes, and `ranges` tells if the server
    /// can continue a download. Returns the address and the `Range` headers it got.
    fn serve(part: usize, ranges: bool) -> (String, std::sync::mpsc::Receiver<Option<usize>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/m", listener.local_addr().unwrap());
        let (sender, asked) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let from = BufReader::new(stream.try_clone().unwrap())
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|l| !l.is_empty())
                    .filter_map(|l| {
                        let l = l.to_lowercase();
                        l.strip_prefix("range: bytes=")?
                            .strip_suffix('-')?
                            .parse()
                            .ok()
                    })
                    .last();
                let _ = sender.send(from);
                let start = from.filter(|_| ranges).unwrap_or(0);
                let body = &CONTENT[start..(start + part).min(CONTENT.len())];
                let head = if start > 0 {
                    let end = CONTENT.len() - 1;
                    format!("206 Partial Content\r\nContent-Range: bytes {start}-{end}/20")
                } else {
                    "200 OK".into()
                };
                let _ = write!(stream, "HTTP/1.1 {head}\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(body);
            }
        });
        (url, asked)
    }

    fn file(url: String, sha256: &'static str) -> ModelFile {
        ModelFile {
            name: "m.gguf",
            url: url.leak(),
            bytes: CONTENT.len() as u64,
            sha256,
        }
    }

    fn download(file: &ModelFile, dir: &Path) -> Result<u64, String> {
        let progress = AtomicU64::new(0);
        file.download(dir, &progress, &AtomicBool::new(false))?;
        Ok(progress.into_inner())
    }

    #[test]
    fn a_broken_download_continues_where_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let (url, asked) = serve(8, true);
        let file = file(url, sha(CONTENT));
        fs::write(file.part_path(dir.path()), &CONTENT[..3]).unwrap();
        assert_eq!(download(&file, dir.path()), Ok(20));
        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [Some(3), Some(11), Some(19)]
        );
        assert_eq!(fs::read(file.path(dir.path())).unwrap(), CONTENT);
        assert!(file.is_installed(dir.path()));
        assert_eq!(file.downloaded_bytes(dir.path()), 0);
        // Nothing is asked for again.
        assert!(download(&file, dir.path()).is_ok());
        assert_eq!(asked.try_iter().count(), 0);
        file.delete(dir.path()).unwrap();
        file.delete(dir.path()).unwrap();
        assert!(!file.is_installed(dir.path()));
    }

    #[test]
    fn a_server_that_cannot_continue_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _asked) = serve(100, false);
        let file = file(url, sha(CONTENT));
        fs::write(file.part_path(dir.path()), b"xx").unwrap();
        assert_eq!(download(&file, dir.path()), Ok(20));
        assert_eq!(fs::read(file.path(dir.path())).unwrap(), CONTENT);
    }

    #[test]
    fn starting_again_is_not_taken_for_a_dead_connection() {
        let dir = tempfile::tempdir().unwrap();
        let (url, asked) = serve(8, false);
        let file = file(url, sha(CONTENT));
        fs::write(file.part_path(dir.path()), &CONTENT[..12]).unwrap();
        // Tries once more after the first 8 bytes, but not forever.
        assert!(download(&file, dir.path()).is_err());
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), [Some(12), Some(8)]);
        assert_eq!(file.downloaded_bytes(dir.path()), 8);
    }

    #[test]
    fn a_wrong_file_is_never_installed() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _asked) = serve(100, true);
        let wrong = file(url.clone(), sha(b"something else"));
        let err = download(&wrong, dir.path()).unwrap_err();
        assert!(err.contains("poistettiin"), "{err}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

        // More than there should be
        let short = ModelFile {
            bytes: 5,
            ..file(url, sha(&CONTENT[..5]))
        };
        assert!(download(&short, dir.path()).is_err());
        assert!(!short.is_installed(dir.path()));
    }

    #[test]
    fn a_cancelled_download_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = file("http://127.0.0.1:1/".into(), sha(CONTENT));
        fs::write(file.part_path(dir.path()), b"0123").unwrap();
        let result = file.download(dir.path(), &AtomicU64::new(0), &AtomicBool::new(true));
        assert_eq!(result, Err(CANCELLED.into()));
        assert_eq!(file.downloaded_bytes(dir.path()), 4);
        // No server
        assert!(download(&file, dir.path())
            .unwrap_err()
            .contains("tallessa"));
    }

    #[test]
    fn a_silent_server_does_not_hold_up_cancelling() {
        let dir = tempfile::tempdir().unwrap();
        // Accepts the connection and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/m", listener.local_addr().unwrap());
        let file = file(url, sha(CONTENT));
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        std::thread::scope(|s| {
            let download = s.spawn(|| file.download(dir.path(), &AtomicU64::new(0), &cancel));
            let _connection = listener.accept().unwrap();
            cancel.store(true, Relaxed);
            assert_eq!(download.join().unwrap(), Err(CANCELLED.into()));
        });
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn the_files_are_fixed_revisions() {
        for file in [LARGE_MODEL, SMALL_MODEL, PHOTO_READERS[0], PHOTO_READERS[1]] {
            assert_eq!(file.sha256.len(), 64);
            let revision = file.url.split("/resolve/").nth(1).unwrap();
            assert_eq!(revision.find('/'), Some(40), "{}", file.url);
            assert!(file.url.starts_with("https://huggingface.co/"));
        }
    }
}
