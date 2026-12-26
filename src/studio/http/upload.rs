//! Resolve the opaque session numbers before accepting the body. These
//! numbers are unique for the lifetime of the authenticated Studio server.
//! Runner preflight then checks the same numbers again before dispatch.
use super::{body, header, Fleet, Request};
use crate::install_file::{Staged, LIMIT};
use crate::{
    actions::Reply,
    fleet::{UploadSession, MAX_MATRIX_TARGETS},
    studio::Info,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) enum Upload {
    Single {
        target: String,
        session: Option<u64>,
    },
    Selected(Value),
}

impl Upload {
    pub(super) fn parse(req: &Request, fleet: &Fleet, group: bool) -> Result<(Self, String)> {
        let ext = header(req, "X-Mobile-Ext")
            .unwrap_or("apk")
            .to_ascii_lowercase();
        ensure!(
            matches!(ext.as_str(), "apk" | "ipa"),
            "Only .apk or .ipa files are supported"
        );
        ensure!(!body::exceeds(req, LIMIT), "upload exceeds 256 MiB");
        let ids = header(req, "X-Mobile-Sessions");
        let pin = header(req, "X-Mobile-Session");
        let skip = header(req, "X-Mobile-Skip-Matching-Apk");
        if let Some(id) = skip {
            ensure!(
                group && ext == "apk" && crate::android::valid_package(id),
                "Use an Android package name and a group APK upload for conditional installation"
            );
        }
        let upload = if group {
            ensure!(
                pin.is_none()
                    && header(req, "X-Mobile-Target-Uri").is_none()
                    && header(req, "X-Mobile-Target").is_none(),
                "Use session numbers only for group uploads"
            );
            let ids = ids.context("Select live sessions before uploading")?;
            let mut selected = Self::selection(ids, &ext, &fleet.upload_sessions())?;
            if let (Self::Selected(args), Some(id)) = (&mut selected, skip) {
                args["steps"][0]["skip_matching_apk"] = json!(id);
            }
            selected
        } else {
            ensure!(ids.is_none(), "Use /upload-group for multiple devices");
            let target = super::calls::upload_target(
                header(req, "X-Mobile-Target-Uri"),
                header(req, "X-Mobile-Target"),
            )
            .map_err(anyhow::Error::msg)?;
            if !crate::fleet::valid_target(&target) {
                return Err(crate::tool_error::invalid("invalid target name"));
            }
            let session = pin
                .map(|value| {
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|n| *n != 0)
                        .context("Invalid upload session")
                })
                .transpose()?;
            if let Some(id) = session {
                ensure!(
                    fleet.session_id(&target) == Some(id),
                    "Session changed. Refresh the selection before installing"
                );
            }
            Self::Single { target, session }
        };
        Ok((upload, ext))
    }

    fn selection(ids: &str, ext: &str, rows: &BTreeMap<u64, UploadSession>) -> Result<Self> {
        ensure!(ids.len() <= 2048, "Session header too long");
        let ids: Vec<u64> =
            serde_json::from_str(ids).context("Expected an array of session numbers")?;
        ensure!(
            (1..=MAX_MATRIX_TARGETS).contains(&ids.len()),
            "Select 1–{MAX_MATRIX_TARGETS} sessions"
        );
        let mut targets = Vec::with_capacity(ids.len());
        let mut sessions = BTreeMap::new();
        for id in ids {
            let row = rows
                .get(&id)
                .context("Session changed. Refresh the selection before installing")?;
            let target = row.target.as_str();
            let engine = row.engine.with_context(|| {
                format!("Device {target:?} is busy. Check it before installing")
            })?;
            ensure!(
                matches!(
                    (ext, engine),
                    ("apk", "Android") | ("ipa", "x86Sim" | "vphone")
                ),
                "Device {target:?} does not accept .{ext} uploads"
            );
            ensure!(
                sessions.insert(target, id).is_none(),
                "Duplicate session number"
            );
            targets.push(target);
        }
        Ok(Self::Selected(json!({
            "targets":targets, "sessions":sessions, "preflight":true, "parallelism":2,
            "steps":[{"name":"install","arguments":{}}]
        })))
    }

    pub(super) fn info(&self, ext: &str) -> Info {
        match self {
            Self::Single { target, .. } => Info::upload(target, ext),
            Self::Selected(args) => {
                let mut info = Info::new("run_matrix", args);
                info.summary = format!(
                    "Install one uploaded .{ext} on {} selected devices",
                    info.targets.len()
                );
                info
            }
        }
    }

    pub(super) fn install(self, req: &mut Request, ext: &str, fleet: &Fleet) -> Result<Reply> {
        let expected = req.body_length().map(|n| n as u64);
        let file = Staged::read(
            req.as_reader(),
            ext,
            expected,
            matches!(self, Self::Selected(_)) && ext == "apk",
        )?;
        let path = file.path()?;
        match self {
            Self::Single { target, session } => {
                let mut args = json!({"target":target, "path":path});
                if let Some(id) = session {
                    args["session"] = json!(id);
                }
                fleet.call("install", args)
            }
            Self::Selected(args) => {
                let receipt = file.receipt.clone();
                let mut reply = fleet.install_upload(args, file)?;
                if let (Some(hash), Reply::Text(text)) = (receipt, &mut reply) {
                    // A missing receipt must never turn a completed install into
                    // a failed request that the client might repeat.
                    if let Ok(Value::Object(mut result)) = serde_json::from_str(text) {
                        result.insert("apk_sha256".into(), Value::String(hash));
                        *text = Value::Object(result).to_string();
                    }
                }
                Ok(reply)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> BTreeMap<u64, UploadSession> {
        [
            (4, "Pixel ✓", Some("Android")),
            (1, "other", Some("Android")),
            (6, "Device λ", Some("x86Sim")),
            (5, "vm", Some("vphone")),
            (9, "busy", None),
            (3, "reserved", None),
        ]
        .into_iter()
        .map(|(id, name, engine)| {
            (
                id,
                UploadSession {
                    target: name.into(),
                    engine,
                },
            )
        })
        .collect()
    }

    #[test]
    fn upload_targets_are_exact_pinned_and_ordered() -> Result<()> {
        for (ids, ext, names) in [
            ("[1,4]", "apk", json!(["other", "Pixel ✓"])),
            ("[6,5]", "ipa", json!(["Device λ", "vm"])),
        ] {
            let plan = Upload::selection(ids, ext, &rows())?;
            let info = plan.info(ext);
            let Upload::Selected(args) = plan else {
                panic!("missing matrix")
            };
            assert_eq!(json!(info.targets), names);
            assert_eq!(args["targets"], names);
            assert_eq!(args["preflight"], true);
            assert_eq!(args["steps"].as_array().unwrap().len(), 1);
            let ids: Vec<u64> = serde_json::from_str(ids)?;
            for (name, id) in info.targets.into_iter().zip(ids) {
                assert_eq!(args["sessions"][&name], id);
            }
        }
        Ok(())
    }

    #[test]
    fn bad_selections_are_rejected_in_full() {
        for ids in [
            "[]", "[1,4,0]", "[4,4]", "[1,5]", "[9]", "[3]", "4", "[1,null]", "[1.2]",
        ] {
            assert!(Upload::selection(ids, "apk", &rows()).is_err(), "{ids}");
        }
        assert!(Upload::selection("[6,1]", "ipa", &rows()).is_err());
    }
}
