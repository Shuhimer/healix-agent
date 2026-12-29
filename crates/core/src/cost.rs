//! What requests cost: the amount that a service reported, otherwise measured
//! tokens at the operator's current rates. The wire representation carries
//! which part is an estimate, separate subtotals and both kinds of omission.
use crate::Lang;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub currency: String,
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
}
impl Price {
    pub fn valid(&self) -> bool {
        self.currency.len() == 3
            && self.currency.bytes().all(|c| c.is_ascii_uppercase())
            && [self.input, self.cache_read, self.cache_write, self.output].iter().all(|p| p.is_finite() && *p >= 0.0)
    }
}
/// Parts of the unit in which amounts of a service are kept: millionths of a
/// millionth of a US dollar. A request can cost less than a millionth of one,
/// and whole numbers do not drift however many are added.
pub const PICO: f64 = 1e12;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Cost {
    /// By currency, what services reported and what was estimated together.
    pub amounts: BTreeMap<String, f64>,
    pub unknown: u64,
    pub unpriced: u64,
    /// Requests whose service said itself what they cost, always in USD.
    #[serde(default)]
    pub reported: u64,
    /// The part of `amounts` that was calculated from entered prices. A daemon
    /// before 0.1.7 does not send it: then everything is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated: Option<BTreeMap<String, f64>>,
}

impl Cost {
    pub fn add(&mut self, prices: &BTreeMap<String, Price>, row: &Value) {
        let n = |k: &str| row[k].as_u64().unwrap_or_default();
        let (measured, reported) = (n("metered"), n("reported"));
        self.unknown += n("requests").saturating_sub(measured).saturating_sub(reported);
        let estimated = self.estimated.get_or_insert_default();
        if reported > 0 {
            self.reported += reported;
            *self.amounts.entry("USD".into()).or_default() += n("reported_picousd") as f64 / PICO;
        }
        if measured == 0 {
            return;
        }
        let Some(price) = prices.get(row["model"].as_str().unwrap_or_default()).filter(|p| p.valid()) else {
            self.unpriced += measured;
            return;
        };
        let amount = (price.input * n("fresh") as f64
            + price.cache_read * n("cache_read") as f64
            + price.cache_write * n("cache_write") as f64
            + price.output * n("generated") as f64)
            / 1_000_000.;
        let total = self.amounts.get(&price.currency).copied().unwrap_or_default() + amount;
        if total.is_finite() {
            self.amounts.insert(price.currency.clone(), total);
            *estimated.entry(price.currency.clone()).or_default() += amount;
        } else {
            self.unpriced += measured;
        }
    }

    pub fn usd(&self) -> Option<f64> {
        if self.unknown > 0 || self.unpriced > 0 || self.amounts.len() != 1 {
            return None;
        }
        self.amounts.get("USD").copied()
    }

    /// The part of an amount that is no bill but was calculated.
    pub fn estimate(&self, currency: &str) -> Option<f64> {
        self.estimated.as_ref().unwrap_or(&self.amounts).get(currency).copied()
    }

    pub fn show(&self, lang: Lang) -> String {
        let named = |all: &BTreeMap<String, f64>| {
            all.keys().all(|code| code.len() == 3 && code.bytes().all(|c| c.is_ascii_uppercase()))
        };
        if !named(&self.amounts) {
            return lang.t("cost.unavailable");
        }
        let mut parts: Vec<_> = self
            .amounts
            .iter()
            .map(|(currency, n)| {
                let amount = money(currency, *n);
                match self.estimate(currency) {
                    None => amount,
                    Some(part) if currency == "USD" && self.reported > 0 => {
                        lang.tf("cost.mixed", &[("amount", &amount), ("part", &money(currency, part))])
                    }
                    Some(_) => lang.tf("cost.estimate", &[("amount", &amount)]),
                }
            })
            .collect();
        if self.unpriced > 0 {
            parts.push(lang.tf("cost.unpriced", &[("n", &self.unpriced.to_string())]));
        }
        if self.unknown > 0 {
            parts.push(lang.tf("cost.unknown", &[("n", &self.unknown.to_string())]));
        }
        if parts.is_empty() {
            return lang.t("cost.empty");
        }
        parts.join(" · ")
    }
}

/// Six decimals, and more for less, so that nothing looks free that is not.
fn money(currency: &str, n: f64) -> String {
    let decimals = if n > 0.0 && n < 0.0001 { (2 - n.log10().floor() as i32).clamp(6, 12) } else { 6 };
    format!("{currency} {n:.*}", decimals as usize)
}

pub fn display(v: &Value, lang: Lang) -> String {
    serde_json::from_value::<Cost>(v.clone()).map_or_else(|_| lang.t("cost.unavailable"), |c| c.show(lang))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prices() -> BTreeMap<String, Price> {
        serde_json::from_value(json!({
            "a/m": {"currency": "USD", "input": 1, "cache_read": 0, "cache_write": 0, "output": 2},
            "a/e": {"currency": "EUR", "input": 1, "cache_read": 0, "cache_write": 0, "output": 2},
        }))
        .unwrap()
    }
    fn sum(rows: &[Value]) -> Cost {
        let mut c = Cost::default();
        rows.iter().for_each(|r| c.add(&prices(), r));
        c
    }
    fn said(model: &str, pico: u64) -> Value {
        json!({"model": model, "requests": 1, "metered": 0, "reported": 1, "reported_picousd": pico})
    }
    fn measured(model: &str) -> Value {
        json!({"model": model, "requests": 1, "metered": 1, "fresh": 1_000_000, "generated": 0})
    }

    #[test]
    fn a_bill_and_an_estimate_look_different() {
        let show = |rows: &[Value]| [Lang::En, Lang::Ko].map(|l| sum(rows).show(l));
        assert_eq!(show(&[said("a/m", 6_720_000)]), ["USD 0.00000672", "USD 0.00000672"]);
        assert_eq!(show(&[said("free", 0)]), ["USD 0.000000", "USD 0.000000"], "free is an amount");
        assert_eq!(show(&[measured("a/m")]), ["USD 1.000000 (estimate)", "USD 1.000000 (예상)"]);
        assert_eq!(
            show(&[said("a/m", 500_000_000_000), measured("a/m")]),
            ["USD 1.500000 (includes USD 1.000000 estimated)", "USD 1.500000 (예상 USD 1.000000 포함)"]
        );
        // What was reported is in dollars and says nothing about euros.
        assert_eq!(show(&[said("a/m", 0), measured("a/e")])[0], "EUR 1.000000 (estimate) · USD 0.000000");
        assert_eq!(show(&[said("a/m", 0), measured("x")])[0], "USD 0.000000 · Requests without a price: 1");
        assert_eq!(show(&[])[0], "No requests");
    }

    #[test]
    fn a_request_is_in_one_kind_only() {
        let mixed = json!({"model": "a/m", "requests": 6, "metered": 2, "fresh": 3_000_000, "reported": 3, "reported_picousd": 250_000_000_000_u64});
        let c = sum(&[mixed]);
        assert_eq!((c.reported, c.unknown, c.unpriced), (3, 1, 0));
        assert_eq!((c.amounts["USD"], c.estimate("USD")), (3.25, Some(3.0)));
        assert_eq!(c.usd(), None, "one is not known");
        let c = sum(&[said("free", 0)]);
        assert_eq!((c.usd(), c.estimate("USD")), (Some(0.0), None));
    }

    #[test]
    fn very_little_is_shown_as_more_than_nothing() {
        let all = [1e-12, 1e-7, 1.234e-5, 0.0001, 0.05, 12.0].map(|n| money("USD", n));
        assert_eq!(
            all,
            ["USD 0.000000000001", "USD 0.000000100", "USD 0.0000123", "USD 0.000100", "USD 0.050000", "USD 12.000000"]
        );
    }

    #[test]
    fn older_and_newer_programs_understand_each_other() {
        // From a daemon before 0.1.7, which had nothing but estimates.
        let old = json!({"amounts": {"USD": 2.0}, "unknown": 0, "unpriced": 0});
        assert_eq!(display(&old, Lang::En), "USD 2.000000 (estimate)");
        // As a program before 0.1.7 reads it: these three fields, the whole amount.
        #[derive(Deserialize)]
        struct Before {
            amounts: BTreeMap<String, f64>,
            unknown: u64,
            unpriced: u64,
        }
        let new = json!(sum(&[said("a/m", 500_000_000_000), measured("a/m")]));
        assert_eq!(new["estimated"]["USD"], 1.0);
        let b: Before = serde_json::from_value(new).unwrap();
        assert_eq!((b.amounts["USD"], b.unknown, b.unpriced), (1.5, 0, 0));
        // A row of an older daemon has neither column.
        let c = sum(&[json!({"model": "a/m", "requests": 2, "metered": 0})]);
        assert_eq!((c.unknown, c.reported, c.amounts.len()), (2, 0, 0));
        assert_eq!(display(&Value::Null, Lang::En), "Cost unavailable");
    }
}
