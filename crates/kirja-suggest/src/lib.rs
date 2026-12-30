//! Suggests accounts for purchases with a small language model on the user's own computer.
//!
//! The model runs in the helper program `kirja-model`, see [`process`]. It only picks one of the
//! accounts of the ledger. VAT and amounts come from ordinary code, and the user checks every
//! suggestion. Only the model files are downloaded, see [`download`]: nothing about the ledger
//! leaves the computer.

pub mod protocol;

#[cfg(feature = "app")]
pub mod computer;
#[cfg(feature = "app")]
pub mod download;
#[cfg(feature = "app")]
pub mod process;
#[cfg(feature = "app")]
mod purchase;

#[cfg(feature = "app")]
pub use purchase::{
    purchase_vat, question, seller_from_photo, PurchaseAccounts, PurchaseVat, MIN_CONFIDENCE,
    PHOTO_REQUEST,
};
