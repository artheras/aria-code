//! Borrowed view of the delivery payload in a v1 turn completion. Keeping the
//! original JSON lets CLI and desktop consumers evolve without dropping fields.
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryRisk<'a> {
    pub level: i64,
    pub name: Option<&'a str>,
    pub summary: Option<&'a str>,
}

#[derive(Debug, Clone, Copy)]
pub struct DeliveryRef<'a>(&'a Value);

impl<'a> DeliveryRef<'a> {
    pub fn from_payload(value: &'a Value) -> Option<Self> {
        value.is_object().then_some(Self(value))
    }

    /// An untrusted payload cannot grant approvals or attest to a successful turn.
    pub fn from_completion(event: &'a Value) -> Option<Self> {
        let header = crate::EnvelopeRef::parse(event).ok()?;
        if header.kind() != "turn.completed" {
            return None;
        }
        Self::from_payload(event.get("delivery")?)
    }

    pub fn payload(self) -> &'a Value {
        self.0
    }

    pub fn status(self) -> Option<&'a str> {
        self.0.get("status")?.as_str()
    }

    /// Null or absent means unverified, not a failed or passing check.
    pub fn verified(self) -> Option<bool> {
        self.0.get("verified")?.as_bool()
    }

    pub fn visible(self) -> bool {
        self.0.get("show").and_then(Value::as_bool).unwrap_or(true)
    }

    pub fn text(self) -> Option<&'a str> {
        self.0
            .get("text")?
            .as_str()
            .filter(|s| !s.trim().is_empty())
    }

    pub fn changes(self) -> &'a [Value] {
        self.items("changed")
    }

    pub fn checks(self) -> &'a [Value] {
        self.items("checks")
    }

    pub fn not_run(self) -> &'a [Value] {
        self.items("not_run")
    }

    pub fn refusals(self) -> &'a [Value] {
        self.items("refused")
    }

    fn items(self, key: &str) -> &'a [Value] {
        self.0
            .get(key)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    pub fn risk(self) -> Option<DeliveryRisk<'a>> {
        if let Some(value) = self.0.get("risk") {
            return Some(DeliveryRisk {
                level: value.get("level")?.as_i64()?,
                name: value.get("name").and_then(Value::as_str),
                summary: value.get("summary").and_then(Value::as_str),
            });
        }
        // Old index delivery-diff producers used two flat renderer-only keys.
        Some(DeliveryRisk {
            level: self.0.get("risk_level")?.as_i64()?,
            name: None,
            summary: self.0.get("risk_summary").and_then(Value::as_str),
        })
    }
}
