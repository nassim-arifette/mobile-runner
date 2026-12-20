//! Each input describes its fields once. Studio sends positional text and
//! MCP clients can send named JSON values. Both use the same field bounds,
//! allowlists and wire formatting.

use super::Arguments;
use crate::android::valid_name;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

pub(super) struct Parameter(&'static str, Field);

pub(super) enum Input {
    Empty,
    Single(&'static str, Parameter),
    Resettable(&'static str, Parameter),
    Gps,
    Acceleration,
    Resolution,
    Sms,
}

pub(super) const PACKAGE: Input =
    Input::Single("App package", Parameter("package", Field::Package));
pub(super) const PHONE: Input = Input::Single("Phone number", Parameter("number", Field::Phone));
pub(super) const SNAPSHOT: Input =
    Input::Single("Snapshot name", Parameter("name", Field::Snapshot));

pub(super) const fn integer(hint: &'static str, key: &'static str, lo: u32, hi: u32) -> Input {
    Input::Single(hint, Parameter(key, Field::Integer(lo, hi)))
}

pub(super) const fn resettable(hint: &'static str, key: &'static str, lo: u32, hi: u32) -> Input {
    Input::Resettable(hint, Parameter(key, Field::Integer(lo, hi)))
}

pub(super) const fn number(hint: &'static str, key: &'static str, lo: f64, hi: f64) -> Input {
    Input::Single(hint, Parameter(key, Field::Number(lo, hi)))
}

pub(super) const fn choice(key: &'static str, choices: &'static str) -> Input {
    Input::Single(choices, Parameter(key, Field::Choice(choices)))
}

pub(super) const fn numbers(
    key: &'static str,
    choices: &'static str,
    values: &'static [f64],
) -> Input {
    Input::Single(choices, Parameter(key, Field::Numbers(choices, values)))
}

pub(super) const fn toggle(choices: &'static str, enabled_first: bool) -> Input {
    Input::Single(
        choices,
        Parameter("enabled", Field::Switch(choices, enabled_first)),
    )
}

impl Input {
    pub(super) fn hint(&self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Single(hint, _) | Self::Resettable(hint, _) => hint,
            Self::Gps => "Latitude, longitude",
            Self::Acceleration => "X:Y:Z in m/s²",
            Self::Resolution => "Width x height or reset",
            Self::Sms => "Number and message",
        }
    }

    fn fields(&self) -> &[Parameter] {
        use Field::*;
        match self {
            Self::Empty => &[],
            Self::Single(_, param) | Self::Resettable(_, param) => std::slice::from_ref(param),
            Self::Gps => &[
                Parameter("latitude", Number(-90., 90.)),
                Parameter("longitude", Number(-180., 180.)),
            ],
            Self::Acceleration => {
                const AXIS: Field = Number(-200., 200.);
                &[
                    Parameter("x", AXIS),
                    Parameter("y", AXIS),
                    Parameter("z", AXIS),
                ]
            }
            Self::Resolution => {
                const SIZE: Field = Integer(240, 8192);
                &[Parameter("width", SIZE), Parameter("height", SIZE)]
            }
            Self::Sms => &[Parameter("number", Phone), Parameter("message", Message)],
        }
    }

    fn can_reset(&self) -> bool {
        matches!(self, Self::Resolution | Self::Resettable(..))
    }

    pub(super) fn schema(&self) -> Value {
        let fields = self.fields();
        let properties: serde_json::Map<_, _> = fields
            .iter()
            .map(|Parameter(k, f)| (k.to_string(), f.schema()))
            .collect();
        let required = fields.iter().map(|p| p.0).collect::<Vec<_>>();
        let schema = json!({
            "type":"object", "properties":properties,
            "required":required, "additionalProperties":false
        });
        if self.can_reset() {
            let reset = json!({
                "type":"object", "properties":{"reset":{"type":"boolean","const":true}},
                "required":["reset"], "additionalProperties":false
            });
            json!({"type":"object","oneOf":[schema,reset]})
        } else {
            schema
        }
    }

    pub(super) fn typed(&self, name: &str, args: &Arguments) -> Result<String> {
        if self.can_reset() && args.contains_key("reset") {
            ensure!(
                args.len() == 1 && args["reset"] == true,
                "arguments.reset must be true and sent alone"
            );
            return Ok("reset".into());
        }
        let fields = self.fields();
        for key in args.keys() {
            ensure!(
                fields.iter().any(|p| p.0 == key),
                "unexpected field in arguments for {name}"
            );
        }
        self.encode(|&Parameter(key, field)| {
            let value = args
                .get(key)
                .with_context(|| format!("missing arguments.{key}"))?;
            field
                .encode(Raw::Typed(value))
                .with_context(|| format!("arguments.{key}"))
        })
    }

    pub(super) fn legacy(&self, value: &str) -> Result<String> {
        check_text(value)?;
        if self.can_reset() && value == "reset" {
            return Ok("reset".into());
        }
        if matches!(self, Self::Empty) {
            ensure!(value.is_empty(), "this action has no value");
            return Ok(String::new());
        }

        // Limit splits to the field count so an SMS retains all spaces and
        // excess delimiters in numeric inputs are rejected by the last field.
        let mut values = value.splitn(self.fields().len(), |c| match self {
            Self::Gps => c == ',',
            Self::Acceleration => c == ':',
            Self::Resolution => matches!(c, 'x' | '×'),
            Self::Sms => c == ' ',
            Self::Single(..) | Self::Resettable(..) | Self::Empty => false,
        });
        self.encode(|&Parameter(_, field)| {
            let item = values
                .next()
                .with_context(|| format!("expected {}", self.hint()))?;
            let item = if matches!(self, Self::Resolution) {
                item.trim()
            } else {
                item
            };
            field.encode(Raw::Text(item))
        })
    }

    fn encode(&self, mut read: impl FnMut(&Parameter) -> Result<String>) -> Result<String> {
        let text = match (self, self.fields()) {
            (Self::Empty, []) => String::new(),
            (Self::Single(..) | Self::Resettable(..), [p]) => read(p)?,
            (Self::Resolution, [w, h]) => format!("{}x{}", read(w)?, read(h)?),
            (Self::Acceleration, [x, y, z]) => format!("{}:{}:{}", read(x)?, read(y)?, read(z)?),
            (Self::Sms, [n, msg]) => format!("{} {}", read(n)?, read(msg)?),
            (Self::Gps, [lat, lon]) => {
                // Studio supplies latitude first, but the console expects longitude first.
                let lat = read(lat)?;
                let lon = read(lon)?;
                format!("{lon} {lat}")
            }
            _ => anyhow::bail!("invalid control field count"),
        };
        check_text(&text)?;
        Ok(text)
    }
}

fn check_text(value: &str) -> Result<()> {
    ensure!(
        value.len() <= 1024 && !value.chars().any(char::is_control),
        "invalid control value"
    );
    Ok(())
}

#[derive(Clone, Copy)]
enum Raw<'a> {
    Typed(&'a Value),
    Text(&'a str),
}

impl<'a> Raw<'a> {
    fn text(self) -> Result<&'a str> {
        match self {
            Self::Text(s) => Ok(s),
            Self::Typed(value) => value.as_str().context("expected a string"),
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    Integer(u32, u32),
    Number(f64, f64),
    Switch(&'static str, bool),
    Numbers(&'static str, &'static [f64]),
    Choice(&'static str),
    Package,
    Snapshot,
    Phone,
    Message,
}

impl Field {
    fn schema(self) -> Value {
        match self {
            Self::Integer(lo, hi) => json!({"type":"integer","minimum":lo,"maximum":hi}),
            Self::Number(lo, hi) => json!({"type":"number","minimum":lo,"maximum":hi}),
            Self::Switch(..) => json!({"type":"boolean"}),
            Self::Numbers(_, values) => json!({"type":"number","enum":values}),
            Self::Choice(choices) => {
                json!({"type":"string","enum":choices.split('|').collect::<Vec<_>>()})
            }
            Self::Package => {
                json!({"type":"string","maxLength":255,"pattern":"^[A-Za-z][A-Za-z0-9._]*$"})
            }
            Self::Snapshot => {
                json!({"type":"string","maxLength":64,"pattern":"^[A-Za-z0-9_][A-Za-z0-9_.-]*$"})
            }
            Self::Phone => json!({"type":"string","pattern":"^\\+?[0-9]{1,20}$"}),
            Self::Message => {
                json!({"type":"string","minLength":1,"pattern":"\\S","description":"No control characters. Sender, a space and message must fit in 1024 UTF-8 bytes."})
            }
        }
    }

    fn encode(self, value: Raw<'_>) -> Result<String> {
        match self {
            Self::Integer(lo, hi) => {
                let n = match value {
                    Raw::Text(s) => s.parse::<u32>().context("enter an integer")? as f64,
                    Raw::Typed(v) => v.as_f64().context("expected an integer")?,
                };
                ensure!(
                    n.fract() == 0. && (lo as f64..=hi as f64).contains(&n),
                    "expected an integer from {lo} to {hi}"
                );
                Ok((n as u32).to_string())
            }
            Self::Number(lo, hi) => {
                let n = match value {
                    Raw::Text(s) => s.trim().parse::<f64>().context("enter a number")?,
                    Raw::Typed(v) => v.as_f64().context("expected a number")?,
                };
                ensure!(
                    (lo..=hi).contains(&n),
                    "expected a number from {lo} to {hi}"
                );
                Ok(n.to_string())
            }
            Self::Switch(choices, enabled_first) => {
                if let Raw::Typed(v) = value {
                    let enabled = v.as_bool().context("expected a boolean")?;
                    let (first, last) =
                        choices.split_once('|').context("invalid switch options")?;
                    return Ok(if enabled == enabled_first {
                        first
                    } else {
                        last
                    }
                    .into());
                }
                choose(choices, value.text()?)
            }
            Self::Numbers(choices, values) => {
                // Preserve the advertised spelling, for example 1.0 instead of 1.
                if let Raw::Typed(v) = value {
                    let n = v.as_f64().context("expected a number")?;
                    return choices
                        .split('|')
                        .zip(values)
                        .find(|(_, value)| **value == n)
                        .map(|(s, _)| s.to_owned())
                        .with_context(|| format!("choose a number from {choices}"));
                }
                choose(choices, value.text()?)
            }
            Self::Choice(choices) => choose(choices, value.text()?),
            Self::Package => {
                let s = value.text()?;
                ensure!(
                    s.len() <= 255
                        && s.starts_with(|c: char| c.is_ascii_alphabetic())
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.')),
                    "enter an Android package ID"
                );
                Ok(s.into())
            }
            Self::Snapshot => {
                let s = value.text()?;
                ensure!(
                    valid_name(s) && !s.starts_with('.'),
                    "use letters, digits, dot, underscore or dash"
                );
                Ok(s.into())
            }
            Self::Phone => {
                let s = value.text()?;
                let digits = s.strip_prefix('+').unwrap_or(s);
                ensure!(
                    !digits.is_empty()
                        && digits.len() <= 20
                        && digits.bytes().all(|b| b.is_ascii_digit()),
                    "enter a phone number"
                );
                Ok(s.into())
            }
            Self::Message => {
                let s = value.text()?;
                ensure!(!s.trim().is_empty(), "enter a message");
                check_text(s)?;
                Ok(s.into())
            }
        }
    }
}

fn choose(choices: &str, value: &str) -> Result<String> {
    ensure!(
        choices.split('|').any(|v| v == value),
        "choose a value from {choices}"
    );
    Ok(value.into())
}
