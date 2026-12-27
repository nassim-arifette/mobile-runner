//! Summarize the pinned measurements already in the MCP reply. Never poll a
//! second time or fill gaps with RSS, the full size of a shared page, or zero.
use serde_json::{json, Value};

fn mib(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.)
}

fn proportional(sample: &Value) -> Option<f64> {
    if sample["state"] != "ready" {
        return None;
    }
    mib(&sample["resident"]["proportional_mib"]).or_else(|| {
        (sample["memory_kind"] == "pss")
            .then(|| mib(&sample["memory_mib"]))
            .flatten()
    })
}

pub(super) fn summarize(rows: &Value) -> Option<Value> {
    let selected: Vec<_> = rows
        .as_array()?
        .iter()
        .filter_map(|row| Some((row["target"].as_str()?, row.get("performance")?)))
        .collect();
    if selected.is_empty() {
        return None;
    }
    let missing: Vec<_> = selected
        .iter()
        .filter_map(|(name, sample)| proportional(sample).is_none().then_some(*name))
        .collect();
    let mut result = json!({
        "selected":selected.len(), "measured": selected.len() - missing.len(),
        "missing":missing
    });
    if !missing.is_empty() {
        return Some(result);
    }

    let samples = selected.iter().map(|(_, sample)| *sample);
    let total: f64 = samples.clone().filter_map(proportional).sum();
    result["proportional_mib"] = json!(total);
    let private: Option<f64> = samples
        .clone()
        .map(|sample| {
            let n = mib(&sample["resident"]["private_mib"])?;
            (n <= proportional(sample)?).then_some(n)
        })
        .sum();
    if let Some(private) = private {
        result["private_mib"] = json!(private);
        result["common_share_mib"] = json!(total - private);
    }
    // This is a group intersection repeated on the selected rows.
    for key in [
        "snapshot_overlap_mib",
        "translated_overlap_mib",
        "springboard_overlap_mib",
    ] {
        if let Some(overlap) = mib(&selected[0].1[key]) {
            if selected.len() > 1 && samples.clone().all(|s| mib(&s[key]) == Some(overlap)) {
                result[key] = json!(overlap);
            }
        }
    }
    for key in ["ksm_mapped_mib", "swap_pss_mib", "private_commit_mib"] {
        if let Some(sum) = samples.clone().map(|s| mib(&s[key])).sum::<Option<f64>>() {
            result[key] = json!(sum);
        }
    }

    // Users outside this selection count in the denominator too. Omit the
    // helper subtotal if the launcher did not report how to apportion one.
    let helpers = samples.clone().filter(|s| !s["gpu_helper_mib"].is_null());
    let users = helpers.clone().count();
    if users > 0 {
        result["gpu_helper_users"] = json!(users);
        let share: Option<f64> = helpers
            .map(|s| {
                let count = s["gpu_shared_by"].as_u64().filter(|n| *n > 0)?;
                Some(mib(&s["gpu_helper_mib"])? / count as f64)
            })
            .sum();
        if let Some(share) = share {
            result["gpu_helper_share_mib"] = json!(share);
        }
    }

    let times = samples.filter_map(|s| s["sampled_at_ms"].as_u64());
    if times.clone().count() == selected.len() {
        result["sample_span_ms"] = json!(times.clone().max()? - times.min()?);
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::contract::{find, success};

    #[test]
    fn report_one_intersection_only_with_consistent_group_evidence() {
        for key in [
            "snapshot_overlap_mib",
            "translated_overlap_mib",
            "springboard_overlap_mib",
        ] {
            let row = |target: &str, overlap: Value| {
                json!({"target":target,"performance":{
                    "state":"ready",(key):overlap,
                    "resident":{"proportional_mib":300}
                }})
            };
            let first = row("A", json!(43.75));
            let pair = json!([first, row("測定", json!(43.75))]);
            let summary = summarize(&pair).unwrap();
            assert_eq!(summary[key], 43.75);
            assert_eq!(summary["proportional_mib"], 600.);
            for rows in [
                json!([first]),
                json!([first, row("B", Value::Null)]),
                json!([first, row("B", json!(44))]),
            ] {
                assert!(summarize(&rows).unwrap().get(key).is_none());
            }
        }
    }

    #[test]
    fn only_charge_the_selected_share_and_never_change_raw_replies() {
        let row = |name, time| {
            json!({"target":name, "performance":{
                "state":"ready", "sampled_at_ms": time,
                "resident":{"private_mib":90, "shared_mib":60, "proportional_mib":100},
                "gpu_helper_mib":60, "gpu_shared_by":3, "swap_pss_mib":1.25, "ksm_mapped_mib":10
            }})
        };
        let rows = json!([row("🧪",105), {"target":"other"}, row("B",100)]);
        let tool = find("sessions").unwrap();
        let reply = success(tool, rows.to_string(), false);
        assert_eq!(reply["structuredContent"]["sessions"], rows);
        assert_eq!(
            reply["structuredContent"]["accounting"],
            json!({
                "selected":2,"measured":2,"missing":[],"sample_span_ms":5,
                "private_mib":180.,"common_share_mib":20.,"proportional_mib":200.,
                "gpu_helper_users":2,"gpu_helper_share_mib":40.,
                "ksm_mapped_mib":20.,"swap_pss_mib":2.5
            })
        );
        assert_eq!(reply["content"][0]["text"], rows.to_string());
        assert!(success(tool, rows.to_string(), true)
            .get("structuredContent")
            .is_none());
    }

    #[test]
    fn windows_commit_is_separate_and_requires_a_complete_set() {
        let row = |name, commit: Option<f64>| {
            json!({"target":name, "performance":{
                "state":"ready", "private_commit_mib":commit,
                "resident":{"private_mib":30, "shared_mib":40, "proportional_mib":50}
            }})
        };
        let a = row("A", Some(115.25));
        let pair = summarize(&json!([a, row("B", Some(85.5))])).unwrap();
        assert_eq!(pair["private_commit_mib"], 200.75);
        assert_eq!(pair["proportional_mib"], 100.);
        for missing in [None, Some(-1.)] {
            let group = summarize(&json!([a, row("B", missing)])).unwrap();
            assert!(group.get("private_commit_mib").is_none());
        }
    }

    #[test]
    fn gaps_do_not_become_totals_and_partial_breakdowns_do_not_look_complete() {
        assert!(summarize(&json!([{"target":"other"}])).is_none());
        let mut rows = json!([
            {"target":"λ","performance":{"state":"ready","memory_kind":"pss","memory_mib":80,
                "gpu_helper_mib":100,"gpu_shared_by":0,"ksm_mapped_mib":3}},
            {"target":"B","performance":{"state":"ready","memory_kind":"rss","memory_mib":60}},
            {"target":"C","performance":{"state":"busy","resident":{"proportional_mib":1}}}
        ]);
        assert_eq!(
            summarize(&rows).unwrap(),
            json!({"selected":3,"measured":1,"missing":["B","C"]})
        );
        rows.as_array_mut().unwrap().pop();
        rows[1]["performance"]["resident"] = json!({"proportional_mib":20,"private_mib":25});
        assert_eq!(
            summarize(&rows).unwrap(),
            json!({
                "selected":2,"measured":2,"missing":[],"proportional_mib":100.,"gpu_helper_users":1
            })
        );
    }
}
