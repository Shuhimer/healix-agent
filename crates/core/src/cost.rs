//! Price only measured requests at the operator's current rates. The wire
//! representation carries separate subtotals and both kinds of omission.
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
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Cost {
    pub amounts: BTreeMap<String, f64>,
    pub unknown: u64,
    pub unpriced: u64,
}

impl Cost {
    pub fn add(&mut self, prices: &BTreeMap<String, Price>, row: &Value) {
        let n = |k: &str| row[k].as_u64().unwrap_or_default();
        let measured = n("metered");
        self.unknown += n("requests").saturating_sub(measured);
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
    pub fn show(&self, lang: Lang) -> String {
        if self.amounts.keys().any(|code| code.len() != 3 || !code.bytes().all(|c| c.is_ascii_uppercase())) {
            return lang.t("cost.unavailable");
        }
        let mut parts: Vec<_> = self.amounts.iter().map(|(currency, n)| format!("{currency} {n:.6}")).collect();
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

pub fn display(v: &Value, lang: Lang) -> String {
    serde_json::from_value::<Cost>(v.clone()).map_or_else(|_| lang.t("cost.unavailable"), |c| c.show(lang))
}
