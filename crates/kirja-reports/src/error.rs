use kirja_core::{format_fi_eur, DomainError};
use kirja_storage::StorageError;
use rust_decimal::Decimal;
use thiserror::Error;

use crate::finvoice::FinvoiceMissing;

#[derive(Debug, Error)]
pub enum ReportError {
    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error(transparent)]
    Domain(#[from] DomainError),

    #[error("Typst compilation failed: {0}")]
    TypstCompile(String),

    #[error("Typst PDF export failed: {0}")]
    TypstPdf(String),

    #[error("report arithmetic overflow while aggregating ledger balances")]
    ArithmeticOverflow,

    #[error("audit archive limit exceeded: {0}")]
    ArchiveLimit(String),

    #[error("ALV-kauden maksettava vero on nyt {} €, ei {} €, koska kaudelle on kirjattu tositteita. Kautta ei lukittu. Tarkista ALV-laskelma (F5) ja lukitse uudelleen.", format_fi_eur(*.now), format_fi_eur(*.expected))]
    VatPayableChanged { expected: Decimal, now: Decimal },

    #[error("{0}")]
    FinvoiceMissing(FinvoiceMissing),

    #[error("Finvoice-tiedostoa ei tehty, koska laskun ALV-prosentti {0} ei mahdu siihen (enintään 3 desimaalia). Lähetä lasku PDF-tiedostona, tai hyvitä se ja tee uusi lasku oikealla ALV-prosentilla.")]
    FinvoiceVatRate(String),
}
