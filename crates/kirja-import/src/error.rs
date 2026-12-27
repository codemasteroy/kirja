use kirja_core::DomainError;
use thiserror::Error;

/// Errors returned by legacy Tappio `.tlk`, ISO 20022 `CAMT.053`, and CSV bank statement importers.
#[derive(Debug, Error)]
pub enum ImportError {
    #[error("TLK syntax error at offset {offset}: {message}")]
    TlkSyntax { offset: usize, message: String },

    #[error("invalid TLK structure: {0}")]
    TlkStructure(String),

    #[error("CAMT.053 XML error: {0}")]
    CamtXml(String),

    #[error("CSV error: {0}")]
    Csv(String),

    #[error("Rivi {row}: {source}")]
    CsvVatRate {
        row: usize,
        #[source]
        source: DomainError,
    },

    #[error("invalid decimal value '{0}'")]
    InvalidDecimal(String),

    #[error("invalid date value '{0}'")]
    InvalidDate(String),
}
