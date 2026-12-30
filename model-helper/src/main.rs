//! Runs a language model for kirja. The app starts this with pipes and talks as in
//! [`kirja_suggest::protocol`]. A model takes gigabytes of memory and is C++, so it is kept out of
//! the app: when this ends, whatever the reason, the memory is free and the app goes on.
//!
//! It opens only the model files it is given. It has no network code.

use std::io::{self, BufRead, Cursor, Write};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use base64::Engine;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use kirja_suggest::protocol::{Answer, Question, Ready, Start};
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::mtmd::{
    mtmd_default_marker, MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText,
};
use llama_cpp_2::token::LlamaToken;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const CONTEXT_TOKENS: u32 = 8192;
const BATCH_TOKENS: usize = 256;
/// The rest of the context is for the question.
const MAX_INSTRUCTION_TOKENS: usize = 6000;
const MAX_TEXT_CHARS: usize = 1000;
/// Such as emoji can take several tokens each. The rest is for an image and the answer about it.
const MAX_TEXT_TOKENS: usize = 1500;
/// Receipts are at most 20 MB, and Base64 makes them a third larger.
const MAX_LINE_BYTES: u64 = 40 * 1024 * 1024;
const MAX_IMAGE_SIDE: u32 = 1536;
/// More threads than this don't make it faster, and leave none for other programs.
const MAX_THREADS: usize = 4;
/// End after this long without questions, so that the memory isn't held for nothing.
const MAX_IDLE: Duration = Duration::from_secs(180);

/// The sequence of tokens that starts with the instructions, and the one for images.
const INSTRUCTIONS: i32 = 0;
const IMAGE: i32 = 1;
const MAX_READ_TOKENS: usize = 80;

const ANSWER_START: &str = "<turn|>\n<|turn>model\n";
const CHOICE_START: &str = "<turn|>\n<|turn>model\nTili: ";
const ANSWER_END: &str = "<turn|>";

fn main() {
    let mut input = io::stdin().lock();
    let started = Instant::now();
    if let Err(e) = run(&mut input, started) {
        let _ = say(&Ready::Error(e.to_string()));
        std::process::exit(1);
    }
}

fn say(value: &impl serde::Serialize) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn next_line(input: &mut impl BufRead) -> Result<Option<String>> {
    let mut line = String::new();
    let read = io::Read::take(&mut *input, MAX_LINE_BYTES).read_line(&mut line)?;
    if read as u64 == MAX_LINE_BYTES {
        return Err("the line is too long".into());
    }
    Ok((read > 0).then_some(line))
}

fn run(input: &mut impl BufRead, started: Instant) -> Result<()> {
    let Some(line) = next_line(input)? else {
        return Ok(());
    };
    let start: Start = serde_json::from_str(&line)?;
    // llama.cpp writes a lot to stderr.
    let mut backend = LlamaBackend::init()?;
    backend.void_logs();
    let params = LlamaModelParams::default().with_n_gpu_layers(0);
    let model = LlamaModel::load_from_file(&backend, &start.model, &params)?;
    let mut chooser = Chooser::new(&backend, &model, &start)?;
    say(&Ready::Ready)?;

    // Milliseconds since `started`, or `u64::MAX` while answering.
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = move || started.elapsed().as_millis() as u64;
    LAST.store(now(), Relaxed);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        if now().saturating_sub(LAST.load(Relaxed)) > MAX_IDLE.as_millis() as u64 {
            std::process::exit(0);
        }
    });
    while let Some(line) = next_line(input)? {
        LAST.store(u64::MAX, Relaxed);
        let answer =
            serde_json::from_str(&line)
                .map_err(Into::into)
                .and_then(|q: Question| match q {
                    Question::Choose(text) => chooser.choose(&text),
                    Question::Read { image, request } => chooser.read_image(&image, &request),
                });
        say(&answer.unwrap_or_else(|e| Answer::Error(e.to_string())))?;
        LAST.store(now(), Relaxed);
    }
    Ok(())
}

struct Chooser<'m> {
    model: &'m LlamaModel,
    context: LlamaContext<'m>,
    images: Option<MtmdContext>,
    /// The tokens of each choice, and of the end of the answer after it.
    choices: Vec<(String, Vec<LlamaToken>)>,
    /// How many tokens the instructions take.
    kept: usize,
}

impl<'m> Chooser<'m> {
    fn new(backend: &LlamaBackend, model: &'m LlamaModel, start: &Start) -> Result<Self> {
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(MAX_THREADS) as i32;
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
            .with_n_batch(BATCH_TOKENS as u32)
            .with_n_ubatch(BATCH_TOKENS as u32)
            .with_n_threads(threads)
            .with_n_threads_batch(threads)
            // Without this the instructions can't be kept between questions.
            .with_swa_full(true)
            .with_n_seq_max(2)
            .with_kv_unified(true);
        let context = model.new_context(backend, params)?;
        let images = match &start.projector {
            Some(path) => {
                let params = MtmdContextParams {
                    use_gpu: false,
                    print_timings: false,
                    // With 140, small print is misread. With 560, a photo takes over 30 seconds.
                    image_max_tokens: 280,
                    n_threads: threads,
                    ..Default::default()
                };
                Some(MtmdContext::init_from_file(path, model, &params)?)
            }
            None => None,
        };
        let mut chooser = Self {
            model,
            context,
            images,
            choices: Vec::new(),
            kept: 0,
        };
        let end = chooser.special(ANSWER_END);
        chooser.choices = start
            .choices
            .iter()
            .map(|c| (c.clone(), [chooser.plain(c), end.clone()].concat()))
            .collect();
        if chooser.choices.is_empty() {
            return Err("no choices".into());
        }
        let mut tokens = model.vocab().tokenize(b"<|turn>user\n", true, true);
        tokens.extend(chooser.plain(&start.instructions));
        if tokens.len() > MAX_INSTRUCTION_TOKENS {
            return Err("the chart of accounts is too large for the model".into());
        }
        chooser.read(&tokens, 0, INSTRUCTIONS)?;
        chooser.kept = tokens.len();
        Ok(chooser)
    }

    /// The tokens of text from the ledger. It can't contain the control tokens of the model.
    fn plain(&self, text: &str) -> Vec<LlamaToken> {
        self.model.vocab().tokenize(text.as_bytes(), false, false)
    }

    fn special(&self, text: &str) -> Vec<LlamaToken> {
        self.model.vocab().tokenize(text.as_bytes(), false, true)
    }

    /// Read `tokens` from position `from`. Returns the place of the last one in the last batch, for
    /// its probabilities.
    fn read(&mut self, tokens: &[LlamaToken], from: usize, sequence: i32) -> Result<i32> {
        let mut batch = LlamaBatch::new(BATCH_TOKENS, 1);
        let mut position = i32::try_from(from)?;
        let mut left = tokens.len();
        for part in tokens.chunks(BATCH_TOKENS) {
            batch.clear();
            for token in part {
                left -= 1;
                batch.add(*token, position, &[sequence], left == 0)?;
                position += 1;
            }
            self.context.decode(&mut batch)?;
        }
        Ok(batch.n_tokens() - 1)
    }

    /// Free the context for the next question. Only the instructions are kept.
    fn forget_question(&mut self) -> Result<()> {
        let kept = u32::try_from(self.kept)?;
        self.context
            .clear_kv_cache_seq(Some(INSTRUCTIONS as u32), Some(kept), None)?;
        self.context
            .clear_kv_cache_seq(Some(IMAGE as u32), None, None)?;
        Ok(())
    }

    fn choose(&mut self, text: &str) -> Result<Answer> {
        self.forget_question()?;
        let text: String = text.chars().take(MAX_TEXT_CHARS).collect();
        let mut position = self.kept;
        let mut tokens = self.plain(&text);
        tokens.truncate(MAX_TEXT_TOKENS);
        tokens.extend(self.special(CHOICE_START));
        let mut place = self.read(&tokens, position, INSTRUCTIONS)?;
        position += tokens.len();

        // Follow the most probable tokens of those that lead to a choice.
        let mut possible: Vec<usize> = (0..self.choices.len()).collect();
        let mut probability = 1.0;
        for depth in 0.. {
            let mut next: Vec<LlamaToken> = possible
                .iter()
                .filter_map(|i| self.choices[*i].1.get(depth).copied())
                .collect();
            next.sort_unstable_by_key(|t| t.0);
            next.dedup();
            let logits = self.context.get_logits_ith(place);
            let logit = |t: &LlamaToken| logits[t.0 as usize];
            let Some(best) = next
                .iter()
                .copied()
                .max_by(|a, b| logit(a).total_cmp(&logit(b)))
            else {
                break;
            };
            let top = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let sum: f64 = logits.iter().map(|l| f64::from(l - top).exp()).sum();
            probability *= f64::from(logit(&best) - top).exp() / sum;
            possible.retain(|i| self.choices[*i].1.get(depth) == Some(&best));
            // The end of the answer matters only if a longer choice starts with a shorter one.
            if possible.len() == 1 && self.choices[possible[0]].1.len() <= depth + 2 {
                break;
            }
            place = self.read(&[best], position, INSTRUCTIONS)?;
            position += 1;
        }
        let choice = possible.first().ok_or("no choice")?;
        Ok(Answer::Choice {
            choice: self.choices[*choice].0.clone(),
            confidence: (probability * 1000.0).clamp(0.0, 1000.0) as u16,
        })
    }

    /// The model's answer to `request` about an image.
    fn read_image(&mut self, base64: &str, request: &str) -> Result<Answer> {
        let bytes = base64::engine::general_purpose::STANDARD.decode(base64)?;
        let image = decode_image(&bytes)?.into_rgb8();
        self.forget_question()?;
        let bitmap = MtmdBitmap::from_image_data(image.width(), image.height(), &image)?;
        let images = self.images.as_mut().ok_or("no model for images")?;
        let text = MtmdInputText {
            text: format!("<|turn>user\n{}\n", mtmd_default_marker()),
            add_special: true,
            parse_special: true,
        };
        let chunks = images.tokenize(text, &[&bitmap])?;
        let batch = BATCH_TOKENS as i32;
        let end = chunks.eval_chunks(images, &mut self.context, 0, IMAGE, batch, false)?;
        let mut position = usize::try_from(end)?;

        let mut tokens = self.plain(request);
        tokens.extend(self.special(ANSWER_START));
        let mut answer = Vec::new();
        for _ in 0..MAX_READ_TOKENS {
            let place = self.read(&tokens, position, IMAGE)?;
            position += tokens.len();
            let logits = self.context.get_logits_ith(place);
            let best = (0..).zip(logits).max_by(|a, b| a.1.total_cmp(b.1));
            let token = LlamaToken(best.ok_or("no answer")?.0);
            let vocab = self.model.vocab();
            if vocab.is_eog(token) || vocab.is_control(token) {
                break;
            }
            answer.extend(vocab.token_to_piece(token, false, None));
            tokens = vec![token];
        }
        Ok(Answer::Text(String::from_utf8_lossy(&answer).into_owned()))
    }
}

/// Receipts can come from anyone, so they are decoded here and not by the C++ code.
fn decode_image(bytes: &[u8]) -> Result<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    if image.width().max(image.height()) > MAX_IMAGE_SIDE {
        image = image.thumbnail(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE);
    }
    image.apply_orientation(orientation);
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_decoded_within_limits() {
        let mut png = Vec::new();
        DynamicImage::new_rgb8(3000, 10)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(decode_image(&png).unwrap().width(), MAX_IMAGE_SIDE);
        assert!(decode_image(&png[..png.len() / 2]).is_err());
        assert!(decode_image(b"%PDF-1.7").is_err());
        let mut wide = Vec::new();
        DynamicImage::new_luma8(20_001, 1)
            .write_to(&mut Cursor::new(&mut wide), image::ImageFormat::Png)
            .unwrap();
        assert!(decode_image(&wide).is_err());
    }

    #[test]
    fn a_line_has_a_limit() {
        assert_eq!(next_line(&mut &b""[..]).unwrap(), None);
        let long = vec![b' '; MAX_LINE_BYTES as usize + 1];
        assert!(next_line(&mut &long[..]).is_err());
    }
}
