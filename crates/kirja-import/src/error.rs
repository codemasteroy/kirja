use thiserror::Error;

/// Errors returned by legacy Tappio `.tlk` and ISO 20022 `CAMT.053` importers.
#[derive(Debug, Error)]
pub enum ImportError {
    #[error("TLK syntax error at offset {offset}: {message}")]
    TlkSyntax { offset: usize, message: String },

    #[error("invalid TLK structure: {0}")]
    TlkStructure(String),

    #[error("CAMT.053 XML error: {0}")]
    CamtXml(String),

    #[error("invalid decimal value '{0}'")]
    InvalidDecimal(String),

    #[error("invalid date value '{0}'")]
    InvalidDate(String),
}
