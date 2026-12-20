//! A rejected operation is different from one whose result was lost.
//! Only mark rejections at the point where we know the action has not run.
use std::fmt;

#[derive(Debug)]
struct Rejection {
    code: String,
    message: String,
}

impl fmt::Display for Rejection {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for Rejection {}

pub(crate) fn preflight(code: &str, message: impl fmt::Display) -> anyhow::Error {
    anyhow::Error::new(Rejection {
        code: code.to_owned(),
        message: message.to_string(),
    })
}

pub(crate) fn invalid(message: impl fmt::Display) -> anyhow::Error {
    preflight("INVALID_ARGUMENT", message)
}

pub(crate) fn no_session(target: &str) -> anyhow::Error {
    preflight("NO_SESSION", format!("target {target:?} has no session"))
}

pub(crate) fn code(error: &anyhow::Error) -> Option<&str> {
    error.downcast_ref::<Rejection>().map(|r| r.code.as_str())
}
