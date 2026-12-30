//! What the app and the helper program `kirja-model` say to each other: one JSON value per line, on
//! the helper's stdin and stdout.

use serde::{Deserialize, Serialize};

/// The first line to the helper. It answers with [`Ready`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub model: String,
    /// The second model file, which reads images.
    pub projector: Option<String>,
    /// What to do, and the list of accounts. The same for all questions, so it is read only once.
    pub instructions: String,
    /// The only answers the model can give.
    pub choices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ready {
    Ready,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Question {
    /// Choose one of [`Start::choices`] for the text.
    Choose(String),
    /// Read what `request` asks for from an image.
    Read {
        /// A JPEG or PNG in Base64.
        image: String,
        request: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Choice {
        choice: String,
        /// How probable the model finds the choice, in thousandths.
        confidence: u16,
    },
    Text(String),
    Error(String),
}
