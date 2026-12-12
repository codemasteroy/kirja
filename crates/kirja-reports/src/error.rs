use kirja_storage::StorageError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ReportError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),

    #[error("Typst compilation failed: {0}")]
    TypstCompile(String),

    #[error("Typst PDF export failed: {0}")]
    TypstPdf(String),

    #[error("report arithmetic overflow while aggregating ledger balances")]
    ArithmeticOverflow,

    #[error("audit archive limit exceeded: {0}")]
    ArchiveLimit(String),
}
