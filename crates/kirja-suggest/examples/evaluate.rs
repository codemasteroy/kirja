//! Measures the suggestions with a real ledger, on this computer. Nothing is sent anywhere and the
//! ledger is opened only for reading.
//!
//! ```bash
//! cargo run --release -p kirja-suggest --example evaluate -- \
//!     LEDGER.kirja target/release/kirja-model MODEL.gguf [--limit 300] [--details]
//! ```
//!
//! It goes through the purchases in the order of their dates. Each is first looked up in the
//! vouchers before it, as in the app, and the model is asked only about those that are not found.
//! The account that was booked is the right answer. Only totals are printed, but `--details` shows
//! the descriptions too.

use std::path::Path;
use std::time::Instant;

use kirja_core::{names_party, AccountType, Side, SimplePosting, Voucher, VoucherHistory};
use kirja_storage::LedgerStore;
use kirja_suggest::download::MODELS;
use kirja_suggest::process::ModelProcess;
use kirja_suggest::protocol::Start;
use kirja_suggest::{question, PurchaseAccounts};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Guess {
    is_right: bool,
    confidence: u16,
}

fn main() -> Result<()> {
    let mut paths = Vec::new();
    let (mut limit, mut details) = (300, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--limit" => limit = args.next().ok_or("--limit needs a number")?.parse()?,
            "--details" => details = true,
            _ => paths.push(arg),
        }
    }
    let [ledger, helper, model] = &paths[..] else {
        return Err("usage: evaluate LEDGER HELPER MODEL [--limit N] [--details]".into());
    };

    let store = LedgerStore::open_read_only(ledger)?;
    let accounts = store.list_accounts()?;
    let offered = PurchaseAccounts::new(&accounts).ok_or("the ledger has no expense accounts")?;
    let is_expense = |code: &str| {
        (accounts.iter()).any(|a| a.code == code && a.account_type == AccountType::Expense)
    };
    let mut vouchers: Vec<Voucher> = Vec::new();
    for fy in store.list_fiscal_years()? {
        vouchers.extend(store.list_vouchers(&fy.id, None, None)?);
    }
    vouchers.sort_by_key(|v| v.entry_date);
    let purchase = |v: &Voucher| {
        let account = &SimplePosting::of(v, Side::Credit)?.contra.account_code;
        (is_expense(account) && offered.codes.contains(account)).then(|| account.clone())
    };

    let (mut known, mut known_right) = (0, 0);
    let mut open = Vec::new();
    for (i, v) in vouchers.iter().enumerate() {
        let Some(booked) = purchase(v).filter(|_| v.corrects_voucher_id.is_none()) else {
            continue;
        };
        if known + open.len() >= limit {
            break;
        }
        let history = VoucherHistory::new(&vouchers[..i], &accounts, |v| {
            SimplePosting::of(v, Side::Credit).is_some()
        });
        match history.find(&v.description) {
            Some(earlier) => {
                known += 1;
                known_right += usize::from(purchase(earlier).as_ref() == Some(&booked));
            }
            None => open.push((v.description.as_str(), booked)),
        }
    }
    println!("Purchases: {}", known + open.len());
    println!(
        "From earlier vouchers: {known}, right {}",
        share(known_right, known)
    );
    println!("Open for the model: {}", open.len());
    if open.is_empty() {
        return Ok(());
    }

    let started = Instant::now();
    let mut process = ModelProcess::start(
        Path::new(helper),
        Start {
            model: model.clone(),
            photo_readers: None,
            instructions: offered.instructions.clone(),
            choices: offered.codes.clone(),
        },
    )?;
    println!("Start: {:.1} s", started.elapsed().as_secs_f32());
    let mut guesses = Vec::new();
    let (mut slowest, mut total) = (0, 0);
    for (text, booked) in &open {
        if !names_party(text) {
            continue;
        }
        let asked = Instant::now();
        let (choice, confidence) = process.choose(question(text))?;
        let took = asked.elapsed().as_millis();
        slowest = slowest.max(took);
        total += took;
        let is_right = choice == *booked;
        if details {
            let mark = if is_right { "right" } else { "WRONG" };
            println!("{mark}\t{confidence}\t{choice}\tbooked {booked}\t{text}");
        }
        guesses.push(Guess {
            is_right,
            confidence,
        });
    }
    println!("\nLeast confidence\tanswered\tright of those");
    let at = |least: u16| {
        let answered: Vec<_> = guesses.iter().filter(|g| g.confidence >= least).collect();
        let right = answered.iter().filter(|g| g.is_right).count();
        (answered.len(), right)
    };
    for least in [0, 500, 700, 800, 900, 950, 990] {
        let (answered, right) = at(least);
        println!(
            "{least}\t{}\t{}",
            share(answered, open.len()),
            share(right, answered)
        );
    }
    let average = total / (guesses.len().max(1) as u128);
    println!("\nTime for each: {average} ms on average, {slowest} ms at most");
    let memory = peak_memory_mb(process.id());
    match memory {
        Some(mb) => println!("Peak memory of the model: {mb} MB"),
        None => println!("Peak memory of the model: only measured on Linux"),
    }

    // Another file is measured like the large model.
    let known_model = (MODELS.iter()).find(|m| Path::new(model).ends_with(m.file.name));
    let least = known_model.unwrap_or(&MODELS[0]).min_confidence;
    let (answered, right) = at(least);
    let passed = |ok| if ok { "yes" } else { "NO" };
    println!("\nWith the app's least confidence {least}:");
    println!(
        "right at least 90 %: {}",
        passed(right * 10 >= answered * 9 && answered > 0)
    );
    println!(
        "answers at least half: {}",
        passed(answered * 2 >= open.len())
    );
    println!("under 10 s each: {}", passed(slowest < 10_000));
    if let Some(mb) = memory {
        println!("under 3 GB: {}", passed(mb < 3000));
    }
    Ok(())
}

fn share(part: usize, whole: usize) -> String {
    match (part * 100 + whole / 2).checked_div(whole) {
        Some(percent) => format!("{part}/{whole} ({percent} %)"),
        None => "0/0".into(),
    }
}

fn peak_memory_mb(process: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{process}/status")).ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"))?;
    let kb: u64 = line.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kb * 1024 / 1_000_000)
}
