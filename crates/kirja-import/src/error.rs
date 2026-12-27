use kirja_core::DomainError;
use thiserror::Error;

/// Errors returned by legacy Tappio `.tlk`, ISO 20022 `CAMT.053`, and CSV bank statement importers.
///
/// Shown to the user as they are, so the texts are in Finnish.
#[derive(Debug, Error)]
pub enum ImportError {
    #[error("Tappio-tiedostoa ei voi lukea, koska se on vioittunut kohdassa {offset}: {message}.")]
    TlkSyntax { offset: usize, message: String },

    #[error("Tappio-tiedostoa ei voi lukea: {0}.")]
    TlkStructure(String),

    #[error("CAMT.053-tiliotetta ei voi lukea: {0}")]
    CamtXml(String),

    /// A whole sentence about the file or the column choices.
    #[error("{0}")]
    Csv(String),

    #[error("Rivi {row}: {message}")]
    CsvRow { row: usize, message: String },

    #[error("Rivi {row}: {source}")]
    CsvVatRate {
        row: usize,
        #[source]
        source: DomainError,
    },

    // The examples suit CAMT.053 too. CSV rows have their own message.
    #[error("Summa '{0}' ei kelpaa. Oikea muoto on esimerkiksi 12.50.")]
    InvalidDecimal(String),

    #[error("Päivä '{0}' ei kelpaa. Oikea muoto on esimerkiksi 2026-12-31.")]
    InvalidDate(String),
}
