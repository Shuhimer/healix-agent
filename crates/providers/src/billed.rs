//! What a service itself says that a request cost.
//!
//! OpenRouter puts it in the usage of an answer: `cost`, "the total amount
//! charged to your account", in credits of one US dollar each. Which services
//! are believed is decided in [`ProviderConfig::costs_in_usd`]; see ADR 77.
//!
//! [`ProviderConfig::costs_in_usd`]: healix_core::config::ProviderConfig::costs_in_usd
use serde_json::Value;

/// Dearer than any request can be today. More is taken for a mistake, such as
/// a number of tokens in the wrong field.
const MOST_USD: f64 = 1000.0;

/// The amount in `usage`, in millionths of a millionth of a dollar. `None` if
/// there is none that can be believed, which never fails the request.
pub fn amount(usage: &Value) -> Option<u64> {
    // With a key of the person's own at the model's maker, this is only the fee
    // of the service between. The maker sends a bill of its own.
    if usage["is_byok"] == true {
        return None;
    }
    let usd = usage["cost"].as_f64().filter(|n| (0.0..=MOST_USD).contains(n))?;
    let pico = (usd * healix_core::cost::PICO).round() as u64;
    // Little is not nothing.
    Some(if usd > 0.0 { pico.max(1) } else { 0 })
}

/// Take the amount of a usage object. One that says nothing about it leaves
/// what an earlier one said.
pub fn take(usage: &Value, trusted: bool, old: Option<u64>) -> Option<u64> {
    match usage.get("cost") {
        _ if !trusted => None,
        None | Some(Value::Null) => old,
        Some(_) => amount(usage),
    }
}

/// Parse an answer. Programs in Python may write `NaN` as an amount, which is
/// no JSON, and a number may be too large for one. That costs the amount and
/// not the answer.
pub fn json(data: &str) -> serde_json::Result<Value> {
    let error = match serde_json::from_str(data) {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    // A quote inside of a text is written `\"`, so this finds only names.
    const KEY: &str = "cost\"";
    let (mut out, mut rest) = (String::new(), data);
    while let Some(at) = rest.find(KEY) {
        let (head, tail) = rest.split_at(at + KEY.len());
        out.push_str(head);
        rest = tail;
        let Some(v) = tail.trim_start().strip_prefix(':').map(str::trim_start) else { continue };
        let end = v.find(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c)).unwrap_or(v.len());
        if end > 0 && serde_json::from_str::<Value>(&v[..end]).is_err() {
            out.push_str(":null");
            rest = &v[end..];
        }
    }
    out.push_str(rest);
    serde_json::from_str(&out).map_err(|_| error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_plausible_amount_is_taken() {
        let of = |cost: Value| amount(&json!({"cost": cost, "is_byok": false}));
        assert_eq!(of(json!(6.72e-06)), Some(6_720_000));
        assert_eq!(of(json!(1e-7)), Some(100_000));
        assert_eq!(of(json!(1e-15)), Some(1), "not free");
        assert_eq!([of(json!(0)), of(json!(0.0)), of(json!(2))], [Some(0), Some(0), Some(2_000_000_000_000)]);
        for bad in [json!(-0.1), json!(1e300), json!(1000.1), json!("0.1"), json!(true), json!([1]), Value::Null] {
            assert_eq!(of(bad.clone()), None, "{bad}");
        }
        assert_eq!(amount(&json!({})), None);
        // Only the fee; the estimate of the rest is not a bill.
        let own = json!({"cost": 0.01, "is_byok": true, "cost_details": {"upstream_inference_cost": 0.2}});
        assert_eq!(amount(&own), None);
    }

    #[test]
    fn a_later_object_counts_if_it_says_something() {
        assert_eq!(take(&json!({"cost": 1}), false, None), None, "nobody knows the currency");
        assert_eq!(take(&json!({"prompt_tokens": 1}), true, Some(7)), Some(7));
        assert_eq!(take(&json!({"cost": 0}), true, Some(7)), Some(0));
        assert_eq!(take(&json!({"cost": -1}), true, Some(7)), None, "they contradict each other");
    }

    #[test]
    fn an_amount_that_is_no_json_costs_only_the_amount() {
        for bad in ["NaN", "-Infinity", "1e999", " Infinity "] {
            let v = json(&format!(
                r#"{{"text":"\"cost\": NaN, cost\":","usage":{{"cost" :{bad},"x":{{"upstream_cost":{bad}}},"n":3}}}}"#
            ))
            .unwrap();
            assert_eq!(v["text"], "\"cost\": NaN, cost\":");
            assert_eq!((amount(&v["usage"]), &v["usage"]["n"]), (None, &json!(3)), "{bad}");
        }
        for bad in ["{\"usage\":{\"cost\":", "{\"cost\":1,", "{\"cost\"", "{\"n\":NaN}", "cost\"", "{\"cost\":NaN"] {
            assert!(json(bad).is_err(), "{bad}");
        }
    }
}
