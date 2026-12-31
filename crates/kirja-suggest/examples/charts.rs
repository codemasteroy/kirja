//! Prints kirja's charts of accounts as the model is asked about them, for `training/generate.py`.
//!
//! ```bash
//! cargo run -p kirja-suggest --example charts > charts.json
//! ```

use kirja_core::{AccountType, TemplateKind};
use kirja_suggest::{question, PurchaseAccounts};
use kirja_templates::accounts_for_template;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut charts = Vec::new();
    for (name, kind) in [
        ("Liikekirjuri", TemplateKind::Liikekirjuri),
        ("Yhdistys", TemplateKind::Yhdistys),
        ("AsuntoOy", TemplateKind::AsuntoOy),
        ("Vuokraustoiminta", TemplateKind::Vuokraustoiminta),
    ] {
        let accounts = accounts_for_template(kind);
        let offered = PurchaseAccounts::new(&accounts).ok_or("a chart without expense accounts")?;
        let expenses: Vec<_> = accounts
            .iter()
            .filter(|a| a.account_type == AccountType::Expense && offered.codes.contains(&a.code))
            .map(|a| json!({ "code": a.code, "name": a.name }))
            .collect();
        charts.push(json!({
            "name": name,
            "accounts": expenses,
            "instructions": offered.instructions,
        }));
    }
    // The generator builds its own prompts, and checks them against these.
    let prompts = json!({ "charts": charts, "question": question("Myyjä Oy") });
    println!("{}", serde_json::to_string_pretty(&prompts)?);
    Ok(())
}
