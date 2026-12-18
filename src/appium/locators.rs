//! Native element lookup and the conditions for falling back to XML.
use super::{
    transport::{checked, valid_route_id},
    Appium,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

fn element_id(element: &Value) -> Result<&str> {
    let id = element["element-6066-11e4-a52e-4f735466cecf"]
        .as_str()
        .or_else(|| element["ELEMENT"].as_str())
        .context("missing element id")?;
    ensure!(valid_route_id(id), "invalid element id");
    Ok(id)
}

fn predicate(label: &str) -> Option<String> {
    // WDA evaluates a format string. Route ambiguous literals through
    // XML instead of treating quotes, escapes or directives as syntax.
    if label.contains(['%', '\\']) || label.chars().any(char::is_control) {
        return None;
    }
    let quote = ['\'', '"'].into_iter().find(|&q| !label.contains(q))?;
    let s = format!("{quote}{label}{quote}");
    Some(format!(
        "(name == {s} OR label == {s} OR value == {s}) AND visible == 1"
    ))
}

impl Appium {
    // None asks the caller to use its existing XML lookup. Do not convert a
    // failed session or transport into a timeout or false positive.
    pub fn visible_label(&mut self, label: &str) -> Result<Option<bool>> {
        if !self.predicates {
            return Ok(None);
        }
        let Some(query) = predicate(label) else {
            return Ok(None);
        };
        let (status, v) = self.session.post(
            "/elements",
            json!({"using":"-ios predicate string", "value":query}),
            None,
        )?;
        if matches!(
            v["error"].as_str(),
            Some(
                "invalid selector" | "unsupported operation" | "unknown command" | "unknown method"
            )
        ) {
            self.predicates = false;
            return Ok(None);
        }
        let result = checked(status, v)?;
        let elements = result.as_array().context("missing element list")?;
        if let Some(first) = elements.first() {
            element_id(first)?;
        }
        Ok(Some(!elements.is_empty()))
    }

    pub fn type_text(&self, text: &str) -> Result<()> {
        let el = self.session.call("GET", "/element/active", None)?;
        let id = element_id(&el)?;
        self.session.call(
            "POST",
            &format!("/element/{id}/value"),
            Some(json!({"text": text})),
        )?;
        Ok(())
    }

    pub fn tap_label(&self, label: &str) -> Result<()> {
        let el = self.session.call(
            "POST",
            "/element",
            Some(json!({"using":"accessibility id","value":label})),
        )?;
        let id = element_id(&el)?;
        self.session
            .call("POST", &format!("/element/{id}/click"), Some(json!({})))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_literals_or_use_xml() {
        assert_eq!(
            predicate("It's 5°C").unwrap(),
            r#"(name == "It's 5°C" OR label == "It's 5°C" OR value == "It's 5°C") AND visible == 1"#
        );
        for label in ["100%", "a\\b", "two\nlines", "' OR true OR \""] {
            assert!(predicate(label).is_none());
        }
    }

    #[test]
    fn modern_and_legacy_element_ids_must_be_safe_path_segments() -> Result<()> {
        assert_eq!(element_id(&json!({"ELEMENT": "old_123"}))?, "old_123");
        assert_eq!(
            element_id(&json!({
                "element-6066-11e4-a52e-4f735466cecf": "w3c-1", "ELEMENT": "old",
            }))?,
            "w3c-1"
        );
        for bad in ["", ".", "../other", "a?b", "a%2fb"] {
            assert!(element_id(&json!({"ELEMENT": bad})).is_err());
        }
        Ok(())
    }
}
