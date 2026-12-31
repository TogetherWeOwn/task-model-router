use std::collections::{BTreeMap, BTreeSet};

use json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Versions {
    pub schema_version: u64,
    pub policy_version: u64,
    pub evidence_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub versions: Versions,
    pub timestamp: u64,
    pub task: Task,
    pub explicit_selection: Option<String>,
    pub candidates: BTreeMap<String, Candidate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub class: String,
    pub minimum_quality: u8,
    pub required_capabilities: BTreeSet<String>,
    pub max_evidence_age_seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effort {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub model: String,
    pub effort: Effort,
    pub effort_supported: bool,
    pub available: bool,
    pub capabilities: BTreeSet<String>,
    pub remaining_capacity: u64,
    pub reserved_capacity: u64,
    pub evidence: Evidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evidence {
    Missing,
    Observed {
        source: String,
        age_seconds: u64,
        quality: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub versions: Versions,
    pub outcome: Outcome,
    pub reasons: BTreeMap<String, Reason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Selected {
        id: String,
        model: String,
        effort: Effort,
    },
    Deferred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Selected,
    Eligible,
    Unavailable,
    UnsupportedEffort,
    MissingCapability,
    MissingEvidence,
    IndirectEvidence,
    StaleEvidence,
    BelowMinimumQuality,
    InsufficientCapacity,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Selected => "selected",
            Self::Eligible => "eligible",
            Self::Unavailable => "unavailable",
            Self::UnsupportedEffort => "unsupported_effort",
            Self::MissingCapability => "missing_capability",
            Self::MissingEvidence => "missing_evidence",
            Self::IndirectEvidence => "indirect_evidence",
            Self::StaleEvidence => "stale_evidence",
            Self::BelowMinimumQuality => "below_minimum_quality",
            Self::InsufficientCapacity => "insufficient_capacity",
        }
    }
}

impl Candidate {
    pub fn eligibility(&self, task: &Task) -> Reason {
        if !self.available {
            return Reason::Unavailable;
        }
        if !self.effort_supported {
            return Reason::UnsupportedEffort;
        }
        if !task.required_capabilities.is_subset(&self.capabilities) {
            return Reason::MissingCapability;
        }
        let Evidence::Observed {
            source,
            age_seconds,
            quality,
        } = &self.evidence
        else {
            return Reason::MissingEvidence;
        };
        if source != &task.class {
            Reason::IndirectEvidence
        } else if *age_seconds > task.max_evidence_age_seconds {
            Reason::StaleEvidence
        } else if *quality < task.minimum_quality {
            Reason::BelowMinimumQuality
        } else if self.remaining_capacity <= self.reserved_capacity {
            Reason::InsufficientCapacity
        } else {
            Reason::Eligible
        }
    }
}

/// Admission accepts a bare contract or a model-input envelope. Preview
/// metadata has no authority over the snapshot or the quota configuration.
pub(crate) struct AssignmentInput {
    pub snapshot: Snapshot,
    pub candidate_buckets: Option<BTreeMap<String, String>>,
}

impl AssignmentInput {
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut root = Object::parse(input)?;
        if !root.0.contains_key("snapshot") {
            return Ok(Self {
                snapshot: Snapshot::from_object(root)?,
                candidate_buckets: None,
            });
        }
        let snapshot = Snapshot::from_object(root.object("snapshot")?)?;
        snapshot.decision_from_object(root.object("decision")?)?;
        if !matches!(root.take("reports")?, Value::Array(_) | Value::Object(_)) {
            return Err("invalid reports".into());
        }
        if !matches!(
            root.take("pacing")?,
            Value::Object(_) | Value::Array(_) | Value::Null
        ) {
            return Err("invalid pacing".into());
        }
        let mut mapping = root.object("candidate_buckets")?;
        let mut buckets = BTreeMap::new();
        for id in snapshot.candidates.keys() {
            buckets.insert(id.clone(), mapping.text(id)?);
        }
        mapping.finish()?;
        root.finish()?;
        Ok(Self {
            snapshot,
            candidate_buckets: Some(buckets),
        })
    }
}

impl Snapshot {
    pub fn parse(input: &str) -> Result<Self, String> {
        Self::from_object(Object::parse(input)?)
    }

    fn from_object(mut root: Object) -> Result<Self, String> {
        let versions = root.versions()?;
        let timestamp = root.number("timestamp")?;
        let mut fields = root.object("task")?;
        let task = Task {
            class: fields.text("class")?,
            minimum_quality: fields.quality("minimum_quality")?,
            required_capabilities: fields.capabilities("required_capabilities")?,
            max_evidence_age_seconds: fields.number("max_evidence_age_seconds")?,
        };
        fields.finish()?;
        let mut candidates = BTreeMap::new();
        for value in root.array("candidates")? {
            let mut fields = Object::new(value, "candidate")?;
            let id = fields.text("id")?;
            let candidate =
                Candidate::parse(fields, timestamp).map_err(|e| format!("candidate {id}: {e}"))?;
            if candidates.insert(id.clone(), candidate).is_some() {
                return Err(format!("duplicate candidate ID {id}"));
            }
        }
        let explicit_selection = root
            .0
            .remove("explicit_selection")
            .map(|v| v.text("explicit_selection"))
            .transpose()?;
        if let Some(id) = &explicit_selection
            && !candidates.contains_key(id)
        {
            return Err(format!("unknown explicit selection {id}"));
        }
        root.finish()?;
        Ok(Self {
            versions,
            timestamp,
            task,
            explicit_selection,
            candidates,
        })
    }

    /// Check a proposed choice without ranking eligible candidates.
    pub fn decision(&self, choice: Option<&str>) -> Result<Decision, String> {
        let mut reasons: BTreeMap<_, _> = self
            .candidates
            .iter()
            .map(|(id, c)| (id.clone(), c.eligibility(&self.task)))
            .collect();
        let can_select = |id: &str| {
            self.explicit_selection
                .as_deref()
                .is_none_or(|pin| pin == id)
                && reasons.get(id) == Some(&Reason::Eligible)
        };
        let outcome = match choice {
            Some(id) if can_select(id) => {
                let candidate = &self.candidates[id];
                reasons.insert(id.to_owned(), Reason::Selected);
                Outcome::Selected {
                    id: id.to_owned(),
                    model: candidate.model.clone(),
                    effort: candidate.effort,
                }
            }
            Some(id) => return Err(format!("invalid selection {id}")),
            None if reasons.keys().any(|id| can_select(id)) => {
                return Err("cannot defer an eligible choice".into());
            }
            None => Outcome::Deferred,
        };
        Ok(Decision {
            versions: self.versions,
            outcome,
            reasons,
        })
    }

    pub fn parse_decision(&self, output: &str) -> Result<Decision, String> {
        self.decision_from_object(Object::parse(output)?)
    }

    fn decision_from_object(&self, mut root: Object) -> Result<Decision, String> {
        if root.versions()? != self.versions {
            return Err("decision versions differ from snapshot".into());
        }
        let choice = match root.text("status")?.as_str() {
            "selected" => {
                let mut selected = root.object("selected")?;
                let id = selected.text("id")?;
                let candidate = self
                    .candidates
                    .get(&id)
                    .ok_or("unknown selected candidate")?;
                if selected.text("model")? != candidate.model
                    || selected.effort()? != candidate.effort
                {
                    return Err("selected model or effort differs from candidate".into());
                }
                selected.finish()?;
                Some(id)
            }
            "deferred" => None,
            _ => return Err("unknown decision status".into()),
        };
        let mut reasons = root.object("reasons")?;
        root.finish()?;
        let decision = self.decision(choice.as_deref())?;
        for (id, reason) in &decision.reasons {
            if reasons.text(id)? != reason.as_str() {
                return Err(format!("incorrect reason for {id}"));
            }
        }
        reasons.finish()?;
        Ok(decision)
    }
}

impl Candidate {
    fn parse(mut fields: Object, timestamp: u64) -> Result<Self, String> {
        let mut evidence = fields.object("evidence")?;
        let observation = match evidence.text("state")?.as_str() {
            "missing" => Evidence::Missing,
            "observed" => Evidence::Observed {
                source: evidence.text("source")?,
                age_seconds: timestamp
                    .checked_sub(evidence.number("observed_at")?)
                    .ok_or("observed_at exceeds snapshot timestamp")?,
                quality: evidence.quality("quality")?,
            },
            _ => return Err("unknown evidence state".into()),
        };
        evidence.finish()?;
        let candidate = Self {
            model: fields.text("model")?,
            effort: fields.effort()?,
            effort_supported: fields.boolean("effort_supported")?,
            available: fields.boolean("available")?,
            capabilities: fields.capabilities("capabilities")?,
            remaining_capacity: fields.number("remaining_capacity")?,
            reserved_capacity: fields.number("reserved_capacity")?,
            evidence: observation,
        };
        fields.finish()?;
        if candidate.reserved_capacity > candidate.remaining_capacity {
            return Err("reserved_capacity exceeds remaining_capacity".into());
        }
        Ok(candidate)
    }
}

struct Object(BTreeMap<String, Value>);

impl Value {
    fn text(self, name: &str) -> Result<String, String> {
        match self {
            Value::Text(s)
                if !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)) =>
            {
                Ok(s)
            }
            _ => Err(format!("expected a string for {name}")),
        }
    }
}

impl Object {
    fn parse(input: &str) -> Result<Self, String> {
        Self::new(json::parse(input)?, "root")
    }

    fn new(value: Value, name: &str) -> Result<Self, String> {
        match value {
            Value::Object(fields) => Ok(Self(fields)),
            _ => Err(format!("expected an object for {name}")),
        }
    }

    fn take(&mut self, key: &str) -> Result<Value, String> {
        self.0.remove(key).ok_or_else(|| format!("missing {key}"))
    }

    fn finish(self) -> Result<(), String> {
        match self.0.keys().next() {
            Some(key) => Err(format!("unexpected field {key}")),
            None => Ok(()),
        }
    }

    fn object(&mut self, key: &str) -> Result<Self, String> {
        Self::new(self.take(key)?, key)
    }

    fn text(&mut self, key: &str) -> Result<String, String> {
        self.take(key)?.text(key)
    }

    fn array(&mut self, key: &str) -> Result<Vec<Value>, String> {
        match self.take(key)? {
            Value::Array(values) => Ok(values),
            _ => Err(format!("expected an array for {key}")),
        }
    }

    fn boolean(&mut self, key: &str) -> Result<bool, String> {
        match self.take(key)? {
            Value::Bool(value) => Ok(value),
            _ => Err(format!("expected a boolean for {key}")),
        }
    }

    fn number(&mut self, key: &str) -> Result<u64, String> {
        match self.take(key)? {
            Value::Number(n) => Ok(n),
            _ => Err(format!("expected an unsigned integer for {key}")),
        }
    }

    fn quality(&mut self, key: &str) -> Result<u8, String> {
        match self.number(key)? {
            n @ 0..=100 => Ok(n as u8),
            _ => Err(format!("{key} must be in 0..=100")),
        }
    }

    fn capabilities(&mut self, key: &str) -> Result<BTreeSet<String>, String> {
        let mut capabilities = BTreeSet::new();
        for value in self.array(key)? {
            if !capabilities.insert(value.text(key)?) {
                return Err(format!("duplicate capability in {key}"));
            }
        }
        Ok(capabilities)
    }

    fn effort(&mut self) -> Result<Effort, String> {
        match self.text("effort")?.as_str() {
            "low" => Ok(Effort::Low),
            "medium" => Ok(Effort::Medium),
            "high" => Ok(Effort::High),
            _ => Err("unknown effort".into()),
        }
    }

    fn versions(&mut self) -> Result<Versions, String> {
        let mut version = |key| match self.number(key)? {
            1 => Ok(1),
            n => Err(format!("unsupported {key} {n}")),
        };
        Ok(Versions {
            schema_version: version("schema_version")?,
            policy_version: version("policy_version")?,
            evidence_version: version("evidence_version")?,
        })
    }
}

mod json {
    use std::collections::BTreeMap;

    #[derive(Debug)]
    pub(super) enum Value {
        Object(BTreeMap<String, Value>),
        Array(Vec<Value>),
        Text(String),
        Number(u64),
        Bool(bool),
        Null,
        OtherNumber,
    }

    pub(super) fn parse(input: &str) -> Result<Value, String> {
        let mut reader = Reader(input);
        let value = reader
            .value(0)
            .map_err(|error| format!("{error} at byte {}", input.len() - reader.0.len()))?;
        reader.space();
        if !reader.0.is_empty() {
            return Err(format!(
                "trailing data at byte {}",
                input.len() - reader.0.len()
            ));
        }
        Ok(value)
    }

    fn hex_quad(chars: &mut std::str::Chars<'_>) -> Result<u32, String> {
        let mut code = 0;
        for _ in 0..4 {
            let digit = chars
                .next()
                .and_then(|c| c.to_digit(16))
                .ok_or("invalid Unicode escape")?;
            code = code * 16 + digit;
        }
        Ok(code)
    }

    struct Reader<'a>(&'a str);

    impl Reader<'_> {
        fn space(&mut self) {
            self.0 = self.0.trim_start_matches([' ', '\r', '\n', '\t']);
        }

        fn eat(&mut self, token: &str) -> bool {
            self.space();
            if let Some(rest) = self.0.strip_prefix(token) {
                self.0 = rest;
                return true;
            }
            false
        }

        fn expect(&mut self, token: &str) -> Result<(), String> {
            self.eat(token)
                .then_some(())
                .ok_or_else(|| format!("expected '{token}'"))
        }

        fn text(&mut self) -> Result<String, String> {
            self.expect("\"")?;
            // Preview metadata may contain arbitrary JSON strings. The
            // contract applies its narrower token grammar in Value::text.
            let mut chars = self.0.chars();
            let mut text = String::new();
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => {
                        self.0 = chars.as_str();
                        return Ok(text);
                    }
                    '\\' => text.push(match chars.next() {
                        Some(c @ ('"' | '\\' | '/')) => c,
                        Some('b') => '\x08',
                        Some('f') => '\x0c',
                        Some('n') => '\n',
                        Some('r') => '\r',
                        Some('t') => '\t',
                        Some('u') => {
                            let mut code = hex_quad(&mut chars)?;
                            if (0xd800..=0xdbff).contains(&code) {
                                if chars.next() != Some('\\') || chars.next() != Some('u') {
                                    return Err("missing low surrogate".into());
                                }
                                let low = hex_quad(&mut chars)?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err("invalid low surrogate".into());
                                }
                                code = 0x10000 + ((code - 0xd800) << 10) + low - 0xdc00;
                            }
                            char::from_u32(code).ok_or("invalid Unicode character")?
                        }
                        _ => return Err("invalid escape".into()),
                    }),
                    '\0'..='\x1f' => return Err("control character in string".into()),
                    _ => text.push(ch),
                }
            }
            Err("unterminated string".into())
        }

        fn digits(&mut self) -> Result<(), String> {
            let rest = self.0.trim_start_matches(|c: char| c.is_ascii_digit());
            if rest.len() == self.0.len() {
                return Err("expected digits".into());
            }
            self.0 = rest;
            Ok(())
        }

        fn number(&mut self) -> Result<Value, String> {
            let start = self.0;
            if let Some(rest) = self.0.strip_prefix('-') {
                self.0 = rest;
            }
            if let Some(rest) = self.0.strip_prefix('0') {
                self.0 = rest;
            } else {
                self.digits()?;
            }
            if let Some(rest) = self.0.strip_prefix('.') {
                self.0 = rest;
                self.digits()?;
            }
            if let Some(rest) = self.0.strip_prefix(['e', 'E']) {
                self.0 = rest.strip_prefix(['+', '-']).unwrap_or(rest);
                self.digits()?;
            }
            let raw = &start[..start.len() - self.0.len()];
            Ok(raw.parse().map(Value::Number).unwrap_or(Value::OtherNumber))
        }

        fn value(&mut self, depth: u8) -> Result<Value, String> {
            if depth > 32 {
                return Err("nesting limit exceeded".into());
            }
            if self.eat("{") {
                let mut fields = BTreeMap::new();
                while !self.eat("}") {
                    if !fields.is_empty() {
                        self.expect(",")?;
                    }
                    let key = self.text()?;
                    self.expect(":")?;
                    if fields.insert(key, self.value(depth + 1)?).is_some() {
                        return Err("duplicate object key".into());
                    }
                }
                return Ok(Value::Object(fields));
            }
            if self.eat("[") {
                let mut items = Vec::new();
                while !self.eat("]") {
                    if !items.is_empty() {
                        self.expect(",")?;
                    }
                    items.push(self.value(depth + 1)?);
                }
                return Ok(Value::Array(items));
            }
            if self.eat("true") {
                return Ok(Value::Bool(true));
            }
            if self.eat("false") {
                return Ok(Value::Bool(false));
            }
            if self.0.starts_with('"') {
                return self.text().map(Value::Text);
            }
            if self.eat("null") {
                return Ok(Value::Null);
            }
            self.number()
        }
    }
}
